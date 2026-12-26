import '../core/interfaces/account_service.dart';
import '../core/interfaces/chain_host_service.dart';
import '../core/interfaces/mnemonic_service.dart';
import '../core/interfaces/pin_auth_service.dart';
import '../core/interfaces/vault_repository.dart';
import '../core/models/vault.dart';
import '../core/models/wallet_accounts.dart';

/// Multi-vault wallet lifecycle business logic (ADR-010 / depth).
///
/// A *session* is opened by a PIN and bound to one **tier** (`depth`):
/// - the PIN that matches tier `d` loads **every** vault at `depth == d`
///   (decrypted and cached up front); tiers are invisible to one another
///   (ADR-009 I14);
/// - a session may itself configure a stand-in one level deeper
///   (`depth + 1`), so stand-ins nest: `0 ← 1 ← 2` (`maxDepth`).
///
/// UI-framework-agnostic: imports only `core/interfaces/` + `core/models/`.
class WalletBiz {
  final IPinAuthService _pinAuth;
  final IAccountService _accountService;
  final IMnemonicService _mnemonicService;
  final IVaultRepository _repo;
  final IChainHostService? _chainHost;

  /// Max allowed PIN attempts before lockout.
  static const int maxPinAttempts = 5;

  // ── Session state ───────────────────────────────────────────────────

  int? _depth;
  List<Vault> _vaults = const [];
  String? _activeVaultId;

  final Map<String, String> _mnemonics = {};
  final Map<String, String> _seeds = {};
  final Map<String, String> _passphrases = {};

  /// Set by [unlockWallet] when a `wipe` stand-in erased the tier it replaced.
  bool _lastUnlockWiped = false;

  /// Fired whenever the **active vault** changes inside a live session — a
  /// switch ([switchVault]), a removal that reassigns the active vault
  /// ([removeVault]), or the first vault added to an empty session
  /// ([addVault]).
  ///
  /// The app assembly wires this to the BLE layer so a connected host never
  /// keeps signing with the previous vault's seed (see
  /// `BleSession.onActiveVaultChanged`).
  void Function()? onActiveVaultChanged;

  /// Fired with the ids of vaults destroyed for good — a removal
  /// ([removeVault]) or a cleared tier ([_clearTier], which covers
  /// [clearWallet], [removeStandIn] and the `wipe` unlock path).
  ///
  /// The app assembly drops their persisted signing history: the ciphertext
  /// is unreadable once the seed is gone, but leaving it under
  /// `wallet.signHistory` still records how many wallets the device held.
  void Function(Set<String> vaultIds)? onVaultsDestroyed;

  WalletBiz({
    required this._pinAuth,
    required this._accountService,
    required this._mnemonicService,
    required this._repo,
    this._chainHost,
  });

  bool get _hasHost => _chainHost != null && _chainHost.isAvailable;

  // ── Session getters ─────────────────────────────────────────────────

  /// Whether a session is open (a vault is active).
  bool get isUnlocked => _activeVaultId != null;

  /// Tier that opened the current session, or `null` when locked.
  int? get sessionDepth => _depth;

  /// Whether the current session is a stand-in tier (`depth > 0`).
  bool get isStandInSession => _depth != null && _depth! > 0;

  /// Vaults visible to the current session.
  List<Vault> get vaults => List.unmodifiable(_vaults);

  /// Id of the active (currently shown) vault.
  String? get activeVaultId => _activeVaultId;

  /// The active vault, or `null` when locked.
  Vault? get activeVault {
    for (final v in _vaults) {
      if (v.id == _activeVaultId) return v;
    }
    return null;
  }

  /// Cached mnemonic for the active vault (available only when unlocked).
  String? get mnemonic =>
      _activeVaultId == null ? null : _mnemonics[_activeVaultId];

  /// Pre-computed seed hex for the active vault.
  String? get seedHex => _activeVaultId == null ? null : _seeds[_activeVaultId];

  /// Cached passphrase for the active vault (empty string if none; `null` when
  /// locked or when secrets are hosted in Rust `Zeroizing` memory).
  String? get passphrase {
    if (_activeVaultId == null) return null;
    if (_passphrases.containsKey(_activeVaultId)) {
      return _passphrases[_activeVaultId];
    }
    return _hasHost ? null : '';
  }

  /// Accounts of the active vault.
  WalletAccounts? get accounts => activeVault?.accounts;

  // ── Existence / stand-in queries ────────────────────────────────────

  Future<bool> hasWallet() => _repo.hasWallet();

  /// The tier a stand-in configured from the current session would occupy.
  int get _childDepth => (_depth ?? 0) + 1;

  /// Whether the current session has a stand-in configured one tier deeper.
  Future<bool> hasStandIn() async =>
      (await _repo.getCredential(_childDepth)) != null;

  /// Configured behaviour of the stand-in the current session set up for its
  /// child tier (`depth + 1`). Session-relative, like [hasStandIn].
  Future<StandInMode> standInMode() => _repo.getStandInMode(_childDepth);

