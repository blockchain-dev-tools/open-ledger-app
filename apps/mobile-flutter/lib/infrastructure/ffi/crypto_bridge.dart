import 'dart:convert';
import 'dart:ffi';
import 'dart:io' show Platform;
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

// ═══════════════════════════════════════════════════════════════════════════
// FFI struct: matches rust/open-ledger-ffi/src/types.rs FfiResult
// ═══════════════════════════════════════════════════════════════════════════

final class FfiResult extends Struct {
  external Pointer<Utf8> data;

  @Int32()
  external int errorCode;

  external Pointer<Utf8> errorMsg;
}

// ═══════════════════════════════════════════════════════════════════════════
// FFI type definitions
// ═══════════════════════════════════════════════════════════════════════════

// -- fn() -> FfiResult
typedef _GenMnemonicC = Pointer<FfiResult> Function(Uint32);
typedef _GenMnemonicDart = Pointer<FfiResult> Function(int);

// -- fn(u32, u32) -> FfiResult
typedef _GenLangC = Pointer<FfiResult> Function(Uint32, Uint32);
typedef _GenLangDart = Pointer<FfiResult> Function(int, int);

// -- fn(*const c_char) -> u8
typedef _ValidateC = Uint8 Function(Pointer<Utf8>);
typedef _ValidateDart = int Function(Pointer<Utf8>);

// -- fn(*const c_char, u32) -> u8
typedef _ValidateLangC = Uint8 Function(Pointer<Utf8>, Uint32);
typedef _ValidateLangDart = int Function(Pointer<Utf8>, int);

// -- fn(*const c_char, *const c_char) -> u8
typedef _ConstantTimeEqC = Uint8 Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _ConstantTimeEqDart = int Function(Pointer<Utf8>, Pointer<Utf8>);

// -- fn(*const c_char) -> FfiResult
typedef _Fn1C = Pointer<FfiResult> Function(Pointer<Utf8>);
typedef _Fn1Dart = Pointer<FfiResult> Function(Pointer<Utf8>);

// -- fn(*const c_char, *const c_char) -> FfiResult
typedef _Fn2C = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _Fn2Dart = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>);

// -- fn(*const c_char, *const c_char, *const c_char) -> FfiResult
typedef _Fn3C = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>);
typedef _Fn3Dart = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>);

// -- fn(*const c_char, *const c_char, u32) -> FfiResult
typedef _EnigmaDeriveC = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>, Uint32);
typedef _EnigmaDeriveDart = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>, int);

// -- fn(*const c_char, u32) -> FfiResult
typedef _MnemonicFromEntropyC = Pointer<FfiResult> Function(Pointer<Utf8>, Uint32);
typedef _MnemonicFromEntropyDart = Pointer<FfiResult> Function(Pointer<Utf8>, int);

// -- fn(*const c_char, u32) -> FfiResult (count as a decimal string)
typedef _EnigmaCountC = Pointer<FfiResult> Function(Pointer<Utf8>, Uint32);
typedef _EnigmaCountDart = Pointer<FfiResult> Function(Pointer<Utf8>, int);

// -- fn(*const c_char, *const c_char, u32) -> FfiResult
typedef _Pbkdf2C = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>, Uint32);
typedef _Pbkdf2Dart = Pointer<FfiResult> Function(Pointer<Utf8>, Pointer<Utf8>, int);

// -- free_ffi_result(*mut FfiResult) -> void
typedef _FreeResultC = Void Function(Pointer<FfiResult>);
typedef _FreeResultDart = void Function(Pointer<FfiResult>);



// ═══════════════════════════════════════════════════════════════════════════
// Dart FFI bridge
// ═══════════════════════════════════════════════════════════════════════════
class CryptoBridge {
  CryptoBridge._();

  static final DynamicLibrary _lib = _loadLibrary();

  /// The loaded native library, shared with sibling FFI bindings so the
  /// platform-specific loading rules live in exactly one place.
  static DynamicLibrary get nativeLibrary => _lib;

  static DynamicLibrary _loadLibrary() {
    // iOS: Rust staticlib is linked into the main executable → symbols are
    // visible via DynamicLibrary.process().
    // Android: cdylib .so is bundled as a jniLib, opened by soname.
    // macOS (simulator/debug): same as iOS, static-linked into Runner.app.
    if (Platform.isIOS || Platform.isMacOS) {
      return DynamicLibrary.process();
    }
    return DynamicLibrary.open('libopen_ledger_crypto.so');
  }

