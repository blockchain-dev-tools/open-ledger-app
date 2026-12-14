import '../core/interfaces/account_service.dart';
import '../core/interfaces/chain_host_service.dart';
import '../core/interfaces/crypto_service.dart';
import '../core/models/bitcoin_address_type.dart';
import '../core/models/chain.dart';
import '../core/models/wallet_accounts.dart';
import '../utils/fnv.dart';

/// Account derivation service — extracts account management from WalletService.
///
/// Implements [IAccountService] so [WalletService] depends on the interface,
/// not the concrete implementation.
///
/// Responsibilities:
/// - Derive default accounts for all 5 chains (ETH, SOL, BTC, TRX, SUI).
/// - Derive a single chain account from seed + path.
/// - Pure-data list operations (add/remove accounts from a [WalletAccounts]).
///
/// All cryptographic operations go through the injected [ICryptoService].
/// This service does NOT access storage or check wallet lock state —
/// those concerns belong to [WalletService].
class AccountService implements IAccountService {
  final ICryptoService _crypto;

  /// Rust chain-app host (stage 4). When present, derivation goes through
  /// `LocalCommand::DeriveAccount`, so the seed never crosses FFI per call.
  /// Any failure falls back to [ICryptoService] — the migration stays
  /// reversible per chain.
  final IChainHostService? _chainHost;

  AccountService({required this._crypto, this._chainHost});

  /// Chain id → Rust module id.
  static const Map<String, String> _moduleIds = {
    'ethereum': 'openledger.ethereum',
    'solana': 'openledger.solana',
    'bitcoin': 'openledger.bitcoin',
    'tron': 'openledger.tron',
    'sui': 'openledger.sui',
    'near': 'openledger.near',
    'ton': 'openledger.ton',
  };

  // ── Default derivation paths ──────────────────────────────────────────

  /// Account-0 paths for the chains a new vault shows by default, derived
  /// from the [Chain] registry so the UI can never disagree with what gets
  /// derived here.
  static final Map<String, String> _defaultPaths = Map.unmodifiable({
    for (final chain in Chain.defaultVisible)
      chain.id: chain.defaultAccountPath,
  });

  @override
  Map<String, String> get defaultPaths => _defaultPaths;

  // ── Derive default accounts for all chains ────────────────────────────

  @override
  Future<WalletAccounts> deriveDefaultAccounts(
      String mnemonic, String passphrase, String seedHex) async {
    final accounts = <ChainAccount>[];

    // Prefer off-main-isolate batch derivation (Isolate.run) so multi-chain
    // unlock does not drop UI frames (T-034). Raw private keys stay in Rust.
    final targets = [
      for (final entry in defaultPaths.entries) (entry.key, entry.value),
    ];
    final batched = seedHex.isNotEmpty
        ? await _crypto.deriveAccountsBatchAsync(seedHex, targets)
        : null;
    if (batched != null && batched.isNotEmpty) {
      for (final item in batched) {
        final chain = item['chain'];
        final path = item['path'];
        final address = item['address'];
        final publicKey = item['publicKey'];
        if (chain != null && path != null && address != null && publicKey != null) {
          accounts.add(ChainAccount(
            chain: chain,
            address: address,
            derivationPath: path,
            publicKey: publicKey,
          ));
        }
      }
    } else {
      for (final entry in defaultPaths.entries) {
        final account =
            await deriveSingleAccount(entry.key, entry.value, seedHex);
        if (account != null) {
          accounts.add(account);
        }
      }
    }

    final fingerprint = fnv1aFingerprint(mnemonic);
    return WalletAccounts(
      accounts: accounts,
      mnemonicFingerprint: fingerprint,
    );
  }

  // ── Derive a single chain account ─────────────────────────────────────