  /// Whether the most recent [unlockWallet] ran the stand-in `wipe` mode and
  /// erased the tier it replaced. The caller clears the matching history.
  bool get lastUnlockWiped => _lastUnlockWiped;

  // ── Wallet lifecycle ───────────────────────────────────────────────

  /// Create the first wallet: the depth-0 credential + one depth-0 vault.
  Future<WalletAccounts> setupWallet(
    String mnemonic, {
    required String pin,
    String passphrase = '',
    bool storePassphrase = false,
    VaultSource source = VaultSource.imported,
    int enigmaLanguage = 0,
  }) async {
    await _pinAuth.ensureDeviceSalt();
    final vaultKey = await _pinAuth.deriveKey(pin);
    final encrypted = _pinAuth.encryptWithKey(mnemonic, vaultKey);
    final fingerprint = _mnemonicService.fingerprintMnemonic(mnemonic);
    final seed = await _mnemonicService.mnemonicToSeedHexAsync(mnemonic, passphrase);
    final derived = await _accountService.deriveDefaultAccounts(
      mnemonic,
      passphrase,
      seed,
    );

    final vault = Vault(
      id: _repo.newVaultId(),
      label: '',
      depth: 0,
      mnemonicEncrypted: encrypted,
      passphraseEncrypted: (storePassphrase && passphrase.isNotEmpty)
          ? _pinAuth.encryptWithKey(passphrase, vaultKey)
          : null,
      accounts: derived.copyWith(mnemonicFingerprint: fingerprint),
      createdAt: DateTime.now().millisecondsSinceEpoch,
      source: source,
      enigmaLanguage: enigmaLanguage,
    );

    await _repo.setCredential(
      WalletCredential(
        depth: 0,
        verifier: _pinAuth.sealVerifier(_pinAuth.verifyKey(vaultKey)),
      ),
    );
    await _repo.saveVault(vault);

    _beginSession(0, [vault], vault.id);
    _storeVaultSecrets(
      vaultId: vault.id,
      mnemonic: mnemonic,
      passphrase: passphrase,
      seed: seed,
    );
    await _pinAuth.resetPinAttempts();

    return vault.accounts;
  }

  /// Open a session: match [pin], then load the tier it unlocks.
  ///
  /// With `wipe` mode, matching a stand-in PIN (tier `d ≥ 1`) erases the tier
  /// it replaced (`d - 1`) before loading (ADR-009 §7) and resets the mode.
  Future<WalletAccounts> unlockWallet(String pin) async {
    if (await _pinAuth.isLocked()) {
      throw StateError(
        'Wallet is locked after $maxPinAttempts failed attempts. '
        'Reset the wallet and import your mnemonic to recover.',
      );
    }

    _lastUnlockWiped = false;
    final d = await _pinAuth.matchCredential(pin);
    if (d == null) {
      _pinAuth.clearMasterKey();
      if (await _pinAuth.isLocked()) {
        _lockOnLockout();
      }
      throw StateError('Incorrect PIN');
    }
    // Consume the key that [matchCredential] derived, so this unlock costs
    // exactly one PBKDF2 rather than re-deriving per vault.
    final vaultKey = _pinAuth.lastMasterKey;
    if (vaultKey == null) {
      throw StateError('Wallet data corrupted: no session key.');
    }

    try {
      final cred = await _repo.getCredential(d);
      if (cred == null) {
        throw StateError('Wallet data corrupted: missing credential.');
      }

      final vaults = await _repo.listVaults(depth: d);
      if (vaults.isEmpty) {
        throw StateError('Wallet data corrupted: no vaults found.');
      }

      // A stand-in may erase the tier it replaced before showing itself. The
      // mode is read from the tier being entered ([d]) — per-tier storage keeps
      // a nested `wipe` (configured at depth 2) from being applied when a
      // depth-1 PIN unlocks.
      final wiping =
          d >= 1 && await _repo.getStandInMode(d) == StandInMode.wipe;

      // A wipe is irreversible, so only then is the target tier validated up
      // front: every vault must decrypt with this tier's credential before a
      // single vault is destroyed, and a corrupt target must throw without
      // touching anything (see ADR-009 §7). The non-destructive path decrypts
      // exactly once, when the session loads below.
      if (wiping) {
        for (final v in vaults) {
          _assertVaultDecryptable(v, vaultKey);
        }
        await _clearTier(d - 1);
        _lastUnlockWiped = true;
        // Nothing left to erase on the next unlock.
        await _repo.setStandInMode(d, StandInMode.hide);
      }

      _beginSession(d, vaults, vaults.first.id);
      try {
        for (final v in vaults) {
          await _loadVaultIntoSession(v, vaultKey);
        }
        if (_hasHost) {
          _chainHost!.activateVault(vaults.first.id);
        }
      } catch (_) {
        _clearSession();
        rethrow;
      }
    } finally {
      _pinAuth.clearMasterKey();
    }
    await _pinAuth.resetPinAttempts();
    return accounts!;
  }

