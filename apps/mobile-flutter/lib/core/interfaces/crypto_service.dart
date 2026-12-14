import 'dart:typed_data';

/// Abstract interface for all cryptographic operations.
///
/// Implemented by [CryptoBridge] (`lib/infrastructure/ffi/crypto_bridge.dart`)
/// which delegates to the Rust `open_ledger_crypto` crate via `dart:ffi`.
///
/// Services depend on this interface, never on the concrete FFI implementation.
/// This enables unit testing with mock crypto providers (no Rust .so required).
abstract class ICryptoService {
  // ── BIP-39 Mnemonic ─────────────────────────────────────────────────

  /// Generate a BIP-39 mnemonic phrase.
  /// [strength] must be 128 (12 words) or 256 (24 words).
  String generateMnemonic({int strength = 128});

  /// Validate a BIP-39 mnemonic phrase.
  bool validateMnemonic(String mnemonic);

  /// Re-encode a mnemonic (normalize, validate, canonical form).
  String reencodeMnemonic(String mnemonic);

  /// Generate a BIP-39 mnemonic with a specific language.
  String? generateMnemonicLang({int strength = 128, required int language});

  /// Validate a BIP-39 mnemonic against a specific language.
  bool validateMnemonicLang(String mnemonic, int language);

  // ── Safe Public-Key & PIN-Gated Export Derivation (T-034) ───────────
  //
  // Legacy raw-private-key derivation (`deriveSecp256k1PrivateKey`,
  // `deriveSecp256k1Extended`, `deriveEd25519PrivateKey`), raw-key signing
  // (`signEth*`, `signSolanaMessage`), raw-key pubkey/address helpers, and
  // `parseSignData` have been removed: signing goes through `IChainHostService`,
  // account derivation returns only public keys/addresses, and PIN-gated
  // private key export returns only the chain-encoded string.

  /// Derive the chain's **real** public key bytes directly from [seedHex] + [path]
  /// without ever returning raw private keys across FFI (T-034).
  ///
  /// Ethereum/Tron → uncompressed 65B, Bitcoin → compressed 33B,
  /// Solana/Sui/NEAR/TON → Ed25519 32B.
  Uint8List? derivePublicKeyForChain(String chain, String seedHex, String path);

  /// PIN-gated private key export (ADR-011 §3 / T-034): derive and encode the
  /// chain's **importable** private key inside Rust without returning raw
  /// private key bytes to Dart.
  String? exportEncodedPrivateKey(String chain, String seedHex, String path);

  /// Off-main-isolate batch account derivation (`chain`, `path`) →
  /// `[{chain, path, address, publicKey}]`. Returns `null` when unavailable
  /// so callers can fall back to per-chain derivation.
  Future<List<Map<String, String>>?> deriveAccountsBatchAsync(
    String seedHex,
    List<(String, String)> targets,
  ) async =>
      null;

  // ── Address from Seed + Path ────────────────────────────────────────

  /// Derive an Ethereum address from BIP-39 seed + BIP-32 path.
  String? deriveEthAddress(String seedHex, String path);

  /// Derive a Solana address from BIP-39 seed + SLIP-10 path.
  String? deriveSolAddress(String seedHex, String path);

  /// Derive a Bitcoin P2WPKH address (bech32) from seed + BIP-84 path.
  String? deriveBtcAddress(String seedHex, String path);

  /// Derive a Tron address (base58check) from seed + BIP-44 path.
  String? deriveTronAddress(String seedHex, String path);

  /// Derive a Sui address from seed + SLIP-10 path.
  String? deriveSuiAddress(String seedHex, String path);

  /// Derive a NEAR implicit-account id (hex ed25519 public key).
  String? deriveNearAddress(String seedHex, String path);

  /// Derive a TON Wallet v4r2 address (base64url, bounceable).
  String? deriveTonAddress(String seedHex, String path);

  // ── Address from Public Key ─────────────────────────────────────────

  /// Derive a Bitcoin P2WPKH bech32 address from compressed public key.
  String? p2wpkhAddress(String compressedPubkeyHex);

  /// Derive a Tron base58check address from uncompressed public key.
  String? tronAddressFromPubkey(String uncompressedPubkeyHex);

  /// Derive a Sui address from an Ed25519 public key.
  String? suiAddress(String ed25519PubkeyHex);

