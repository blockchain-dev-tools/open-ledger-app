import 'dart:async';

import 'package:flutter/foundation.dart';

import '../core/interfaces/chain_host_service.dart';
import '../core/interfaces/ur_codec.dart';
import '../core/models/chain_host_reply.dart';
import '../core/models/chain_host_review_mapper.dart';
import '../core/models/signature_record.dart';
import '../core/models/ur_qr.dart';

enum QrSignPhase {
  /// 未开始或已收尾。
  idle,

  /// 正在扫主机屏幕上的请求帧。
  scanning,

  /// 帧已收齐，等待用户批准或拒绝。
  review,

  /// 正在经 `ChainHost` 签名并编码 `eth-signature` 帧。
  signing,

  /// 签名完成，正在循环回显 `eth-signature`。
  signature,

  /// 失败，需要用户重试。
  failed,
}

enum QrSignFailure {
  /// 60 秒内没扫齐，或审阅超过 60 秒未操作。
  timeout,

  /// 扫到的 UR 类型不是 `eth-sign-request`。
  unexpectedQr,

  /// dCBOR 不合法、字段缺失、地址不匹配、typed data 等。
  invalidRequest,

  /// I15.2：当前解锁会话内重复的 `request-id`（防重放与串单）。
  duplicateRequest,

  /// 原生库没有导出 UR 或 ChainHost 符号。
  codecUnavailable,

  /// 宿主签名或 `eth-signature` 编码失败。
  signingFailed,
}

/// 扫码签名的一次性状态机（T-032 统一宿主版）。
///
/// 不持有明文 `seedHex`：UR 请求经 [IChainHostService.submitUr] 路由进 Rust
/// `chain-app-ethereum` 生成统一 [ChainHostReview]，用户批准后经
/// [IChainHostService.resolve] 在宿主 `HostKeyService` + `ApprovalCoordinator`
/// 内完成签名，再用 [IUrCodec.encodeSignature] 编码 `eth-signature` 帧。
///
/// 同时对齐契约不变量：
/// - I8 / J8：扫码与审阅期间通过 [onIdleLockSuppressed] 抑制前台闲置自动锁；
/// - I10 / J5：批准 / 拒绝 / 超时通过 [onRecordHistory] 写入当前金库加密历史；
/// - I9 / I15.2：拒绝 / 取消 / 超时 / 销毁时回收挂起的 `reviewId`，超时清空去重表。
class QrSignFlow extends ChangeNotifier {
  QrSignFlow({
    required this.codec,
    required this.chainHost,
    this.onIdleLockSuppressed,
    this.onRecordHistory,
    this.timeout = const Duration(seconds: 60),
    Duration? reviewTimeout,
  }) : reviewTimeout = reviewTimeout ?? timeout;

  final IUrCodec codec;
  final IChainHostService chainHost;
  final void Function(bool suppressed)? onIdleLockSuppressed;
  final void Function(SignatureRecord record)? onRecordHistory;
  final Duration timeout;
  final Duration reviewTimeout;

  QrSignPhase _phase = QrSignPhase.idle;
  QrSignPhase get phase => _phase;

  UrReceiveProgress? _progress;
  UrReceiveProgress? get progress => _progress;

  EthSignRequestView? _request;
  EthSignRequestView? get request => _request;

  ChainHostReview? _review;
  ChainHostReview? get review => _review;

  Map<String, dynamic>? _parsedData;
  Map<String, dynamic>? get parsedData => _parsedData;

  List<String> _signatureFrames = const [];
  List<String> get signatureFrames => _signatureFrames;

  QrSignFailure? _failure;
  QrSignFailure? get failure => _failure;

  String? _errorDetail;
  String? get errorDetail => _errorDetail;

  IUrSession? _session;
  Timer? _timer;
  int? _pendingReviewId;
  bool _idleSuppressed = false;

