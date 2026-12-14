/// Inert implementations of the **export** and **async worker** parts of
/// `ICryptoService` (T-034).
library;

import 'dart:typed_data';

mixin InertExport {
  Uint8List? derivePublicKeyForChain(
          String chain, String seedHex, String path) =>
      null;

  String? exportEncodedPrivateKey(String chain, String seedHex, String path) =>
      null;

  Future<List<Map<String, String>>?> deriveAccountsBatchAsync(
    String seedHex,
    List<(String, String)> targets,
  ) async =>
      null;

  String? pbkdf2Derive(String pin, String saltHex, int keyLen);

  Future<String?> pbkdf2DeriveAsync(
          String pin, String saltHex, int keyLen) async =>
      pbkdf2Derive(pin, saltHex, keyLen);

  String? mnemonicToSeed(String mnemonic, {String passphrase = ''});

  Future<String?> mnemonicToSeedAsync(String mnemonic,
          {String passphrase = ''}) async =>
      mnemonicToSeed(mnemonic, passphrase: passphrase);
}
