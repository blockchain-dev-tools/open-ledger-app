import 'dart:typed_data';

import 'package:open_ledger_app/core/interfaces/crypto_service.dart';

import 'sample_mnemonic.dart';

/// Minimal fake [ICryptoService] for gallery use — no FFI, no Rust.
///
/// Provides just enough behaviour for the onboarding screens that need
/// a [MnemonicService] (Entropy / ImportMnemonic).
class FakeCryptoService implements ICryptoService {

  // ── Export & Async (T-034) — inert ──────────────────────────────────

  @override
  Uint8List? derivePublicKeyForChain(
          String chain, String seedHex, String path) =>
      null;

  @override
  String? exportEncodedPrivateKey(String chain, String seedHex, String path) =>
      null;

  @override
  Future<List<Map<String, String>>?> deriveAccountsBatchAsync(
    String seedHex,
    List<(String, String)> targets,
  ) async =>
      null;

  @override
  String generateMnemonic({int strength = 128}) => sampleMnemonic;

  @override
  bool validateMnemonic(String mnemonic) => true;

  @override
  String reencodeMnemonic(String mnemonic) => mnemonic;

  @override
  String? generateMnemonicLang({int strength = 128, required int language}) =>
      null;

  @override
  bool validateMnemonicLang(String mnemonic, int language) => true;

  @override
  String? mnemonicToSeed(String mnemonic, {String passphrase = ''}) => null;

  @override
  Future<String?> mnemonicToSeedAsync(String mnemonic,
          {String passphrase = ''}) async =>
      null;

  @override
  String? deriveEthAddress(String seedHex, String path) => null;

  @override
  String? deriveSolAddress(String seedHex, String path) => null;

  @override
  String? deriveBtcAddress(String seedHex, String path) => null;

  @override
  String? deriveTronAddress(String seedHex, String path) => null;

  @override
  String? deriveSuiAddress(String seedHex, String path) => null;

  @override
  String? deriveNearAddress(String seedHex, String path) => null;

  @override
  String? deriveTonAddress(String seedHex, String path) => null;

  @override
  String? p2wpkhAddress(String compressedPubkeyHex) => null;

  @override
  String? tronAddressFromPubkey(String uncompressedPubkeyHex) => null;

  @override
  String? suiAddress(String ed25519PubkeyHex) => null;

  @override
  String? enigmaDeriveMnemonic(String riddle, String secret, int language) =>
      null;

  @override
  String? enigmaEntropyHex(String riddle, String secret, int language) => null;

  @override
  String? mnemonicFromEntropy(String entropyHex, int language) => null;

  @override
  String? pbkdf2Derive(String pin, String saltHex, int keyLen) => null;

  @override
  Future<String?> pbkdf2DeriveAsync(
          String pin, String saltHex, int keyLen) async =>
      null;

  @override
  String? chacha20Encrypt(String plaintext, String pin, String saltHex) =>
      null;

  @override
  String? chacha20Decrypt(String ciphertextHex, String pin, String saltHex) =>
      null;

  @override
  String? hkdfExpand32(String prkHex, String info) => null;

  @override
  String? aeadEncryptWithKey(String plaintext, String keyHex) => null;

  @override
  String? aeadDecryptWithKey(String ciphertextHex, String keyHex) => null;

  @override
  bool constantTimeEquals(String a, String b) => a == b;

  @override
  String? historyEncrypt(String plaintext, String seedHex) => null;

  @override
  String? historyDecrypt(String cipherHex, String seedHex) => null;

  @override
  String hexEncode(Uint8List bytes) =>
      bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();

  @override
  Uint8List hexToBytes(String hex) {
    final result = Uint8List(hex.length ~/ 2);
    for (var i = 0; i < result.length; i++) {
      result[i] = int.parse(hex.substring(i * 2, i * 2 + 2), radix: 16);
    }
    return result;
  }
}