  // ── Bound function handles ─────────────────────────────────────────

  static final _GenMnemonicDart _genMnemonic = _lib
      .lookupFunction<_GenMnemonicC, _GenMnemonicDart>('generate_mnemonic');

  static final _ValidateDart _validate = _lib
      .lookupFunction<_ValidateC, _ValidateDart>('validate_mnemonic');

  static final _Fn1Dart _reencode = _lib
      .lookupFunction<_Fn1C, _Fn1Dart>('reencode_mnemonic');

  static final _GenLangDart _genMnemonicLang = _lib
      .lookupFunction<_GenLangC, _GenLangDart>('generate_mnemonic_lang');

  static final _ValidateLangDart _validateLang = _lib
      .lookupFunction<_ValidateLangC, _ValidateLangDart>('validate_mnemonic_lang');

  static final _ConstantTimeEqDart _constantTimeEq = _lib
      .lookupFunction<_ConstantTimeEqC, _ConstantTimeEqDart>('constant_time_eq');

  static final _FreeResultDart _freeResult = _lib
      .lookupFunction<_FreeResultC, _FreeResultDart>('free_ffi_result');

  static final _Fn3Dart? _derivePubkeyForChain =
      _tryLookupFn3('derive_public_key_for_chain_ffi');

  static final _Fn3Dart? _deriveAccountByPath =
      _tryLookupFn3('derive_account_by_path_ffi');

  static final _Fn3Dart? _exportEncodedPrivkey =
      _tryLookupFn3('export_encoded_private_key_ffi');

  static _Fn3Dart? _tryLookupFn3(String symbol) {
    try {
      return _lib.lookupFunction<_Fn3C, _Fn3Dart>(symbol);
    } catch (_) {
      return null;
    }
  }

  static final _Fn2Dart _deriveEthAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_eth_address_ffi');

  static final _Fn2Dart _deriveSolAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_sol_address_ffi');

  static final _Fn2Dart _deriveBtcAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_btc_address_ffi');

  static final _Fn2Dart _deriveTronAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_tron_address_ffi');

  static final _Fn2Dart _deriveSuiAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_sui_address_ffi');

  static final _Fn2Dart _deriveNearAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_near_address_ffi');

  static final _Fn2Dart _deriveTonAddr = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('derive_ton_address_ffi');

  static final _Fn1Dart _p2wpkh = _lib
      .lookupFunction<_Fn1C, _Fn1Dart>('p2wpkh_address_ffi');

  static final _Fn1Dart _tronFromPubkey = _lib
      .lookupFunction<_Fn1C, _Fn1Dart>('tron_address_from_pubkey_ffi');

  static final _Fn1Dart _suiAddr = _lib
      .lookupFunction<_Fn1C, _Fn1Dart>('sui_address_ffi');

  static final _EnigmaDeriveDart _enigmaDerive = _lib
      .lookupFunction<_EnigmaDeriveC, _EnigmaDeriveDart>('enigma_derive_mnemonic');

  static final _EnigmaDeriveDart _enigmaEntropyHex = _lib
      .lookupFunction<_EnigmaDeriveC, _EnigmaDeriveDart>('enigma_entropy_hex');

  static final _EnigmaCountDart _enigmaMatchCount = _lib
      .lookupFunction<_EnigmaCountC, _EnigmaCountDart>('enigma_match_count');

  static final _MnemonicFromEntropyDart _mnemonicFromEntropy = _lib
      .lookupFunction<_MnemonicFromEntropyC, _MnemonicFromEntropyDart>('mnemonic_from_entropy');

  static final _Pbkdf2Dart _pbkdf2 = _lib
      .lookupFunction<_Pbkdf2C, _Pbkdf2Dart>('pbkdf2_derive');

  static final _Fn2Dart _mnemonicToSeed = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('mnemonic_to_seed');

  static final _Fn3Dart _chacha20Enc = _lib
      .lookupFunction<_Fn3C, _Fn3Dart>('chacha20_encrypt');

  static final _Fn3Dart _chacha20Dec = _lib
      .lookupFunction<_Fn3C, _Fn3Dart>('chacha20_decrypt');

  static final _Fn2Dart _historyEnc = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('history_encrypt');

  static final _Fn2Dart _historyDec = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('history_decrypt');

  // ── Key hierarchy (HKDF-Expand + raw-key AEAD) ─────────────────────

  static final _Fn2Dart _hkdfExpand32 = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('hkdf_expand32');