  /// Decrypt [vault]'s secrets with the tier key [vaultKey], discarding the
  /// result. Throws (via the crypto layer) when the ciphertext cannot be
  /// opened, flagging a corrupted tier.
  void _assertVaultDecryptable(Vault vault, String vaultKey) {
    _pinAuth.decryptWithKey(vault.mnemonicEncrypted, vaultKey);
    final encPass = vault.passphraseEncrypted;
    if (encPass != null && encPass.isNotEmpty) {
      _pinAuth.decryptWithKey(encPass, vaultKey);
    }
  }

  /// Decrypt [vault] into the session cache and refresh its derived accounts.
  Future<void> _loadVaultIntoSession(Vault vault, String vaultKey) async {
    final mnemonic = _pinAuth.decryptWithKey(vault.mnemonicEncrypted, vaultKey);
    String passphrase = '';
    final encPass = vault.passphraseEncrypted;
    if (encPass != null && encPass.isNotEmpty) {
      passphrase = _pinAuth.decryptWithKey(encPass, vaultKey);
    }
    final seed = await _mnemonicService.mnemonicToSeedHexAsync(mnemonic, passphrase);

    _storeVaultSecrets(
      vaultId: vault.id,
      mnemonic: mnemonic,
      passphrase: passphrase,
      seed: seed,
    );

    // Re-derive defaults and merge persisted extras (pre-vault behaviour).
    var refreshed = await _accountService.deriveDefaultAccounts(
      mnemonic,
      passphrase,
      seed,
    );
    if (vault.accounts.accounts.isNotEmpty) {
      final defaults = refreshed.accounts.map((a) => a.address).toSet();
      final extras = vault.accounts.accounts.where(
        (a) => !defaults.contains(a.address),
      );
      refreshed = refreshed.copyWith(
        accounts: [...refreshed.accounts, ...extras],
      );
    }

    final updated = vault.copyWith(accounts: refreshed);
    // Only write back when the re-derived accounts actually differ — an
    // unchanged unlock must not rewrite every vault of the tier.
    if (refreshed != vault.accounts) {
      _replaceVault(updated);
      await _repo.saveVault(updated);
    }
  }

