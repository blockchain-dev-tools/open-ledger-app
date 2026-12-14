/// Unit tests for [QrSignFlow] (T-032 ChainHost unification).
///
/// Covers:
/// - Scanning state machine (progress, duplicates, non-UR noise, timeout)
/// - Unified review generation via [IChainHostService.submitUr] (no seedHex)
/// - Signing via [IChainHostService.resolve] + [IUrCodec.encodeSignature]
/// - Parked reviewId cleanup on reject / cancel / timeout / dispose
/// - Idle-lock suppression lifecycle (I8 / J8)
/// - History recording for approve / reject / timeout (I10 / J5)
/// - `I15.2` `request-id` deduplication and post-lock / timeout clearing
library;

import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';

import 'package:open_ledger_app/biz/qr_sign_flow.dart';
import 'package:open_ledger_app/core/interfaces/chain_host_service.dart';
import 'package:open_ledger_app/core/interfaces/ur_codec.dart';
import 'package:open_ledger_app/core/models/chain_host_reply.dart';
import 'package:open_ledger_app/core/models/chain_host_review_mapper.dart';
import 'package:open_ledger_app/core/models/signature_record.dart';
import 'package:open_ledger_app/core/models/ur_qr.dart';

// ═══════════════════════════════════════════════════════════════════════
// Fakes
// ═══════════════════════════════════════════════════════════════════════

class _FakeSession implements IUrSession {
  _FakeSession(this.frames, {required this.resultType, required this.cbor});

  final List<String> frames;
  final String resultType;
  final Uint8List cbor;
  final Set<String> _seen = <String>{};
  bool disposed = false;

  bool get complete => _seen.length == frames.length;

  @override
  UrReceiveProgress receive(String part) {
    if (_seen.contains(part)) {
      return UrReceiveProgress(
        status: UrPartStatus.duplicate,
        received: _seen.length,
        total: frames.length,
      );
    }
    _seen.add(part);
    return UrReceiveProgress(
      status: complete ? UrPartStatus.complete : UrPartStatus.pending,
      received: _seen.length,
      total: frames.length,
    );
  }

  @override
  UrSessionResult? result() => complete
      ? UrSessionResult(type: resultType, cbor: cbor)
      : null;

  @override
  void dispose() => disposed = true;
}

class _FakeCodec implements IUrCodec {
  _FakeCodec({
    this.available = true,
    this.frames = const [
      'ur:eth-sign-request/1-2/a',
      'ur:eth-sign-request/2-2/b',
    ],
    this.resultType = 'eth-sign-request',
    this.requestIdHex = '00112233445566778899aabbccddeeff',
    this.parseThrows = false,
    this.signatureFrames = const ['ur:eth-signature/1-1/sig'],
  });

  bool available;
  List<String> frames;
  String resultType;
  String? requestIdHex;
  bool parseThrows;
  List<String> signatureFrames;

  _FakeSession? lastSession;
  int newSessionCalls = 0;
  int legacySignCalls = 0;
  int encodeSignatureCalls = 0;

  @override
  bool get isAvailable => available;

  @override
  IUrSession newSession() {
    newSessionCalls++;
    return lastSession = _FakeSession(
      frames,
      resultType: resultType,
      cbor: Uint8List.fromList(const [0xA1, 0x01, 0x02]),
    );
  }

  @override
  EthSignRequestView parseSignRequest(Uint8List cbor) {
    if (parseThrows) throw const UrCodecException('bad dCBOR');
    return EthSignRequestView(
      requestIdHex: requestIdHex,
      dataType: 1,
      chainId: 1,
      path: "m/44'/60'/0'/0/0",
      address: '0x9858EfFD232B4033E47d90003D41EC34ECAEDa94',
      origin: 'metamask',
      signDataHex: 'deadbeef',
      signingHashHex: 'aabbcc',
    );
  }

  @override
  List<String> encodeSignature({
    required String requestIdHex,
    required Uint8List signature,
    String? origin,
    int fragmentLength = 0,
  }) {
    encodeSignatureCalls++;
    return signatureFrames;
  }

  @override
  CryptoAccountExport encodeAccount({
    required String seedHex,
    required String path,
    int count = 1,
    bool accountLevel = false,
    int fragmentLength = 0,
  }) => CryptoAccountExport(
    frames: const ['ur:crypto-account/1-1/a'],
    address: '0x9858EfFD232B4033E47d90003D41EC34ECAEDa94',
    addresses: const ['0x9858EfFD232B4033E47d90003D41EC34ECAEDa94'],
    path: "m/44'/60'/0'/0/0",
  );
}

