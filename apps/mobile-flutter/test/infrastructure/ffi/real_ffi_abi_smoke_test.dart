/// Real Rust FFI C ABI smoke test.
///
/// Exercises the live `libopen_ledger_crypto.so` boundary through Dart's
/// [CryptoBridge], [ChainHostBridge], and [UrBridge] against known public
/// BIP-39 test vectors.
///
/// On Linux CI (where the host Rust library is built and exposed via
/// `LD_LIBRARY_PATH`), set `REQUIRE_REAL_FFI=1` so a missing library or broken
/// symbol fails loudly instead of silently skipping. On hosts without a
/// dynamically loadable native library (e.g. macOS `flutter test`, where
/// `CryptoBridge` uses `DynamicLibrary.process()`), the suite skips cleanly.
library;

import 'dart:io' show Platform;
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';

import 'package:open_ledger_app/core/models/chain_host_reply.dart';
import 'package:open_ledger_app/core/models/ur_qr.dart';
import 'package:open_ledger_app/infrastructure/ffi/chain_host_bridge.dart';
import 'package:open_ledger_app/infrastructure/ffi/crypto_bridge.dart';
import 'package:open_ledger_app/infrastructure/ffi/ur_bridge.dart';

// Public BIP-39 zero-entropy test vector (never use with real funds).
const String _testMnemonic =
    'abandon abandon abandon abandon abandon abandon '
    'abandon abandon abandon abandon abandon about';
const String _expectedSeedHex =
    '5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1'
    '9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4';
const String _expectedEthAddress =
    '0x9858EfFD232B4033E47d90003D41EC34EcaEda94';

/// Standard Ethereum `E0 02` GET_PUBLIC_KEY APDU for `m/44'/60'/0'/0/0`.
final Uint8List _ethGetPublicKeyApdu = Uint8List.fromList(<int>[
  0xE0, 0x02, 0x00, 0x00, 0x15,
  0x05, // 5 path components
  0x80, 0x00, 0x00, 0x2C, // 44'
  0x80, 0x00, 0x00, 0x3C, // 60'
  0x80, 0x00, 0x00, 0x00, // 0'
  0x00, 0x00, 0x00, 0x00, // 0
  0x00, 0x00, 0x00, 0x00, // 0
]);

bool _ensureNativeLibraryOrSkip() {
  final requireRealFfi = Platform.environment['REQUIRE_REAL_FFI'] == '1';
  final probe = ChainHostBridge();
  final available = probe.isAvailable;
  probe.dispose();

  if (!available) {
    if (requireRealFfi) {
      fail(
        'REQUIRE_REAL_FFI=1 is set, but libopen_ledger_crypto could not be '
        'loaded via ChainHostBridge. Build crates/ and set LD_LIBRARY_PATH.',
      );
    }
    markTestSkipped(
      'Native Rust FFI library not loaded; set LD_LIBRARY_PATH on Linux or '
      'REQUIRE_REAL_FFI=1 in CI.',
    );
    return false;
  }
  return true;
}

void main() {
  group('Real Rust FFI C ABI smoke', () {
    test('CryptoBridge BIP-39, PBKDF2, AEAD, and constant-time equality', () {
      if (!_ensureNativeLibraryOrSkip()) return;

      expect(CryptoBridge.validateMnemonic(_testMnemonic), isTrue);
      expect(CryptoBridge.validateMnemonic('not a valid mnemonic phrase'),
          isFalse);

      final seedHex = CryptoBridge.mnemonicToSeed(_testMnemonic);
      expect(seedHex, _expectedSeedHex);

      final saltHex = '00112233445566778899aabbccddeeff';
      final keyHex = CryptoBridge.pbkdf2Derive('135790', saltHex, 32);
      expect(keyHex, isNotNull);
      expect(keyHex!.length, 64);

      final ct = CryptoBridge.aeadEncryptWithKey('openledger-abi-check', keyHex);
      expect(ct, isNotNull);
      expect(CryptoBridge.aeadDecryptWithKey(ct!, keyHex),
          'openledger-abi-check');

      expect(CryptoBridge.constantTimeEquals('abcdef', 'abcdef'), isTrue);
      expect(CryptoBridge.constantTimeEquals('abcdef', 'abcdeg'), isFalse);
    });

    test('ChainHostBridge lists 7 chains, derives account, and answers APDU',
        () {
      if (!_ensureNativeLibraryOrSkip()) return;

      final host = ChainHostBridge();
      addTearDown(host.dispose);

      expect(host.isAvailable, isTrue);

      final apps = host.listApps();
      final chainIds = apps.map((a) => a['chain_id']).toSet();
      expect(
        chainIds,
        containsAll(<String>[
          'ethereum',
          'bitcoin',
          'solana',
          'tron',
          'sui',
          'near',
          'ton',
        ]),
      );

      final stored = host.storeVaultSession(
        vaultId: 'abi-smoke-vault',
        seedHex: _expectedSeedHex,
        mnemonic: _testMnemonic,
        passphrase: '',
      );
      expect(stored, isTrue);

      final derived = host.deriveAccount(
        'openledger.ethereum',
        addressIndex: 0,
      );
      expect(derived, isNotNull);
      expect(
        derived!.address.toLowerCase(),
        _expectedEthAddress.toLowerCase(),
      );

      host.openApp('openledger.ethereum');
      final reply = host.submit(_ethGetPublicKeyApdu);
      expect(reply, isA<ChainHostEmit>());
      final payload = (reply as ChainHostEmit).payload;
      expect(payload.length, greaterThan(42));
      expect(payload[payload.length - 2], 0x90);
      expect(payload[payload.length - 1], 0x00);

      host.lock();
    });

    test('UrBridge encodes and round-trips crypto-account UR frames', () {
      if (!_ensureNativeLibraryOrSkip()) return;

      final ur = UrBridge();
      expect(ur.isAvailable, isTrue);

      final exported = ur.encodeAccount(
        seedHex: _expectedSeedHex,
        path: "m/44'/60'/0'/0/0",
      );
      expect(exported.frames, isNotEmpty);
      expect(
        exported.address.toLowerCase(),
        _expectedEthAddress.toLowerCase(),
      );

      final session = ur.newSession();
      addTearDown(session.dispose);

      UrReceiveProgress? lastProgress;
      for (final frame in exported.frames) {
        lastProgress = session.receive(frame);
      }
      expect(lastProgress?.status, UrPartStatus.complete);

      final result = session.result();
      expect(result, isNotNull);
      expect(result!.type, 'crypto-account');
      expect(result.cbor, isNotEmpty);
    });
  });
}