  /// 开（或重开）一次扫码会话。
  void start() {
    _discardPendingReview();
    _teardownSession();
    if (!codec.isAvailable || !chainHost.isAvailable) {
      _fail(QrSignFailure.codecUnavailable, null);
      return;
    }
    try {
      _session = codec.newSession();
    } on UrCodecException catch (error) {
      _fail(QrSignFailure.codecUnavailable, error.message);
      return;
    }
    _progress = null;
    _request = null;
    _review = null;
    _parsedData = null;
    _signatureFrames = const [];
    _failure = null;
    _errorDetail = null;
    _phase = QrSignPhase.scanning;
    _setIdleSuppressed(true);
    _timer = Timer(timeout, _onScanTimeout);
    notifyListeners();
  }

  /// 相机回调。非 `ur:` 内容、非法帧、其他会话的帧都静默忽略。
  void submitFrame(String raw) {
    if (_phase != QrSignPhase.scanning) return;
    final session = _session;
    if (session == null) return;
    final frame = raw.trim();
    if (!frame.toLowerCase().startsWith('ur:')) return;

    UrReceiveProgress progress;
    try {
      progress = session.receive(frame);
    } on UrCodecException {
      // 画面里可能还有别的二维码；收不下就先当作噪声。
      return;
    }
    _progress = progress;
    if (progress.status != UrPartStatus.complete) {
      notifyListeners();
      return;
    }

    final result = session.result();
    if (result == null) {
      _fail(QrSignFailure.invalidRequest, 'Session completed without a payload');
      return;
    }
    if (result.type != 'eth-sign-request') {
      _fail(QrSignFailure.unexpectedQr, result.type);
      return;
    }

    final EthSignRequestView reqView;
    try {
      reqView = codec.parseSignRequest(result.cbor);
    } on UrCodecException catch (error) {
      _fail(QrSignFailure.invalidRequest, error.message);
      return;
    }

    // I15.2：必须携带 16 字节 request-id，禁止静默退回全零。
    final reqId = reqView.requestIdHex;
    if (reqId == null || reqId.isEmpty) {
      _fail(QrSignFailure.invalidRequest, 'missing request-id');
      return;
    }

    // 经 ChainHost Wire::Ur 路由进 chain-app-ethereum 解析、校验地址与去重。
    final reply = chainHost.submitUr(result.cbor);
    if (reply == null) {
      _fail(
        QrSignFailure.codecUnavailable,
        'Chain host UR handler is not available',
      );
      return;
    }
    if (reply is ChainHostStatus && reply.kind == 'error') {
      final detail = reply.status;
      final isDuplicate =
          detail != null && detail.contains('duplicate request-id');
      _fail(
        isDuplicate
            ? QrSignFailure.duplicateRequest
            : QrSignFailure.invalidRequest,
        detail,
      );
      return;
    }
    if (reply is! ChainHostReview) {
      _fail(QrSignFailure.invalidRequest, 'Unexpected chain host reply');
      return;
    }

    _request = reqView;
    _review = reply;
    _pendingReviewId = reply.reviewId;
    _parsedData = ChainHostReviewMapper.parsedFromReview(reply);
    _timer?.cancel();
    _timer = Timer(reviewTimeout, _onReviewTimeout);
    _phase = QrSignPhase.review;
    _setIdleSuppressed(true);
    notifyListeners();
  }

  /// 用户批准：通过 `ChainHost.resolve` 签名并生成回显帧。
  void approve() {
    if (_phase != QrSignPhase.review) return;
    final reviewId = _pendingReviewId;
    final request = _request;
    final review = _review;
    if (reviewId == null || request == null || review == null) return;

    _timer?.cancel();
    _timer = null;
    _phase = QrSignPhase.signing;
    notifyListeners();

    _pendingReviewId = null;
    final Uint8List? signature = chainHost.resolve(reviewId, approved: true);
    if (signature == null || signature.length != 65) {
      _recordHistory(
        isApproved: true,
        signatureHex: null,
        statusWord: 0x6400,
      );
      _fail(QrSignFailure.signingFailed, 'Chain host did not return a signature');
      return;
    }

    try {
      final frames = codec.encodeSignature(
        requestIdHex: request.requestIdHex ?? '',
        signature: signature,
        origin: request.origin,
      );
      if (frames.isEmpty) {
        _recordHistory(
          isApproved: true,
          signatureHex: null,
          statusWord: 0x6400,
        );
        _fail(QrSignFailure.signingFailed, 'Empty signature frames');
        return;
      }
      _recordHistory(
        isApproved: true,
        signatureHex: _hexOf(signature),
        statusWord: 0x9000,
      );
      _signatureFrames = frames;
      _phase = QrSignPhase.signature;
      _setIdleSuppressed(false);
      notifyListeners();
    } on UrCodecException catch (error) {
      _recordHistory(
        isApproved: true,
        signatureHex: null,
        statusWord: 0x6400,
      );
      _fail(QrSignFailure.signingFailed, error.message);
    }
  }