class _FakeChainHost extends IChainHostService {
  _FakeChainHost({
    this.available = true,
    this.urReplyOverride,
    Uint8List? approveSignature,
    this.enforceDedup = false,
  }) : approveSignature =
           approveSignature ?? Uint8List.fromList(List<int>.filled(65, 0x11));

  bool available;
  ChainHostReply? urReplyOverride;
  Uint8List? approveSignature;
  bool enforceDedup;

  int nextReviewId = 42;
  final Set<String> seenCbors = <String>{};
  final List<(int, bool)> resolved = <(int, bool)>[];
  int submitUrCalls = 0;
  int clearUrDedupCalls = 0;

  static ChainHostReview defaultReview(int id) => ChainHostReview(
    reviewId: id,
    address: '0x9858EfFD232B4033E47d90003D41EC34ECAEDa94',
    path: "m/44'/60'/0'/0/0",
    network: 'Ethereum',
    actionType: 'sign',
    payloadHex: 'deadbeef',
    document: const {
      'operation': 'transaction',
      'network': {'name': 'Ethereum', 'chain_id': 1},
      'account': '0x9858EfFD232B4033E47d90003D41EC34ECAEDa94',
      'parse_status': 'complete',
      'sections': [
        {
          'title_key': 'review.section.transaction',
          'fields': [
            {
              'label_key': 'review.field.to',
              'value': {
                'type': 'address',
                'value': '0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                'network': 'Ethereum',
                'role': 'recipient',
              },
            },
            {
              'label_key': 'review.field.value',
              'value': {
                'type': 'amount',
                'raw': '0',
                'decimals': 18,
                'asset': 'ETH',
                'ticker': 'ETH',
              },
            },
            {
              'label_key': 'review.field.method',
              'value': {'type': 'text', 'value': 'approve'},
            },
          ],
        },
      ],
      'risks': [
        {
          'code': 'eth.unlimited_approval',
          'severity': 'warning',
          'source': 'module',
        },
      ],
    },
  );

  @override
  bool get isAvailable => available;

  @override
  void setSeed(String? seedHex) {}

  @override
  void openApp(String moduleId) {}

  @override
  ChainHostReply? submit(Uint8List apdu) => null;

  @override
  ChainHostReply? submitUr(Uint8List cbor) {
    submitUrCalls++;
    if (urReplyOverride != null) return urReplyOverride;
    final key = cbor.join(',');
    if (enforceDedup && seenCbors.contains(key)) {
      return const ChainHostStatus('error', status: 'duplicate request-id');
    }
    seenCbors.add(key);
    return defaultReview(nextReviewId++);
  }

  @override
  void clearUrDedup() {
    clearUrDedupCalls++;
    seenCbors.clear();
  }

  @override
  Uint8List? resolve(int reviewId, {required bool approved}) {
    resolved.add((reviewId, approved));
    return approved ? approveSignature : Uint8List(0);
  }

  @override
  ChainAccountMaterial? deriveAccount(
    String moduleId, {
    int accountProfileIndex = 0,
    required int addressIndex,
  }) => null;

  @override
  void lock() {
    seenCbors.clear();
  }

  @override
  void switchVault(String vaultId) {
    seenCbors.clear();
  }
}

void _scanToReview(QrSignFlow flow, _FakeCodec codec) {
  for (final frame in codec.frames) {
    flow.submitFrame(frame);
  }
}

// ═══════════════════════════════════════════════════════════════════════