  // ── Enigma ─────────────────────────────────────────────────────────

  /// Generate a deterministic 24-word Enigma mnemonic from riddle + secret.
  ///
  /// [language] is the [Bip39Language] code (0–9). Uses that language for
  /// riddle tokenization and output wordlist. Returns null on error.
  String? enigmaDeriveMnemonic(String riddle, String secret, int language);

  /// Get the raw entropy hex for an Enigma mnemonic (before BIP-39 encoding).
  String? enigmaEntropyHex(String riddle, String secret, int language);

  /// Convert raw entropy hex to a BIP-39 mnemonic with the given language.
  String? mnemonicFromEntropy(String entropyHex, int language);

  // ── PIN auth + Mnemonic Encryption ─────────────────────────────────

  /// Derive a key from PIN + salt using PBKDF2-HMAC-SHA256 (100k iterations).
  String? pbkdf2Derive(String pin, String saltHex, int keyLen);

  /// Off-main-isolate PBKDF2-HMAC-SHA256 (100k iterations) so unlock / change-PIN
  /// animations do not drop UI frames (T-034).
  Future<String?> pbkdf2DeriveAsync(String pin, String saltHex, int keyLen) async =>
      pbkdf2Derive(pin, saltHex, keyLen);

  /// Derive a 64-byte BIP-39 seed from mnemonic + optional passphrase.
  String? mnemonicToSeed(String mnemonic, {String passphrase = ''});

  /// Off-main-isolate BIP-39 seed derivation (2048 PBKDF2 rounds, T-034).
  Future<String?> mnemonicToSeedAsync(String mnemonic,
          {String passphrase = ''}) async =>
      mnemonicToSeed(mnemonic, passphrase: passphrase);

  /// Encrypt plaintext using ChaCha20-Poly1305 with a PIN-derived key.
  String? chacha20Encrypt(String plaintext, String pin, String saltHex);

  /// Decrypt hex-encoded ciphertext (12B nonce || ciphertext+tag).
  String? chacha20Decrypt(String ciphertextHex, String pin, String saltHex);

  // ── Key hierarchy (tier verifier) ───────────────────────────────────

  /// HKDF-Expand (RFC 5869 §2.3) of the master key [prkHex] under the
  /// domain-separation label [info] → 32 bytes as hex.
  ///
  /// Lets one PBKDF2 master key serve several contexts (tier verifier vs vault
  /// payload) without ever using the same key bytes for two kinds of data.
  /// Cost is one HMAC — negligible next to PBKDF2.
  String? hkdfExpand32(String prkHex, String info);

  /// AEAD-encrypt [plaintext] under the raw 32-byte key [keyHex].
  ///
  /// Returns hex of `nonce(12B) ‖ ciphertext+tag`. Unlike [chacha20Encrypt]
  /// this does **not** derive the key from a PIN, so a caller that already
  /// holds a derived key never pays for a second PBKDF2.
  String? aeadEncryptWithKey(String plaintext, String keyHex);

  /// AEAD-decrypt [ciphertextHex] under [keyHex].
  ///
  /// Returns `null` when the key is wrong or the payload is corrupt — never a
  /// partial plaintext — so callers can treat `null` as "did not match".
  String? aeadDecryptWithKey(String ciphertextHex, String keyHex);

  /// Compare two strings in constant time (no early exit on first mismatch).
  ///
  /// Used to compare PIN hashes without leaking, via timing, the position of
  /// the first differing byte. Implemented in the Rust SDK.
  bool constantTimeEquals(String a, String b);

  /// Encrypt plaintext with a key derived from the BIP-39 [seedHex]
  /// (PBKDF2 domain-separated → ChaCha20-Poly1305).
  ///
  /// Used to persist the signing history at rest without involving the PIN.
  /// Returns hex-encoded ciphertext, or null on failure.
  String? historyEncrypt(String plaintext, String seedHex);

  /// Decrypt history ciphertext produced by [historyEncrypt].
  /// Returns the plaintext, or null on failure (wrong seed / corruption).
  String? historyDecrypt(String cipherHex, String seedHex);

  // ── Hex Utilities ──────────────────────────────────────────────────

  /// Encode bytes to lowercase hex string.
  String hexEncode(Uint8List bytes);

  /// Decode hex string to bytes.
  Uint8List hexToBytes(String hex);
}