  /// 用户拒绝：释放挂起审阅、写入拒绝历史，回到空闲。
  void reject() {
    final wasReview = _phase == QrSignPhase.review;
    _discardPendingReview();
    if (wasReview) {
      _recordHistory(
        isApproved: false,
        signatureHex: null,
        statusWord: 0x6985,
      );
    }
    _teardownSession();
    _phase = QrSignPhase.idle;
    _request = null;
    _review = null;
    _parsedData = null;
    _progress = null;
    _signatureFrames = const [];
    _setIdleSuppressed(false);
    notifyListeners();
  }

  /// 取消（返回、关闭页面）：释放挂起审阅与会话，不写用户拒绝记录。
  void cancel() {
    _discardPendingReview();
    _teardownSession();
    _phase = QrSignPhase.idle;
    _request = null;
    _review = null;
    _parsedData = null;
    _progress = null;
    _signatureFrames = const [];
    _setIdleSuppressed(false);
    notifyListeners();
  }

  @override
  void dispose() {
    _discardPendingReview();
    _teardownSession();
    _setIdleSuppressed(false);
    super.dispose();
  }

  void _onScanTimeout() {
    chainHost.clearUrDedup();
    _fail(QrSignFailure.timeout, null);
  }

  void _onReviewTimeout() {
    if (_phase != QrSignPhase.review) return;
    _discardPendingReview();
    chainHost.clearUrDedup();
    _recordHistory(
      isApproved: false,
      signatureHex: null,
      statusWord: 0x6400,
    );
    _fail(QrSignFailure.timeout, null);
  }

  void _discardPendingReview() {
    final reviewId = _pendingReviewId;
    if (reviewId == null) return;
    _pendingReviewId = null;
    try {
      chainHost.resolve(reviewId, approved: false);
    } catch (_) {
      // Best effort: releasing a parked review must not throw during teardown.
    }
  }

  void _recordHistory({
    required bool isApproved,
    required String? signatureHex,
    required int statusWord,
  }) {
    final callback = onRecordHistory;
    if (callback == null) return;
    final review = _review;
    final request = _request;
    if (review == null && request == null) return;
    final chain = review != null
        ? ChainHostReviewMapper.chainForReview(review)
        : (request!.dataType == 3 ? 'personal_msg' : 'eth_tx');
    callback(
      SignatureRecord(
        timestamp: DateTime.now(),
        chain: chain,
        derivationPath: review?.path ?? request?.path ?? '',
        signingAddress: review?.address ?? request?.address ?? '',
        payloadHex: review?.payloadHex.isNotEmpty == true
            ? review!.payloadHex
            : (request?.signDataHex ?? ''),
        parsedData: _parsedData,
        isApproved: isApproved,
        signatureHex: signatureHex,
        statusWord: statusWord,
      ),
    );
  }

  void _setIdleSuppressed(bool suppressed) {
    if (_idleSuppressed == suppressed) return;
    _idleSuppressed = suppressed;
    onIdleLockSuppressed?.call(suppressed);
  }

  void _fail(QrSignFailure reason, String? detail) {
    _discardPendingReview();
    _teardownSession();
    _failure = reason;
    _errorDetail = detail;
    _phase = QrSignPhase.failed;
    _setIdleSuppressed(false);
    notifyListeners();
  }

  void _teardownSession() {
    _timer?.cancel();
    _timer = null;
    _session?.dispose();
    _session = null;
  }

  static String _hexOf(Uint8List bytes) =>
      bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();
}