  static final _Fn2Dart _aeadEncWithKey = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('aead_encrypt_with_key');

  static final _Fn2Dart _aeadDecWithKey = _lib
      .lookupFunction<_Fn2C, _Fn2Dart>('aead_decrypt_with_key');

  // ── Internal helpers ───────────────────────────────────────────────

  static Pointer<Utf8> _str(String s) => s.toNativeUtf8();

  /// Extract data from FfiResult. Throws on error. Frees the result.
  static String _resultToStr(Pointer<FfiResult> r) {
    final result = r.ref;
    if (result.errorCode != 0) {
      final msg = result.errorMsg == nullptr ? 'Unknown error' : result.errorMsg.toDartString();
      _freeResult(r);
      throw Exception('CryptoError(${result.errorCode}): $msg');
    }
    final s = result.data == nullptr ? '' : result.data.toDartString();
    _freeResult(r);
    return s;
  }

  /// Extract optional data from FfiResult. Returns null on error.
  static String? _resultToOptionalStr(Pointer<FfiResult> r) {
    final result = r.ref;
    if (result.errorCode != 0) {
      _freeResult(r);
      return null;
    }
    final s = result.data == nullptr ? '' : result.data.toDartString();
    _freeResult(r);
    return s;
  }

  /// Extract hex data as bytes from FfiResult.
  /// Extract optional hex data as bytes.
  static Uint8List? _resultToOptionalBytes(Pointer<FfiResult> r) {
    final hex = _resultToOptionalStr(r);
    if (hex == null) return null;
    return hexToBytes(hex);
  }

  // ── Public hex utilities ───────────────────────────────────────────

  static String hexEncode(Uint8List bytes) {
    return bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();
  }

  static Uint8List hexToBytes(String hex) {
    if (hex.length % 2 != 0) {
      throw ArgumentError('Invalid hex string (odd length)');
    }
    return Uint8List.fromList(List.generate(
      hex.length ~/ 2,
      (i) => int.parse(hex.substring(i * 2, i * 2 + 2), radix: 16),
    ));
  }

  // ═══════════════════════════════════════════════════════════════════
  // Public API — Group 1: BIP-39 mnemonic
  // ═══════════════════════════════════════════════════════════════════

  static String generateMnemonic({int strength = 128}) {
    return _resultToStr(_genMnemonic(strength));
  }

  static bool validateMnemonic(String mnemonic) {
    final arg = _str(mnemonic);
    try {
      final result = _validate(arg);
      return result != 0;
    } finally {
      calloc.free(arg);
    }
  }

  static String reencodeMnemonic(String mnemonic) {
    final arg = _str(mnemonic);
    try {
      return _resultToStr(_reencode(arg));
    } finally {
      calloc.free(arg);
    }
  }

  static String? generateMnemonicLang({int strength = 128, required int language}) {
    return _resultToOptionalStr(_genMnemonicLang(strength, language));
  }

  static bool validateMnemonicLang(String mnemonic, int language) {
    final arg = _str(mnemonic);
    try {
      return _validateLang(arg, language) != 0;
    } finally {
      calloc.free(arg);
    }
  }

  // ═══════════════════════════════════════════════════════════════════
  // Public API — Group 1b: Enigma
  // ═══════════════════════════════════════════════════════════════════

  static String? enigmaDeriveMnemonic(String riddle, String secret, int language) {
    final r = _str(riddle);
    final s = _str(secret);
    try {
      return _resultToOptionalStr(_enigmaDerive(r, s, language));
    } finally {
      calloc.free(r);
      calloc.free(s);
    }
  }

  static String? enigmaEntropyHex(String riddle, String secret, int language) {
    final r = _str(riddle);
    final s = _str(secret);
    try {
      return _resultToOptionalStr(_enigmaEntropyHex(r, s, language));
    } finally {
      calloc.free(r);
      calloc.free(s);
    }
  }

  /// Number of BIP-39 words matched by [riddle] in [language].
  ///
  /// Applies the same tokenisation and derivation cap as
  /// [enigmaDeriveMnemonic], so the count always reflects what actually feeds
  /// the entropy. Returns null on failure.
  static int? enigmaMatchCount(String riddle, int language) {
    final r = _str(riddle);
    try {
      final raw = _resultToOptionalStr(_enigmaMatchCount(r, language));
      return raw == null ? null : int.tryParse(raw);
    } finally {
      calloc.free(r);
    }
  }