  @override
  Future<ChainAccount?> deriveSingleAccount(
      String chain, String path, String seedHex) async {
    final fromHost = _deriveViaHost(chain, path, seedHex);
    if (fromHost != null) return fromHost;

    if (seedHex.isEmpty) return null;
    final address = _deriveAddress(chain, seedHex, path);
    if (address == null) return null;

    // Derive the chain's real public key directly inside Rust without ever
    // returning raw private key bytes across FFI to Dart (T-034 / ADR-011 §4).
    final pubKeyBytes = _crypto.derivePublicKeyForChain(chain, seedHex, path);
    if (pubKeyBytes == null) return null;

    return ChainAccount(
      chain: chain,
      address: address,
      derivationPath: path,
      publicKey: _crypto.hexEncode(pubKeyBytes),
    );
  }

  /// 本机账户统一入口：标准账户模板走 Rust 链模块 `LocalCommand::DeriveAccount`，
  /// 任意合法自定义路径走 `chain_host_derive_account_by_path`（私钥仅在 Rust 内
  /// 派生并零化，永不跨 FFI 回传给 Dart，T-034）。
  ///
  /// Bitcoin 有四种地址类型，每种都是模板 `m/{44,49,84,86}'/0'/0'/0/{index}`；
  /// 类型由路径决定，并作为 `accountProfileIndex` 传给模块。
  ChainAccount? _deriveViaHost(String chain, String path, String seedHex) {
    final host = _chainHost;
    if (host == null || !host.isAvailable) return null;
    final moduleId = _moduleIds[chain];
    if (moduleId == null) return null;

    if (seedHex.isNotEmpty) {
      host.setSeed(seedHex);
    }

    Chain? model;
    for (final candidate in Chain.values) {
      if (candidate.id == chain) {
        model = candidate;
        break;
      }
    }
    if (model != null) {
      final index = model.accountIndexFromPath(path);
      var profileIndex = 0;
      var matchesStandard = false;
      if (model == Chain.bitcoin) {
        final type = BitcoinAddressType.fromPath(path);
        if (type != null && type.pathForIndex(index) == path) {
          profileIndex = type.profileIndex;
          matchesStandard = true;
        }
      } else if (model.accountPathForIndex(index) == path) {
        matchesStandard = true;
      }

      if (matchesStandard) {
        final material = host.deriveAccount(
          moduleId,
          accountProfileIndex: profileIndex,
          addressIndex: index,
        );
        if (material != null) {
          return ChainAccount(
            chain: chain,
            address: material.address,
            derivationPath: path,
            publicKey: material.publicKeyHex,
          );
        }
      }
    }

    // Custom valid derivation path: derive `{address, public_key}` inside Rust
    // using the host's held seed — never return raw private keys to Dart.
    final custom = host.deriveAccountByPath(chain, path);
    if (custom == null) return null;
    return ChainAccount(
      chain: chain,
      address: custom.address,
      derivationPath: path,
      publicKey: custom.publicKeyHex,
    );
  }

  /// Per-chain address derivation (each chain has its own scheme + path).
  String? _deriveAddress(String chain, String seedHex, String path) {
    switch (chain) {
      case 'ethereum':
        return _crypto.deriveEthAddress(seedHex, path);
      case 'solana':
        return _crypto.deriveSolAddress(seedHex, path);
      case 'bitcoin':
        return _crypto.deriveBtcAddress(seedHex, path);
      case 'tron':
        return _crypto.deriveTronAddress(seedHex, path);
      case 'sui':
        return _crypto.deriveSuiAddress(seedHex, path);
      case 'near':
        return _crypto.deriveNearAddress(seedHex, path);
      case 'ton':
        return _crypto.deriveTonAddress(seedHex, path);
      default:
        return null;
    }
  }

  // ── Pure-data list operations ─────────────────────────────────────────

  @override
  WalletAccounts addAccountToList(
      WalletAccounts accounts, ChainAccount account) {
    // Check for duplicates (same address + chain)
    final existing = accounts.accounts
        .where((a) => a.address == account.address && a.chain == account.chain);
    if (existing.isNotEmpty) return accounts;

    return accounts.copyWith(
      accounts: [...accounts.accounts, account],
    );
  }

  @override
  WalletAccounts removeAccountFromList(
      WalletAccounts accounts, String chain, String address) {
    return accounts.copyWith(
      accounts: accounts.accounts
          .where((a) => !(a.chain == chain && a.address == address))
          .toList(),
    );
  }

}
