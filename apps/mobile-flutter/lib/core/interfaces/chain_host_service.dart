import 'dart:typed_data';

import '../models/chain_host_reply.dart';
import '../models/ur_qr.dart';

/// One locally derived account: display address plus the chain's real public
/// key (uncompressed 65B for ETH/Tron, compressed 33B for BTC, Ed25519 32B for
/// Solana/Sui).
class ChainAccountMaterial {
  const ChainAccountMaterial({required this.address, required this.publicKeyHex});

  final String address;
  final String publicKeyHex;
}

/// Host bridge for the Rust chain-app runtime (stage 2b).
///
/// Only commands already migrated are routed here; the caller keeps using the
/// legacy Dart implementation whenever a call returns `null` (binding missing,
/// module error, or a reply shape the adapter does not handle). That fallback
/// is what makes the migration incremental instead of a flag day.
abstract class IChainHostService {
  /// Whether the native binding is usable. `false` on platforms or builds
  /// where the symbol was not linked.
  bool get isAvailable;

  /// Hands the seed to the Rust side (it never comes back). Passing `null` or
  /// an empty string locks the host and clears the key material.
  void setSeed(String? seedHex);

  /// Switches the active module (Ledger "open app"). No-op when the requested
  /// module is already open.
  void openApp(String moduleId);

  /// Submits one complete APDU. Returns `null` to request the legacy path.
  ChainHostReply? submit(Uint8List apdu);

  /// Submits a decoded Keystone `eth-sign-request` CBOR payload through
  /// `Wire::Ur` (T-032). Returns [ChainHostReview] on success,
  /// `ChainHostStatus('error', status: ...)` on host/validation error (e.g.
  /// duplicate/missing `request-id`, address mismatch), or `null` when the
  /// native symbol is unavailable.
  ChainHostReply? submitUr(Uint8List cbor);

  /// Clears the session-scoped QR `request-id` deduplication cache (I9 / I15.2),
  /// e.g. on QR session timeout.
  void clearUrDedup();

  /// Resolves a parked review. Returns the bytes to send to the wallet, or
  /// `null` when the host could not produce a terminal response.
  Uint8List? resolve(int reviewId, {required bool approved});

  /// Derives the local account `addressIndex` of the module's first account
  /// profile (`LocalCommand::DeriveAccount`). Returns `null` to fall back to
  /// the legacy Dart derivation.
  ChainAccountMaterial? deriveAccount(
    String moduleId, {
    int accountProfileIndex = 0,
    required int addressIndex,
  });

  /// Derives `{address, publicKeyHex}` for any valid custom derivation [path]
  /// using the Rust-held seed (T-034). Raw private keys never leave Rust.
  ChainAccountMaterial? deriveAccountByPath(String chain, String path) => null;

  /// PIN-gated private key export (ADR-011 §3 / T-034): derives and encodes
  /// the account's importable private key inside Rust using the Rust-held seed.
  String? exportPrivateKey(String chain, String path) => null;

  /// Encrypts signing-history JSON using the Rust-held active vault seed
  /// (I10 / T-034). Returns `null` when locked or symbol unavailable.
  String? historyEncrypt(String plaintext) => null;

  /// Decrypts signing-history ciphertext using the Rust-held active vault seed
  /// (I10 / T-034). Returns `null` when locked, wrong vault, or unavailable.
  String? historyDecrypt(String cipherHex) => null;

  /// Stores an unlocked vault's secrets in Rust `Zeroizing` memory (I5 / T-034).
  /// Returns `true` when accepted by Rust; `false` when the symbol is missing
  /// (older native library), allowing callers to degrade cleanly.
  bool storeVaultSession({
    required String vaultId,
    required String seedHex,
    required String mnemonic,
    required String passphrase,
  }) =>
      false;

  /// Activates a vault already stored in the Rust `Zeroizing` session without
  /// passing `seedHex` across FFI (I5 / T-034).
  bool activateVault(String vaultId) => false;

  /// Removes and zeroizes a single vault's secrets from Rust memory (I5 / T-034).
  void removeVaultSession(String vaultId) {}

  /// Read-only backup verification against Rust-held session secrets
  /// (ADR-011 §5 / T-034). Returns `'match'`, `'mismatch'`, `'unavailable'`,
  /// or `null` when the native symbol is unavailable.
  String? verifyBackup({
    required String mode,
    required String inputA,
    String inputB = '',
    String expected = '',
  }) =>
      null;

  /// Encodes Keystone `crypto-account` / `crypto-multi-accounts` QR frames
  /// using the Rust-held active vault seed (T-034).
  CryptoAccountExport? encodeCryptoAccount({
    required String path,
    int count = 1,
    bool accountLevel = false,
    int fragmentLength = 0,
  }) =>
      null;

  /// Drops the seed and invalidates every pending approval.
  void lock();

  /// Binds the host to [vaultId] so frozen approvals commit to the real active
  /// vault instead of the default placeholder. Invalidates prior vault
  /// approvals and clears any previous vault seed.
  void switchVault(String vaultId);
}