  static String? mnemonicFromEntropy(String entropyHex, int language) {
    final e = _str(entropyHex);
    try {
      return _resultToOptionalStr(_mnemonicFromEntropy(e, language));
    } finally {
      calloc.free(e);
    }
  }

  // ═══════════════════════════════════════════════════════════════════
  // Public API — Safe public-key / account / PIN-gated export (T-034)
  // ═══════════════════════════════════════════════════════════════════

  /// Derive the chain's **real** public key bytes directly from seed + path
  /// without exposing raw private keys across FFI.
  static Uint8List? derivePublicKeyForChain(
      String chain, String seedHex, String path) {
    final fn = _derivePubkeyForChain;
    if (fn == null) return null;
    final c = _str(chain);
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalBytes(fn(c, s, p));
    } finally {
      calloc.free(c);
      calloc.free(s);
      calloc.free(p);
    }
  }

  /// Stateless `{address, publicKey}` derivation for a single `(chain, path)`.
  static (String, String)? deriveAccountByPath(
      String chain, String seedHex, String path) {
    final fn = _deriveAccountByPath;
    if (fn == null) return null;
    final c = _str(chain);
    final s = _str(seedHex);
    final p = _str(path);
    try {
      final json = _resultToOptionalStr(fn(c, s, p));
      if (json == null || json.isEmpty) return null;
      final map = jsonDecode(json);
      if (map is! Map<String, dynamic>) return null;
      final address = map['address'];
      final publicKey = map['public_key'];
      if (address is! String || address.isEmpty || publicKey is! String) {
        return null;
      }
      return (address, publicKey);
    } catch (_) {
      return null;
    } finally {
      calloc.free(c);
      calloc.free(s);
      calloc.free(p);
    }
  }

  /// PIN-gated private key export (ADR-011 §3 / T-034): derives and encodes
  /// inside Rust, returning only the chain-specific importable string.
  static String? exportEncodedPrivateKey(
      String chain, String seedHex, String path) {
    final fn = _exportEncodedPrivkey;
    if (fn == null) return null;
    final c = _str(chain);
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(fn(c, s, p));
    } finally {
      calloc.free(c);
      calloc.free(s);
      calloc.free(p);
    }
  }

  /// Off-main-isolate batch account derivation via `Isolate.run` (T-034).
  static Future<List<Map<String, String>>?> deriveAccountsBatchAsync(
    String seedHex,
    List<(String, String)> targets,
  ) {
    return Isolate.run(() {
      if (_deriveAccountByPath == null) return null;
      final out = <Map<String, String>>[];
      for (final (chain, path) in targets) {
        final pair = deriveAccountByPath(chain, seedHex, path);
        if (pair != null) {
          out.add({
            'chain': chain,
            'path': path,
            'address': pair.$1,
            'publicKey': pair.$2,
          });
        }
      }
      return out;
    });
  }

  // ═══════════════════════════════════════════════════════════════════
  // Public API — Group 5: Address from seed + path
  // ═══════════════════════════════════════════════════════════════════

  static String? deriveEthAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveEthAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  static String? deriveSolAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveSolAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  static String? deriveBtcAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveBtcAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  static String? deriveTronAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveTronAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  static String? deriveSuiAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveSuiAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  /// NEAR 隐式账户地址（ed25519 公钥的 hex）。
  static String? deriveNearAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveNearAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  /// TON Wallet v4r2 地址（base64url，bounceable）。
  static String? deriveTonAddress(String seedHex, String path) {
    final s = _str(seedHex);
    final p = _str(path);
    try {
      return _resultToOptionalStr(_deriveTonAddr(s, p));
    } finally {
      calloc.free(s);
      calloc.free(p);
    }
  }

  // ═══════════════════════════════════════════════════════════════════
  // Public API — Group 6: Address from public key
  // ═══════════════════════════════════════════════════════════════════

  static String? p2wpkhAddress(String compressedPubkeyHex) {
    final k = _str(compressedPubkeyHex);
    try {
      return _resultToOptionalStr(_p2wpkh(k));
    } finally {
      calloc.free(k);
    }
  }

  static String? tronAddressFromPubkey(String uncompressedPubkeyHex) {
    final k = _str(uncompressedPubkeyHex);
    try {
      return _resultToOptionalStr(_tronFromPubkey(k));
    } finally {
      calloc.free(k);
    }
  }

  static String? suiAddress(String ed25519PubkeyHex) {
    final k = _str(ed25519PubkeyHex);
    try {
      return _resultToOptionalStr(_suiAddr(k));
    } finally {
      calloc.free(k);
    }
  }

  // ═══════════════════════════════════════════════════════════════════
  // Public API — Group 7: PIN auth + mnemonic encryption
  // ═══════════════════════════════════════════════════════════════════

  static String? pbkdf2Derive(String pin, String saltHex, int keyLen) {
    final p = _str(pin);
    final s = _str(saltHex);
    try {
      return _resultToOptionalStr(_pbkdf2(p, s, keyLen));
    } finally {
      calloc.free(p);
      calloc.free(s);
    }
  }

  /// Runs 100k-round PBKDF2 off the UI main isolate (T-034).
  static Future<String?> pbkdf2DeriveAsync(
      String pin, String saltHex, int keyLen) {
    return Isolate.run(() => pbkdf2Derive(pin, saltHex, keyLen));
  }

  static String? mnemonicToSeed(String mnemonic, {String passphrase = ''}) {
    final m = _str(mnemonic);
    final pp = _str(passphrase);
    try {
      return _resultToOptionalStr(_mnemonicToSeed(m, pp));
    } finally {
      calloc.free(m);
      calloc.free(pp);
    }
  }

  /// Runs BIP-39 seed derivation off the UI main isolate (T-034).
  static Future<String?> mnemonicToSeedAsync(String mnemonic,
      {String passphrase = ''}) {
    return Isolate.run(() => mnemonicToSeed(mnemonic, passphrase: passphrase));
  }

  static String? chacha20Encrypt(String plaintext, String pin, String saltHex) {
    final pt = _str(plaintext);
    final p = _str(pin);
    final s = _str(saltHex);
    try {
      return _resultToOptionalStr(_chacha20Enc(pt, p, s));
    } finally {
      calloc.free(pt);
      calloc.free(p);
      calloc.free(s);
    }
  }

  static String? chacha20Decrypt(String ciphertextHex, String pin, String saltHex) {
    final ct = _str(ciphertextHex);
    final p = _str(pin);
    final s = _str(saltHex);
    try {
      return _resultToOptionalStr(_chacha20Dec(ct, p, s));
    } finally {
      calloc.free(ct);
      calloc.free(p);
      calloc.free(s);
    }
  }

  static String? historyEncrypt(String plaintext, String seedHex) {
    final pt = _str(plaintext);
    final s = _str(seedHex);
    try {
      return _resultToOptionalStr(_historyEnc(pt, s));
    } finally {
      calloc.free(pt);
      calloc.free(s);
    }
  }

  // ── Key hierarchy (HKDF-Expand + raw-key AEAD) ─────────────────────

  static String? hkdfExpand32(String prkHex, String info) {
    final k = _str(prkHex);
    final i = _str(info);
    try {
      return _resultToOptionalStr(_hkdfExpand32(k, i));
    } finally {
      calloc.free(k);
      calloc.free(i);
    }
  }

  static String? aeadEncryptWithKey(String plaintext, String keyHex) {
    final pt = _str(plaintext);
    final k = _str(keyHex);
    try {
      return _resultToOptionalStr(_aeadEncWithKey(pt, k));
    } finally {
      calloc.free(pt);
      calloc.free(k);
    }
  }

  static String? aeadDecryptWithKey(String ciphertextHex, String keyHex) {
    final ct = _str(ciphertextHex);
    final k = _str(keyHex);
    try {
      return _resultToOptionalStr(_aeadDecWithKey(ct, k));
    } finally {
      calloc.free(ct);
      calloc.free(k);
    }
  }

  static String? historyDecrypt(String cipherHex, String seedHex) {
    final ct = _str(cipherHex);
    final s = _str(seedHex);
    try {
      return _resultToOptionalStr(_historyDec(ct, s));
    } finally {
      calloc.free(ct);
      calloc.free(s);
    }
  }

  /// Constant-time string comparison (see `ICryptoService.constantTimeEquals`).
  static bool constantTimeEquals(String a, String b) {
    final ap = _str(a);
    final bp = _str(b);
    try {
      return _constantTimeEq(ap, bp) != 0;
    } finally {
      calloc.free(ap);
      calloc.free(bp);
    }
  }
}

class Bip39Language {
  Bip39Language._();
  static const int english = 0;
  static const int chineseSimplified = 1;
  static const int chineseTraditional = 2;
  static const int czech = 3;
  static const int french = 4;
  static const int italian = 5;
  static const int japanese = 6;
  static const int korean = 7;
  static const int portuguese = 8;
  static const int spanish = 9;
}