void main() {
  group('QrSignFlow scanning', () {
    test('start opens a session, enters scanning, and suppresses idle lock', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final idleEvents = <bool>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onIdleLockSuppressed: idleEvents.add,
      );
      flow.start();

      expect(flow.phase, QrSignPhase.scanning);
      expect(codec.newSessionCalls, 1);
      expect(idleEvents, [true]);
      flow.dispose();
      expect(idleEvents, [true, false]);
    });

    test('non-UR scan results are ignored', () {
      final flow = QrSignFlow(codec: _FakeCodec(), chainHost: _FakeChainHost());
      flow.start();
      flow.submitFrame('https://example.com');
      flow.submitFrame('  ');

      expect(flow.phase, QrSignPhase.scanning);
      expect(flow.progress, isNull);
      flow.dispose();
    });

    test('partial frames report progress, completion enters ChainHost review', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final flow = QrSignFlow(codec: codec, chainHost: host);
      flow.start();

      flow.submitFrame('ur:eth-sign-request/1-2/a');
      expect(flow.phase, QrSignPhase.scanning);
      expect(flow.progress?.received, 1);
      expect(flow.progress?.total, 2);

      flow.submitFrame('ur:eth-sign-request/2-2/b');
      expect(flow.phase, QrSignPhase.review);
      expect(host.submitUrCalls, 1);
      expect(flow.review?.reviewId, 42);
      expect(flow.parsedData?['type'], ChainHostReviewMapper.reviewDocumentType);
      final doc = flow.review?.reviewDocument;
      expect(doc, isNotNull);
      expect(doc!.network?.chainId, 1);
      expect(doc.risks.single.code, 'eth.unlimited_approval');
      flow.dispose();
    });

    test('duplicate frames do not advance progress', () {
      final flow = QrSignFlow(codec: _FakeCodec(), chainHost: _FakeChainHost());
      flow.start();

      flow.submitFrame('ur:eth-sign-request/1-2/a');
      flow.submitFrame('ur:eth-sign-request/1-2/a');

      expect(flow.phase, QrSignPhase.scanning);
      expect(flow.progress?.status, UrPartStatus.duplicate);
      expect(flow.progress?.received, 1);
      flow.dispose();
    });

    test('a completed non-sign-request UR fails as unexpectedQr', () {
      final codec = _FakeCodec(
        frames: const ['ur:crypto-account/1-1/a'],
        resultType: 'crypto-account',
      );
      final flow = QrSignFlow(codec: codec, chainHost: _FakeChainHost());
      flow.start();
      flow.submitFrame('ur:crypto-account/1-1/a');

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.unexpectedQr);
      expect(codec.lastSession?.disposed, isTrue);
      flow.dispose();
    });

    test('unparsable request fails as invalidRequest', () {
      final codec = _FakeCodec(
        frames: const ['ur:eth-sign-request/1-1/a'],
        parseThrows: true,
      );
      final flow = QrSignFlow(codec: codec, chainHost: _FakeChainHost());
      flow.start();
      flow.submitFrame('ur:eth-sign-request/1-1/a');

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.invalidRequest);
      expect(flow.errorDetail, 'bad dCBOR');
      flow.dispose();
    });

    test('missing request-id is rejected before ChainHost (I15.2)', () {
      final codec = _FakeCodec(
        frames: const ['ur:eth-sign-request/1-1/a'],
        requestIdHex: null,
      );
      final host = _FakeChainHost();
      final flow = QrSignFlow(codec: codec, chainHost: host);
      flow.start();
      flow.submitFrame('ur:eth-sign-request/1-1/a');

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.invalidRequest);
      expect(flow.errorDetail, 'missing request-id');
      expect(host.submitUrCalls, 0);
      flow.dispose();
    });

    test('duplicate request-id is rejected and cleared after lock/timeout (I15.2)', () {
      final codec = _FakeCodec(frames: const ['ur:eth-sign-request/1-1/a']);
      final host = _FakeChainHost(enforceDedup: true);
      final flow = QrSignFlow(codec: codec, chainHost: host);

      // 1st scan succeeds.
      flow.start();
      flow.submitFrame('ur:eth-sign-request/1-1/a');
      expect(flow.phase, QrSignPhase.review);
      flow.reject();

      // 2nd scan with same request-id is rejected as duplicateRequest.
      flow.start();
      flow.submitFrame('ur:eth-sign-request/1-1/a');
      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.duplicateRequest);

      // Locking clears dedup table → subsequent scan succeeds.
      host.lock();
      flow.start();
      flow.submitFrame('ur:eth-sign-request/1-1/a');
      expect(flow.phase, QrSignPhase.review);
      flow.dispose();
    });

    test('unavailable codec or chainHost fails without opening a session', () {
      final codec = _FakeCodec(available: false);
      final flow = QrSignFlow(codec: codec, chainHost: _FakeChainHost());
      flow.start();

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.codecUnavailable);
      expect(codec.newSessionCalls, 0);
      flow.dispose();

      final codec2 = _FakeCodec(available: true);
      final host2 = _FakeChainHost(available: false);
      final flow2 = QrSignFlow(codec: codec2, chainHost: host2);
      flow2.start();
      expect(flow2.phase, QrSignPhase.failed);
      expect(flow2.failure, QrSignFailure.codecUnavailable);
      expect(codec2.newSessionCalls, 0);
      flow2.dispose();
    });

    test('scan timeout tears session down, clears dedup, and releases idle lock', () async {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final idleEvents = <bool>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onIdleLockSuppressed: idleEvents.add,
        timeout: Duration.zero,
      );
      flow.start();
      final session = codec.lastSession;

      await Future<void>.delayed(Duration.zero);

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.timeout);
      expect(session?.disposed, isTrue);
      expect(host.clearUrDedupCalls, 1);
      expect(idleEvents, [true, false]);
      flow.dispose();
    });
  });

  group('QrSignFlow review & lifecycle', () {
    test('approve signs through ChainHost.resolve, encodes UR, records history, releases idle lock', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final idleEvents = <bool>[];
      final history = <SignatureRecord>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onIdleLockSuppressed: idleEvents.add,
        onRecordHistory: history.add,
      );
      flow.start();
      _scanToReview(flow, codec);

      flow.approve();

      expect(flow.phase, QrSignPhase.signature);
      expect(codec.legacySignCalls, 0);
      expect(codec.encodeSignatureCalls, 1);
      expect(host.resolved, [(42, true)]);
      expect(flow.signatureFrames, ['ur:eth-signature/1-1/sig']);
      expect(idleEvents, [true, false]);
      expect(history, hasLength(1));
      expect(history.single.isApproved, isTrue);
      expect(history.single.statusWord, 0x9000);
      expect(history.single.signatureHex, hasLength(130));
      expect(history.single.chain, 'eth_tx');
      flow.dispose();
    });

    test('address mismatch error from ChainHost fails before entering review', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost(
        urReplyOverride: const ChainHostStatus(
          'error',
          status: 'request address does not match the derived account',
        ),
      );
      final flow = QrSignFlow(codec: codec, chainHost: host);
      flow.start();
      _scanToReview(flow, codec);

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.invalidRequest);
      expect(flow.errorDetail, contains('does not match'));
      expect(host.resolved, isEmpty);
      flow.dispose();
    });

    test('empty signature frames fail as signingFailed and record failed history', () {
      final codec = _FakeCodec(signatureFrames: const []);
      final host = _FakeChainHost();
      final history = <SignatureRecord>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onRecordHistory: history.add,
      );
      flow.start();
      _scanToReview(flow, codec);

      flow.approve();

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.signingFailed);
      expect(history, hasLength(1));
      expect(history.single.statusWord, 0x6400);
      expect(history.single.signatureHex, isNull);
      flow.dispose();
    });

    test('reject discards parked reviewId, records 0x6985 history, releases idle lock', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final idleEvents = <bool>[];
      final history = <SignatureRecord>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onIdleLockSuppressed: idleEvents.add,
        onRecordHistory: history.add,
      );
      flow.start();
      final session = codec.lastSession;
      _scanToReview(flow, codec);

      flow.reject();

      expect(flow.phase, QrSignPhase.idle);
      expect(flow.request, isNull);
      expect(flow.review, isNull);
      expect(flow.parsedData, isNull);
      expect(session?.disposed, isTrue);
      expect(host.resolved, [(42, false)]);
      expect(idleEvents, [true, false]);
      expect(history, hasLength(1));
      expect(history.single.isApproved, isFalse);
      expect(history.single.statusWord, 0x6985);
      expect(history.single.signatureHex, isNull);
      flow.dispose();
    });

    test('review timeout discards parked reviewId, clears dedup, records 0x6400 history', () async {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final idleEvents = <bool>[];
      final history = <SignatureRecord>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onIdleLockSuppressed: idleEvents.add,
        onRecordHistory: history.add,
        timeout: const Duration(seconds: 60),
        reviewTimeout: Duration.zero,
      );
      flow.start();
      _scanToReview(flow, codec);
      expect(flow.phase, QrSignPhase.review);

      await Future<void>.delayed(Duration.zero);

      expect(flow.phase, QrSignPhase.failed);
      expect(flow.failure, QrSignFailure.timeout);
      expect(host.resolved, [(42, false)]);
      expect(host.clearUrDedupCalls, 1);
      expect(idleEvents, [true, false]);
      expect(history, hasLength(1));
      expect(history.single.isApproved, isFalse);
      expect(history.single.statusWord, 0x6400);
      flow.dispose();
    });

    test('dispose mid-review discards parked reviewId and releases idle lock', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final idleEvents = <bool>[];
      final flow = QrSignFlow(
        codec: codec,
        chainHost: host,
        onIdleLockSuppressed: idleEvents.add,
      );
      flow.start();
      _scanToReview(flow, codec);

      flow.dispose();

      expect(host.resolved, [(42, false)]);
      expect(idleEvents, [true, false]);
    });

    test('frames after cancel are ignored', () {
      final codec = _FakeCodec();
      final host = _FakeChainHost();
      final flow = QrSignFlow(codec: codec, chainHost: host);
      flow.start();
      flow.cancel();

      flow.submitFrame('ur:eth-sign-request/1-2/a');

      expect(flow.phase, QrSignPhase.idle);
      expect(flow.progress, isNull);
      flow.dispose();
    });
  });
}