  /// Add a vault to the **current session's** tier.
  ///
  /// Works in any session; every tier shares the same [maxNormalVaults] cap so
  /// stand-in sessions behave identically to the primary session (I14). A
  /// wallet already present in this tier (same mnemonic *and* same passphrase)
  /// is rejected — that would be the same wallet twice.
  Future<WalletAccounts> addVault(
    String mnemonic, {
    required String pin,
    String passphrase = '',
    bool storePassphrase = false,
    String label = '',
    VaultSource source = VaultSource.imported,
    int enigmaLanguage = 0,
  }) async {
    _assertUnlocked();
    try {
      await _requireSessionPin(pin, keepMasterKey: true);
      // [_requireSessionPin] just derived the session key — reuse it instead of
      // paying for a second PBKDF2.
      final vaultKey = _pinAuth.lastMasterKey;
      if (vaultKey == null) throw StateError('Missing session key.');

      final d = _depth!;
      _assertWalletNotInTier(mnemonic, passphrase, vaultKey: vaultKey);
      if ((await _repo.listVaults(depth: d)).length >= maxNormalVaults) {
        throw StateError('Vault limit reached ($maxNormalVaults).');
      }

      final encrypted = _pinAuth.encryptWithKey(mnemonic, vaultKey);
      final fingerprint = _mnemonicService.fingerprintMnemonic(mnemonic);
      final seed =
          await _mnemonicService.mnemonicToSeedHexAsync(mnemonic, passphrase);
      final derived = await _accountService.deriveDefaultAccounts(
        mnemonic,
        passphrase,
        seed,
      );

      final vault = Vault(
        id: _repo.newVaultId(),
        label: label,
        depth: d,
        mnemonicEncrypted: encrypted,
        passphraseEncrypted: (storePassphrase && passphrase.isNotEmpty)
            ? _pinAuth.encryptWithKey(passphrase, vaultKey)
            : null,
        accounts: derived.copyWith(mnemonicFingerprint: fingerprint),
        createdAt: DateTime.now().millisecondsSinceEpoch,
        source: source,
        enigmaLanguage: enigmaLanguage,
      );

      await _repo.saveVault(vault);
      _vaults = [..._vaults, vault];
      _storeVaultSecrets(
        vaultId: vault.id,
        mnemonic: mnemonic,
        passphrase: passphrase,
        seed: seed,
      );
      _setActiveVault(_activeVaultId ?? vault.id);
      return vault.accounts;
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Remove a vault from the current session (re-auth gate).
  Future<void> removeVault(String id, {required String pin}) async {
    _assertUnlocked();
    try {
      await _requireSessionPin(pin);
      if (_vaults.length <= 1) {
        throw StateError('Cannot remove the last vault of this session.');
      }
      if (!_vaults.any((v) => v.id == id)) {
        throw StateError('Unknown vault: $id');
      }

      await _repo.deleteVault(id);
      _vaults = _vaults.where((v) => v.id != id).toList();
      _mnemonics.remove(id);
      _seeds.remove(id);
      _passphrases.remove(id);
      _chainHost?.removeVaultSession(id);
      if (_activeVaultId == id) _setActiveVault(_vaults.first.id);
      onVaultsDestroyed?.call({id});
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Switch the active vault within the current session (no re-auth needed:
  /// every vault of the session is already decrypted).
  Future<void> switchVault(String id) async {
    _assertUnlocked();
    if (!_vaults.any((v) => v.id == id)) {
      throw StateError('Unknown vault: $id');
    }
    _setActiveVault(id);
  }

  /// Reveal the active vault's mnemonic.
  ///
  /// Requires [pin] to match the **session** tier (I6 re-verification).
  /// Decrypts on demand using the session key derived by [matchCredential] and
  /// immediately clears the master key so plaintext mnemonics do not need to
  /// remain resident in the Dart heap (I5 / T-034).
  Future<String?> revealMnemonic(String pin) async {
    final d = _depth;
    if (d == null) return null;
    try {
      final ok = await _verifyTierPin(pin, d, keepMasterKey: true);
      if (!ok) return null;
      final cached = mnemonic;
      if (cached != null) return cached;
      final vault = activeVault;
      final vaultKey = _pinAuth.lastMasterKey;
      if (vault == null || vaultKey == null) return null;
      return _pinAuth.decryptWithKey(vault.mnemonicEncrypted, vaultKey);
    } on StateError {
      return null;
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Whether [pin] matches the **current session's** tier credential.
  ///
  /// Session-scoped, unlike `IPinAuthService.verifyPin` (which accepts a PIN
  /// from *any* tier). Gates actions bound to the active session — changing
  /// the PIN, revealing the seed — so entering another tier's valid PIN is
  /// rejected up front instead of failing later with a misleading error.
  /// Returns `false` while locked or locked out (triggering full session lock).
  Future<bool> verifySessionPin(String pin) async {
    final d = _depth;
    if (d == null) return false;
    try {
      return await _verifyTierPin(pin, d);
    } on StateError {
      return false;
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Change the PIN of the current session's tier, re-encrypting every vault
  /// it protects.
  ///
  /// The new PIN must be globally unique. `matchCredential` resolves ties to
  /// the **lowest** depth, so reusing another tier's PIN would make that tier
  /// permanently unreachable — and would silently disable a `wipe` stand-in,
  /// whose whole purpose is to fire on its own PIN.
  ///
  /// In a stand-in session (`depth > 0`), a collision with another tier must
  /// never reveal that another wallet exists (I14) and consumes a failure
  /// attempt so it cannot act as a zero-cost PIN oracle (I7).
  Future<bool> updatePin(String oldPin, String newPin) async {
    if (!isUnlocked) return false;
    final d = _depth!;
    try {
      final bool ok;
      try {
        ok = await _verifyTierPin(oldPin, d, keepMasterKey: true);
      } on StateError {
        return false;
      }
      if (!ok) return false;

      final oldKey = _pinAuth.lastMasterKey;
      if (newPin == oldPin || await _pinAuth.matchesAnyCredential(newPin)) {
        if (d > 0 && newPin != oldPin) {
          await _pinAuth.incrementPinAttempts();
          if (await _pinAuth.isLocked()) {
            _lockOnLockout();
          }
          throw StateError(
            'Unable to update PIN. Please choose a different PIN.',
          );
        }
        throw StateError('The new PIN is already in use by another wallet.');
      }

      final newKey = await _pinAuth.deriveKey(newPin);

      final originals = <String, Vault>{};
      final rewritten = <Vault>[];
      for (final v in List<Vault>.of(_vaults)) {
        final String? m;
        if (_mnemonics.containsKey(v.id)) {
          m = _mnemonics[v.id];
        } else if (oldKey != null) {
          m = _pinAuth.decryptWithKey(v.mnemonicEncrypted, oldKey);
        } else {
          m = null;
        }
        if (m == null) continue; // not loaded → nothing to re-encrypt
        final encPass = v.passphraseEncrypted;
        final String? reencryptedPass;
        if (encPass != null && encPass.isNotEmpty) {
          final plainPass = _passphrases.containsKey(v.id)
              ? (_passphrases[v.id] ?? '')
              : (oldKey != null ? _pinAuth.decryptWithKey(encPass, oldKey) : '');
          reencryptedPass = _pinAuth.encryptWithKey(plainPass, newKey);
        } else {
          reencryptedPass = null;
        }
        originals[v.id] = v;
        rewritten.add(v.copyWith(
          mnemonicEncrypted: _pinAuth.encryptWithKey(m, newKey),
          passphraseEncrypted: reencryptedPass,
        ));
      }

      await _rekeyTier(rewritten, originals, () async {
        // The device salt never changes, so only the verifier is rewritten here.
        await _repo.setCredential(
          WalletCredential(
            depth: d,
            verifier: _pinAuth.sealVerifier(_pinAuth.verifyKey(newKey)),
          ),
        );
      });

      // Storage is consistent — mirror it in the live session.
      for (final v in rewritten) {
        _replaceVault(v);
      }
      return true;
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  // ── Stand-in management (ADR-009) ──────────────────────────────────

  /// Create (or re-create) the stand-in for the **current session** — one
  /// tier deeper (`depth + 1`).
  ///
  /// [mainPin] re-authenticates the current session's PIN **first** (I7) so
  /// candidate stand-in PINs cannot be probed without authentication; [pin] is
  /// the new stand-in PIN, which must be globally unique. Creates the child
  /// credential plus one child vault and stores [mode]. Reachable from any
  /// session, so stand-ins nest.
  Future<void> configureStandIn(
    String mnemonic, {
    required String pin,
    required String mainPin,
    StandInMode mode = StandInMode.hide,
    VaultSource source = VaultSource.imported,
    int enigmaLanguage = 0,
  }) async {
    _assertUnlocked();
    final currentDepth = _depth!;
    final child = _childDepth;
    try {
      // Authenticate the current session PIN before checking PIN collisions or
      // tier depth, preventing zero-cost PIN oracles and depth tells (I7/I14).
      final ok = await _verifyTierPin(mainPin, currentDepth);
      if (!ok) throw StateError('Incorrect PIN');

      if (pin == mainPin) {
        throw StateError('The stand-in PIN must differ from your main PIN.');
      }
      if (await _pinAuth.matchesAnyCredential(pin)) {
        if (currentDepth > 0) {
          await _pinAuth.incrementPinAttempts();
          if (await _pinAuth.isLocked()) {
            _lockOnLockout();
          }
          throw StateError('Unable to configure stand-in wallet.');
        }
        throw StateError('The stand-in PIN must differ from your main PIN.');
      }
      if (child > maxDepth) {
        // Anti-coercion (I14): never expose nesting depth or max-depth limits.
        throw StateError('Unable to configure stand-in wallet.');
      }
      if (await _repo.getCredential(child) != null) {
        throw StateError('Stand-in wallet already configured.');
      }

      final childKey = await _pinAuth.deriveKey(pin);
      final fingerprint = _mnemonicService.fingerprintMnemonic(mnemonic);
      final derived = await _accountService.deriveDefaultAccounts(
        mnemonic,
        '',
        _mnemonicService.mnemonicToSeedHex(mnemonic, ''),
      );
      final vault = Vault(
        id: _repo.newVaultId(),
        label: '',
        depth: child,
        mnemonicEncrypted: _pinAuth.encryptWithKey(mnemonic, childKey),
        accounts: derived.copyWith(mnemonicFingerprint: fingerprint),
        createdAt: DateTime.now().millisecondsSinceEpoch,
        source: source,
        enigmaLanguage: enigmaLanguage,
      );

      // Write the vault first, then its credential, then the mode. A crash
      // between the first two writes would otherwise leave an *orphan
      // credential* (a PIN with no wallet → "data corrupted" on unlock), so on
      // a credential-write failure we roll the freshly written vault back.
      await _repo.saveVault(vault);
      try {
        await _repo.setCredential(
          WalletCredential(
            depth: child,
            verifier: _pinAuth.sealVerifier(_pinAuth.verifyKey(childKey)),
          ),
        );
      } catch (_) {
        // Best effort — never leave a vault whose tier credential is missing.
        try {
          await _repo.deleteVault(vault.id);
        } catch (_) {}
        rethrow;
      }
      // The mode belongs to the *child* tier's slot (this session's stand-in).
      await _repo.setStandInMode(child, mode);
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Change the stand-in PIN of the current session's child tier (`depth+1`).
  ///
  /// Requires the **current stand-in PIN** first (I7): it both authorises the
  /// change and decrypts the child vaults for re-encryption. The new PIN must
  /// be globally unique.
  Future<void> updateStandInPin({
    required String oldPin,
    required String newPin,
  }) async {
    _assertUnlocked();
    final currentDepth = _depth!;
    final child = _childDepth;
    final cred = await _repo.getCredential(child);
    if (cred == null) throw StateError('No stand-in wallet configured.');
    try {
      final ok = await _verifyTierPin(oldPin, child, keepMasterKey: true);
      if (!ok) throw StateError('Incorrect PIN');
      final oldChildKey = _pinAuth.lastMasterKey;
      if (oldChildKey == null) throw StateError('Incorrect PIN');

      if (newPin == oldPin || await _pinAuth.matchesAnyCredential(newPin)) {
        if (currentDepth > 0 && newPin != oldPin) {
          await _pinAuth.incrementPinAttempts();
          if (await _pinAuth.isLocked()) {
            _lockOnLockout();
          }
          throw StateError(
            'Unable to update stand-in PIN. Please choose a different PIN.',
          );
        }
        throw StateError('The stand-in PIN must differ from your main PIN.');
      }

      final newChildKey = await _pinAuth.deriveKey(newPin);

      final hidden = await _repo.listVaults(depth: child);
      final originals = <String, Vault>{};
      final rewritten = <Vault>[];
      for (final v in hidden) {
        final mnemonic =
            _pinAuth.decryptWithKey(v.mnemonicEncrypted, oldChildKey);
        final encPass = v.passphraseEncrypted;
        originals[v.id] = v;
        rewritten.add(v.copyWith(
          mnemonicEncrypted: _pinAuth.encryptWithKey(mnemonic, newChildKey),
          // The passphrase ciphertext is bound to the same tier key, so it has
          // to be re-encrypted too — otherwise the tier becomes undecryptable.
          passphraseEncrypted: (encPass != null && encPass.isNotEmpty)
              ? _pinAuth.encryptWithKey(
                  _pinAuth.decryptWithKey(encPass, oldChildKey),
                  newChildKey,
                )
              : null,
        ));
      }

      await _rekeyTier(rewritten, originals, () async {
        await _repo.setCredential(
          WalletCredential(
            depth: child,
            verifier: _pinAuth.sealVerifier(_pinAuth.verifyKey(newChildKey)),
          ),
        );
      });
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Change the stand-in behaviour mode (hide / wipe). No crypto involved —
  /// authorised by the **current session's** PIN.
  Future<void> updateStandInMode({
    required String pin,
    required StandInMode mode,
  }) async {
    _assertUnlocked();
    try {
      final ok = await _verifyTierPin(pin, _depth!);
      if (!ok) throw StateError('Incorrect PIN');
      if (await _repo.getCredential(_childDepth) == null) {
        throw StateError('No stand-in wallet configured.');
      }
      await _repo.setStandInMode(_childDepth, mode);
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  /// Remove the current session's stand-in (child vaults + child credential,
  /// cascading any deeper tiers). Authorised by the current session's PIN;
  /// never touches shallower tiers.
  Future<void> removeStandIn({required String pin}) async {
    _assertUnlocked();
    try {
      final ok = await _verifyTierPin(pin, _depth!);
      if (!ok) throw StateError('Incorrect PIN');

      await _clearDepthsFrom(_childDepth);
      // Reset the child tier's own mode slot (its stand-in is gone).
      await _repo.setStandInMode(_childDepth, StandInMode.hide);
    } finally {
      _pinAuth.clearMasterKey();
    }
  }

  // ── Account management (active vault) ──────────────────────────────

  Future<WalletAccounts> addAccount(String chain, String path) async {
    final vault = activeVault;
    final seed = seedHex;
    if (vault == null || (!_hasHost && seed == null)) {
      throw StateError('Wallet is locked. Call unlockWallet() first.');
    }

    final account = await _accountService.deriveSingleAccount(
      chain,
      path,
      seed ?? '',
    );
    if (account == null) {
      throw StateError('Failed to derive account for $chain at $path');
    }

    final existing = vault.accounts.accounts.where(
      (a) => a.address == account.address && a.chain == account.chain,
    );
    if (existing.isNotEmpty) return vault.accounts;

    final updated = _accountService.addAccountToList(vault.accounts, account);
    await _saveActiveAccounts(updated);
    return updated;
  }

  Future<WalletAccounts> removeAccount(String chain, String address) async {
    final vault = activeVault;
    if (vault == null) {
      throw StateError('Wallet is locked. Call unlockWallet() first.');
    }
    final updated = _accountService.removeAccountFromList(
      vault.accounts,
      chain,
      address,
    );
    await _saveActiveAccounts(updated);
    return updated;
  }

  Set<String> get hiddenChains => activeVault?.hiddenChains ?? const {};

  Future<void> setChainHidden(String chain, {required bool hidden}) async {
    final vault = activeVault;
    if (vault == null) {
      throw StateError('Wallet is locked. Call unlockWallet() first.');
    }
    if (vault.hiddenChains.contains(chain) == hidden) return;
    final next = {...vault.hiddenChains};
    hidden ? next.add(chain) : next.remove(chain);
    final updated = vault.copyWith(hiddenChains: next);
    _replaceVault(updated);
    await _repo.saveVault(updated);
  }

  /// Rename a vault in the current session.
  Future<void> renameVault(String id, String label) async {
    _assertUnlocked();
    final vault = _vaults.where((v) => v.id == id).firstOrNull;
    if (vault == null) throw StateError('Unknown vault: $id');
    final updated = vault.copyWith(label: label);
    _replaceVault(updated);
    await _repo.saveVault(updated);
  }

  // ── Lock / clear ───────────────────────────────────────────────────

  /// Lock the wallet: drop every decrypted secret and the session.
  void lock() => _clearSession();

  /// Reset the current session's tier back to "no wallet".
  ///
  /// Session-scoped (ADR-009 I14): clears the current tier **and every deeper
  /// tier** (which would otherwise be orphaned), never a shallower one. When
  /// locked, the scope falls back to the primary tier (depth 0).
  Future<void> clearWallet() async {
    final d = _depth ?? 0;
    await _clearDepthsFrom(d);
    // The child tier of the primary session (depth 1) is cascade-cleared
    // above, so its own stand-in mode slot must be reset too.
    if (d == 0) await _repo.setStandInMode(1, StandInMode.hide);
    _clearSession();
  }

  /// Wipe **every** tier and credential (unlock screen's "forgot PIN → reset").
  Future<void> resetAll() async {
    await _repo.clearAll();
    // The attempt counter is cached in memory, so clearing only the storage
    // keys would leave the lockout state behind.
    await _pinAuth.resetPinAttempts();
    _clearSession();
  }

  // ── Private helpers ────────────────────────────────────────────────

  /// Point the session at [id] and fire [onActiveVaultChanged] when the
  /// active vault genuinely changed.
  ///
  /// Only in-session switches go through here (the new vault's seed is already
  /// cached); session open/close set [_activeVaultId] directly because the BLE
  /// layer refreshes its context on those transitions via its own hooks.
  void _setActiveVault(String id) {
    if (_activeVaultId == id) return;
    _activeVaultId = id;
    if (_hasHost) {
      _chainHost!.activateVault(id);
    }
    onActiveVaultChanged?.call();
  }

  /// Stores a vault's unlocked secrets in Rust `Zeroizing` memory when
  /// [IChainHostService] is available (so Dart retains no plaintext mnemonic,
  /// passphrase, or seed in the GC heap, I5 / T-034). Falls back to Dart maps
  /// only when running without a native host (unit tests / older native lib).
  void _storeVaultSecrets({
    required String vaultId,
    required String mnemonic,
    required String passphrase,
    required String seed,
  }) {
    if (_hasHost &&
        _chainHost!.storeVaultSession(
          vaultId: vaultId,
          seedHex: seed,
          mnemonic: mnemonic,
          passphrase: passphrase,
        )) {
      return;
    }
    _mnemonics[vaultId] = mnemonic;
    _passphrases[vaultId] = passphrase;
    _seeds[vaultId] = seed;
  }

  void _beginSession(int depth, List<Vault> vaults, String activeId) {
    _clearSession();
    _depth = depth;
    _vaults = List<Vault>.of(vaults);
    _activeVaultId = activeId;
  }

  void _clearSession() {
    _depth = null;
    _vaults = const [];
    _activeVaultId = null;
    _mnemonics.clear();
    _seeds.clear();
    _passphrases.clear();
    _pinAuth.clearMasterKey();
    _chainHost?.lock();
  }

  void _replaceVault(Vault updated) {
    _vaults = [for (final v in _vaults) v.id == updated.id ? updated : v];
  }

  /// Persist a tier's re-encrypted vaults, then hand the tier over to its new
  /// credential via [switchCredential].
  ///
  /// The two steps cannot be interleaved: a vault sealed under the new key
  /// while storage still holds the old verifier is permanently undecryptable
  /// (nothing can open it, and the PIN that could is no longer accepted), so
  /// every ciphertext is written **first** and any failure — including one in
  /// [switchCredential] — rolls the already-written vaults back to
  /// [originals].
  Future<void> _rekeyTier(
    List<Vault> rewritten,
    Map<String, Vault> originals,
    Future<void> Function() switchCredential,
  ) async {
    final written = <Vault>[];
    try {
      for (final v in rewritten) {
        await _repo.saveVault(v);
        written.add(v);
      }
      await switchCredential();
    } catch (_) {
      for (final v in written) {
        final original = originals[v.id];
        if (original == null) continue;
        try {
          await _repo.saveVault(original);
        } catch (_) {
          // Storage is failing; there is nothing better we can do.
        }
      }
      rethrow;
    }
  }

  /// Delete the vaults and credential of exactly tier [depth] (no cascade).
  Future<void> _clearTier(int depth) async {
    // Read the ids first — once the vaults are gone nothing is left to tell
    // the app assembly which signing history to drop.
    final doomed = await _repo.listVaults(depth: depth);
    await _repo.deleteVaultsAtDepth(depth);
    await _repo.deleteCredential(depth);
    if (doomed.isNotEmpty) {
      onVaultsDestroyed?.call(doomed.map((v) => v.id).toSet());
    }
  }

  /// Delete tier [from] and every deeper tier (vaults + credentials), leaving
  /// shallower tiers intact.
  Future<void> _clearDepthsFrom(int from) async {
    for (var d = from; d <= maxDepth; d++) {
      await _clearTier(d);
    }
  }

  Future<void> _saveActiveAccounts(WalletAccounts accounts) async {
    final vault = activeVault;
    if (vault == null) {
      throw StateError('Wallet is locked. Call unlockWallet() first.');
    }
    final updated = vault.copyWith(accounts: accounts);
    _replaceVault(updated);
    await _repo.saveVault(updated);
  }

  /// Reject a wallet already present in the current tier.
  ///
  /// Compares the **decrypted plaintext** — the session holds every vault of
  /// its tier — rather than `mnemonicFingerprint`, which is a 32-bit
  /// non-cryptographic hash of the mnemonic *alone* and would therefore also
  /// flag "same mnemonic, different passphrase": two genuinely different
  /// wallets that may legitimately coexist.
  ///
  /// Assumes the caller passes the mnemonic in canonical form; a differently
  /// formatted spelling of the same phrase would slip through.
  void _assertWalletNotInTier(
    String mnemonic,
    String passphrase, {
    required String vaultKey,
  }) {
    for (final v in _vaults) {
      final existingMnemonic = _mnemonics.containsKey(v.id)
          ? _mnemonics[v.id]
          : _pinAuth.decryptWithKey(v.mnemonicEncrypted, vaultKey);
      final String existingPassphrase;
      if (_passphrases.containsKey(v.id)) {
        existingPassphrase = _passphrases[v.id] ?? '';
      } else {
        final encPass = v.passphraseEncrypted;
        existingPassphrase = (encPass != null && encPass.isNotEmpty)
            ? _pinAuth.decryptWithKey(encPass, vaultKey)
            : '';
      }
      if (existingMnemonic == mnemonic && existingPassphrase == passphrase) {
        throw StateError('This wallet is already in this tier.');
      }
    }
  }

  /// Lock the active session immediately when PIN lockout is reached, clearing
  /// Dart secrets, Rust `ChainHost` session/reviews, and notifying the app
  /// assembly (`onActiveVaultChanged`) so BLE / SignConfirmation state clears
  /// too (I3 / I5 / I7).
  void _lockOnLockout() {
    if (!isUnlocked) {
      _pinAuth.clearMasterKey();
      _chainHost?.lock();
      return;
    }
    _clearSession();
    onActiveVaultChanged?.call();
  }

  /// Verify [pin] against [expectedDepth] while enforcing the global lockout
  /// budget (I7) and preventing another tier's PIN from resetting attempts or
  /// leaking its master key into Dart heap (I5).
  Future<bool> _verifyTierPin(
    String pin,
    int expectedDepth, {
    bool keepMasterKey = false,
  }) async {
    if (await _pinAuth.isLocked()) {
      _lockOnLockout();
      throw StateError(
        'Wallet is locked after $maxPinAttempts failed attempts. '
        'Reset the wallet and import your mnemonic to recover.',
      );
    }

    final prevAttempts = _pinAuth.pinAttempts;
    final matched = await _pinAuth.matchCredential(pin);
    if (matched != expectedDepth) {
      _pinAuth.clearMasterKey();
      // If another tier matched, matchCredential reset the attempt counter;
      // restore and charge this mismatch against the shared failure budget.
      if (matched != null) {
        final needed = (prevAttempts + 1) - _pinAuth.pinAttempts;
        for (var i = 0; i < needed; i++) {
          await _pinAuth.incrementPinAttempts();
        }
      }
      if (await _pinAuth.isLocked()) {
        _lockOnLockout();
      }
      return false;
    }
    if (!keepMasterKey) {
      _pinAuth.clearMasterKey();
    }
    return true;
  }

  Future<void> _requireSessionPin(
    String pin, {
    bool keepMasterKey = false,
  }) async {
    final d = _depth;
    if (d == null) throw StateError('Incorrect PIN');
    if (await _pinAuth.isLocked()) {
      _lockOnLockout();
      throw StateError(
        'Wallet is locked after $maxPinAttempts failed attempts. '
        'Reset the wallet and import your mnemonic to recover.',
      );
    }
    final prevAttempts = _pinAuth.pinAttempts;
    final matched = await _pinAuth.matchCredential(pin);
    if (matched == null) {
      _pinAuth.clearMasterKey();
      if (await _pinAuth.isLocked()) {
        _lockOnLockout();
      }
      throw StateError('Incorrect PIN');
    }
    if (matched != d) {
      _pinAuth.clearMasterKey();
      final needed = (prevAttempts + 1) - _pinAuth.pinAttempts;
      for (var i = 0; i < needed; i++) {
        await _pinAuth.incrementPinAttempts();
      }
      if (await _pinAuth.isLocked()) {
        _lockOnLockout();
      }
      throw StateError('PIN does not match the current wallet.');
    }
    if (!keepMasterKey) {
      _pinAuth.clearMasterKey();
    }
  }

  void _assertUnlocked() {
    if (_activeVaultId == null) {
      throw StateError('Wallet is locked. Call unlockWallet() first.');
    }
  }
}
