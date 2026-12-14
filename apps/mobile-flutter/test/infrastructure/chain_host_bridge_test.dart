/// Unit tests for [ChainHostBridge.parseReply].
///
/// The mapping is the only part of the FFI adapter that can run without loading
/// the native library, so it is exercised here against payloads copied from the
/// Rust side (`crates/open-ledger-ffi/src/chain_host.rs`).
library;

import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';

import 'package:open_ledger_app/core/models/chain_host_reply.dart';
import 'package:open_ledger_app/infrastructure/ffi/chain_host_bridge.dart';

const _address = '9858EfFD232B4033E47d90003D41EC34EcaEda94';

String reviewJson({String account = '"$_address"'}) =>
    '{"kind":"review","review_id":3,'
    '"action":{"type":"display_address","path":"m/44\'/60\'/0\'/0/0"},'
    '"document":{"operation":"address_confirmation",'
    '"network":{"name":"Ethereum","chain_id":1},'
    '"account":$account,"parse_status":"complete",'
    '"sections":[{"title_key":"review.section.address","fields":['
    '{"label_key":"review.field.address","value":'
    '{"type":"address","value":"$_address","network":"Ethereum",'
    '"role":"account"}}]}],"risks":[]}}';

void main() {
  group('emit replies', () {
    test('decodes the hex payload verbatim', () {
      final reply = ChainHostBridge.parseReply(
          '{"kind":"emit","exchange":1,"payload":"9000"}');

      expect(reply, isA<ChainHostEmit>());
      expect((reply as ChainHostEmit).payload, Uint8List.fromList([0x90, 0x00]));
    });

    test('rejects a payload that is not a string', () {
      expect(ChainHostBridge.parseReply('{"kind":"emit","payload":42}'), isNull);
    });
  });

  group('review replies', () {
    test('restores the 0x prefix and reads path/network', () {
      final reply = ChainHostBridge.parseReply(reviewJson());

      expect(reply, isA<ChainHostReview>());
      final review = reply as ChainHostReview;
      expect(review.reviewId, 3);
      expect(review.address, '0x$_address');
      expect(review.path, "m/44'/60'/0'/0/0");
      expect(review.network, 'Ethereum');
      expect(review.actionType, 'display_address');
      expect(review.isSign, isFalse);
      expect(review.document['operation'], 'address_confirmation');
    });

    test('recognises a signing review and reads its payload', () {
      const sign =
          '{"kind":"review","review_id":9,'
          '"action":{"type":"sign","operations":[{"operation_id":1,'
          '"public_parameters":{"payload_hex":"1901aabb"}}]},'
          '"document":{"operation":"transaction","network":{"name":"Ethereum",'
          '"chain_id":1},"account":"$_address","parse_status":"complete",'
          '"sections":[{"title_key":"review.section.transaction","fields":[]}],'
          '"risks":[]}}';

      final reply = ChainHostBridge.parseReply(sign);

      expect(reply, isA<ChainHostReview>());
      final review = reply as ChainHostReview;
      expect(review.isSign, isTrue);
      expect(review.payloadHex, '1901aabb');
      expect(review.sectionKind, 'review.section.transaction');
    });

    test('falls back to the first operation path when action has none', () {
      // BTC 的 `ReviewAction::Sign` 不带 `path`，路径挂在每个签名操作上。
      const sign =
          '{"kind":"review","review_id":11,'
          '"action":{"type":"sign","operations":[{"operation_id":1,'
          '"path":[2147483732,2147483649,2147483648,0,0],'
          '"public_parameters":{"payload_hex":""}}]},'
          '"document":{"operation":"transaction","network":{"name":"Bitcoin",'
          '"chain_id":null},'
          '"account":"tb1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk",'
          '"parse_status":"complete","sections":[{"title_key":'
          '"review.section.bitcoin","fields":[]}],"risks":[]}}';

      final review = ChainHostBridge.parseReply(sign) as ChainHostReview;
      expect(review.path, "m/84'/1'/0'/0/0");
      expect(review.sectionKind, 'review.section.bitcoin');
    });

    test('falls back to the section field when the account is absent', () {
      final reply = ChainHostBridge.parseReply(reviewJson(account: 'null'));

      expect(reply, isA<ChainHostReview>());
      expect((reply as ChainHostReview).address, '0x$_address');
    });

    test('returns null when no address can be displayed', () {
      const empty =
          '{"kind":"review","review_id":4,"action":{"type":"display_address",'
          '"path":"m/44\'/60\'/0\'/0\'/0"},"document":{"operation":'
          '"address_confirmation","network":{"name":"Ethereum","chain_id":1},'
          '"account":null,"parse_status":"complete","sections":[],"risks":[]}}';

      expect(ChainHostBridge.parseReply(empty), isNull);
    });

    test('returns null when review_id is missing', () {
      const noId = '{"kind":"review","document":{"account":"$_address"},'
          '"action":{"path":"m/44\'/60\'/0\'/0/0"}}';

      expect(ChainHostBridge.parseReply(noId), isNull);
    });

    test('keeps a base58 account address as-is', () {
      const solana =
          '{"kind":"review","review_id":5,"action":{"type":"sign",'
          '"operations":[]},"document":{"operation":"transaction",'
          '"network":{"name":"Solana","chain_id":null},'
          '"account":"9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM",'
          '"parse_status":"partial","sections":'
          '[{"title_key":"review.section.solana","fields":[]}],"risks":[]}}';

      final review = ChainHostBridge.parseReply(solana) as ChainHostReview;
      expect(review.address, '9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM');
      expect(review.sectionKind, 'review.section.solana');
    });
  });

  group('local account replies', () {
    String localJson(String payload) =>
        '{"kind":"local","request_id":1,"payload":"$payload"}';

    test('decodes the address and public key', () {
      const inner = '{"address":"0x9858EfFD232B4033E47d90003D41EC34EcaEda94",'
          '"public_key":"04aabb"}';
      final hex = inner.codeUnits
          .map((b) => b.toRadixString(16).padLeft(2, '0'))
          .join();

      final material = ChainHostBridge.parseAccountMaterial(localJson(hex));
      expect(material, isNotNull);
      expect(material!.address, '0x9858EfFD232B4033E47d90003D41EC34EcaEda94');
      expect(material.publicKeyHex, '04aabb');
    });

    test('empty payload means the module refused', () {
      expect(ChainHostBridge.parseAccountMaterial(localJson('')), isNull);
    });

    test('a non-local reply is rejected', () {
      expect(
          ChainHostBridge.parseAccountMaterial('{"kind":"emit","payload":"9000"}'),
          isNull);
    });
  });

  group('bookkeeping replies', () {
    test('maps unknown kinds to a status', () {
      final reply = ChainHostBridge.parseReply(
          '{"kind":"finished","status":"delivered"}');

      expect(reply, isA<ChainHostStatus>());
      expect((reply as ChainHostStatus).kind, 'finished');
      expect(reply.status, 'delivered');
    });

    test('malformed JSON is rejected', () {
      expect(ChainHostBridge.parseReply('not json'), isNull);
    });
  });

  group('listApps replies', () {
    test('parses schema_version 1 apps including null private_key_export', () {
      const json = '{"schema_version":1,"apps":['
          '{"module_id":"openledger.ethereum","module_version":"0.1.0",'
          '"chain_id":"ethereum","native_ticker":"ETH","icon_key":"eth",'
          '"public_key_format":"secp256k1_uncompressed_65",'
          '"private_key_export":"hex_0x_prefix"},'
          '{"module_id":"openledger.near","module_version":"2.0.0",'
          '"chain_id":"near","native_ticker":"NEAR","icon_key":"near",'
          '"public_key_format":"ed25519_32","private_key_export":null}'
          ']}';

      final apps = ChainHostBridge.parseAppsList(json);
      expect(apps, hasLength(2));
      expect(apps[0]['chain_id'], 'ethereum');
      expect(apps[0]['private_key_export'], 'hex_0x_prefix');
      expect(apps[1]['chain_id'], 'near');
      expect(apps[1]['private_key_export'], isNull);
    });

    test('returns an empty list on malformed or unexpected payloads', () {
      expect(ChainHostBridge.parseAppsList('not json'), isEmpty);
      expect(ChainHostBridge.parseAppsList('{"schema_version":1}'), isEmpty);
      expect(
          ChainHostBridge.parseAppsList('{"schema_version":1,"apps":"bad"}'),
          isEmpty);
    });

    test('degrades to an empty list when the native library is unavailable',
        () {
      expect(ChainHostBridge().listApps(), isEmpty);
    });
  });

  group('mode L2', () {
    test('loads the seven packaged chains, ethereum first', () {
      expect(ChainHostBridge.wasmChains, const [
        'ethereum',
        'bitcoin',
        'solana',
        'tron',
        'sui',
        'near',
        'ton',
      ]);
      // The Rust host opens the first registered module; it must stay the
      // same module `chain_host_new` opens.
      expect(ChainHostBridge.wasmChains.first, 'ethereum');
      expect(ChainHostBridge.wasmAssetFor('ethereum'),
          'assets/wasm/chain_wasm_ethereum.wasm');
    });

    test('defaults to the native host', () {
      expect(ChainHostBridge.chainHostMode, 'native');
      expect(ChainHostBridge().isWasmMode, isFalse);
    });

    test('degrades to native without a native library or L2 symbols', () async {
      final bridge = ChainHostBridge();

      expect(await bridge.loadWasmModules(), isFalse);
      expect(bridge.isWasmMode, isFalse);
      expect(bridge.listApps(), isEmpty);
      // Optional `chain_host_switch_vault` degrades to a silent no-op.
      expect(() => bridge.switchVault('vault-1'), returnsNormally);
    });
  });
}
