import '../core/interfaces/chain_host_service.dart';
import '../core/interfaces/crypto_service.dart';
import '../core/interfaces/export_service.dart';
import '../core/interfaces/wallet_service.dart';
import '../core/models/wallet_accounts.dart';

/// Derives the payloads the export screens display (ADR-011).
///
/// Thin composition over [IWalletService] (active vault, session PIN),
/// [IChainHostService] (Rust-held seed export), and [ICryptoService] (fallback
/// seed → encoded private key). It holds no state of its own: every call reads
/// the *current* session, so a vault switch or a lock is reflected immediately.
///
/// Encoding rules live in Rust (`crates/open-ledger-biz/src/export.rs`); raw
/// private keys are derived and zeroized inside Rust and never returned to Dart.
class ExportService implements IExportService {
  final IWalletService _wallet;
  final ICryptoService _crypto;
  final IChainHostService? _chainHost;

  ExportService({
    required this._wallet,
    required this._crypto,
    this._chainHost,
  });

  /// Importable-encoding names, keyed by chain id. Data, never localized.
  static const Map<String, String> _encodingLabels = {
    'ethereum': '0x + 32B hex',
    'bitcoin': 'WIF (mainnet, compressed)',
    'solana': 'base58 (64B keypair)',
    'tron': '32B hex',
    'sui': 'bech32 suiprivkey',
  };

  @override
  bool get hasPassphrase => _wallet.activeVault?.passphraseEncrypted != null;

  @override
  String? get fingerprint => _wallet.getAccounts()?.mnemonicFingerprint;

  @override
  List<ChainAccount> get accounts =>
      _wallet.getAccounts()?.accounts ?? const [];

  @override
  int get pinAttempts => _wallet.pinAttempts;

  @override
  int get maxPinAttempts => _wallet.maxPinAttempts;

  @override
  Future<bool> verifySessionPin(String pin) => _wallet.verifySessionPin(pin);

  @override
  Future<String?> revealMnemonic(String pin) => _wallet.revealMnemonic(pin);

  @override
  String? encodePrivateKey(ChainAccount account) {
    if (!_encodingLabels.containsKey(account.chain)) return null;
    if (!_wallet.isUnlocked) return null;

    // Prefer the Rust ChainHost (uses Rust-held Zeroizing seed directly).
    final host = _chainHost;
    if (host != null && host.isAvailable) {
      final fromHost =
          host.exportPrivateKey(account.chain, account.derivationPath);
      if (fromHost != null) return fromHost;
    }

    // Fallback when running without ChainHost (e.g. unit tests / older native lib).
    final seedHex = _wallet.seedHex;
    if (seedHex == null || seedHex.isEmpty) return null;
    return _crypto.exportEncodedPrivateKey(
      account.chain,
      seedHex,
      account.derivationPath,
    );
  }

  @override
  String? encodingLabel(ChainAccount account) => _encodingLabels[account.chain];
}
