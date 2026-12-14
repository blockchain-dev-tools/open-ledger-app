import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart' show AssetBundle, rootBundle;

import '../../core/interfaces/chain_host_service.dart';
import '../../core/models/chain_host_reply.dart';
import '../../core/models/ur_qr.dart';
import 'crypto_bridge.dart';

// ── C signatures (see crates/open-ledger-ffi/src/chain_host.rs) ───────────

typedef _NewHostC = Pointer<Void> Function();
typedef _NewHostDart = Pointer<Void> Function();

/// Mode L2: empty host plus one call per packaged `.wasm` chain module.
typedef _NewHostEmptyC = Pointer<Void> Function();
typedef _NewHostEmptyDart = Pointer<Void> Function();

typedef _LoadWasmC = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Uint8>, UintPtr);
typedef _LoadWasmDart = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Uint8>, int);

typedef _FreeHostC = Void Function(Pointer<Void>);
typedef _FreeHostDart = void Function(Pointer<Void>);

typedef _HostStringC = Pointer<FfiResult> Function(Pointer<Void>, Pointer<Utf8>);
typedef _HostStringDart = Pointer<FfiResult> Function(Pointer<Void>, Pointer<Utf8>);

typedef _HostString2C = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, Pointer<Utf8>);
typedef _HostString2Dart = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, Pointer<Utf8>);

typedef _HostString4C = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>);
typedef _HostString4Dart = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>);

typedef _HostEncodeAccountC = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, Uint32, Uint32, Uint32);
typedef _HostEncodeAccountDart = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, int, int, int);

typedef _HostResolveC = Pointer<FfiResult> Function(Pointer<Void>, Uint64, Uint8);
typedef _HostResolveDart = Pointer<FfiResult> Function(Pointer<Void>, int, int);

typedef _HostVoidC = Pointer<FfiResult> Function(Pointer<Void>);
typedef _HostVoidDart = Pointer<FfiResult> Function(Pointer<Void>);

/// `chain_host_list_apps` ignores its handle; the pointer is kept for symmetry.
typedef _ListAppsC = Pointer<FfiResult> Function(Pointer<Void>);
typedef _ListAppsDart = Pointer<FfiResult> Function(Pointer<Void>);

typedef _DeriveAccountC = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, Uint32, Uint32);
typedef _DeriveAccountDart = Pointer<FfiResult> Function(
    Pointer<Void>, Pointer<Utf8>, int, int);

typedef _FreeResultC = Void Function(Pointer<FfiResult>);
typedef _FreeResultDart = void Function(Pointer<FfiResult>);

/// FFI implementation of [IChainHostService] over the Rust chain-app runtime.
///
/// Every method degrades to `null`/no-op instead of throwing: a missing symbol
/// or a module error must leave the caller free to use the legacy Dart path.
class ChainHostBridge implements IChainHostService {
  ChainHostBridge() {
    try {
      final lib = CryptoBridge.nativeLibrary;
      _newHost = lib.lookupFunction<_NewHostC, _NewHostDart>('chain_host_new');
      _freeHost = lib.lookupFunction<_FreeHostC, _FreeHostDart>('chain_host_free');
      _setSeed = lib.lookupFunction<_HostStringC, _HostStringDart>('chain_host_set_seed');
      _submit = lib.lookupFunction<_HostStringC, _HostStringDart>('chain_host_submit');
      _resolve = lib.lookupFunction<_HostResolveC, _HostResolveDart>('chain_host_resolve');
      _lock = lib.lookupFunction<_HostVoidC, _HostVoidDart>('chain_host_lock');
      _openAppBridge =
          lib.lookupFunction<_HostStringC, _HostStringDart>('chain_host_open_app');
      _deriveAccountBridge = lib.lookupFunction<_DeriveAccountC, _DeriveAccountDart>(
          'chain_host_derive_account');
      _freeResult = lib.lookupFunction<_FreeResultC, _FreeResultDart>('free_ffi_result');
      _available = true;
    } catch (_) {
      // Older native builds do not export the chain-host symbols; the app then
      // behaves exactly as before the migration.
      _available = false;
    }
    // `chain_host_list_apps` and the L2 pair (`chain_host_new_empty` /
    // `chain_host_load_wasm`) are newer than the rest of the host: look them up
    // only after the required host symbols (including `_freeResult`) succeeded,
    // each in its own try/catch so a missing symbol cannot disable the bridge.
    if (_available) {
      final lib = CryptoBridge.nativeLibrary;
      try {
        _listApps = lib.lookupFunction<_ListAppsC, _ListAppsDart>(
            'chain_host_list_apps');
      } catch (_) {
        _listApps = null;
      }
      try {
        _newHostEmpty = lib.lookupFunction<_NewHostEmptyC, _NewHostEmptyDart>(
            'chain_host_new_empty');
        _loadWasm = lib.lookupFunction<_LoadWasmC, _LoadWasmDart>(
            'chain_host_load_wasm');
      } catch (_) {
        // Both L2 symbols ship together; a native build that predates the
        // sandbox has neither and must keep working in L1 mode.
        _newHostEmpty = null;
        _loadWasm = null;
      }
      try {
        _switchVault = lib.lookupFunction<_HostStringC, _HostStringDart>(
            'chain_host_switch_vault');
      } catch (_) {
        // Older native builds lack `chain_host_switch_vault`; degrade to no-op
        // so the rest of the bridge stays usable.
        _switchVault = null;
      }
      try {
        _submitUr = lib.lookupFunction<_HostStringC, _HostStringDart>(
            'chain_host_submit_ur');
      } catch (_) {
        _submitUr = null;
      }
      try {
        _clearUrDedup = lib.lookupFunction<_HostVoidC, _HostVoidDart>(
            'chain_host_clear_ur_dedup');
      } catch (_) {
        _clearUrDedup = null;
      }
      try {
        _deriveAccountByPath = lib.lookupFunction<_HostString2C, _HostString2Dart>(
            'chain_host_derive_account_by_path');
      } catch (_) {
        _deriveAccountByPath = null;
      }
      try {
        _exportPrivateKey = lib.lookupFunction<_HostString2C, _HostString2Dart>(
            'chain_host_export_private_key');
      } catch (_) {
        _exportPrivateKey = null;
      }
      try {
        _historyEncrypt = lib.lookupFunction<_HostStringC, _HostStringDart>(
            'chain_host_history_encrypt');
      } catch (_) {
        _historyEncrypt = null;
      }
      try {
        _historyDecrypt = lib.lookupFunction<_HostStringC, _HostStringDart>(
            'chain_host_history_decrypt');
      } catch (_) {
        _historyDecrypt = null;
      }
      try {
        _storeVaultSession = lib.lookupFunction<_HostString4C, _HostString4Dart>(
            'chain_host_store_vault_session');
      } catch (_) {
        _storeVaultSession = null;
      }
      try {
        _activateVault = lib.lookupFunction<_HostStringC, _HostStringDart>(
            'chain_host_activate_vault');
      } catch (_) {
        _activateVault = null;
      }
      try {
        _removeVaultSession = lib.lookupFunction<_HostStringC, _HostStringDart>(
            'chain_host_remove_vault_session');
      } catch (_) {
        _removeVaultSession = null;
      }
      try {
        _verifyBackup = lib.lookupFunction<_HostString4C, _HostString4Dart>(
            'chain_host_verify_backup');
      } catch (_) {
        _verifyBackup = null;
      }
      try {
        _encodeCryptoAccount =
            lib.lookupFunction<_HostEncodeAccountC, _HostEncodeAccountDart>(
                'chain_host_encode_crypto_account');
      } catch (_) {
        _encodeCryptoAccount = null;
      }
    }
  }

  late final _NewHostDart _newHost;
  late final _FreeHostDart _freeHost;
  late final _HostStringDart _setSeed;
  late final _HostStringDart _submit;
  late final _HostResolveDart _resolve;
  late final _HostVoidDart _lock;
  late final _HostStringDart _openAppBridge;
  late final _DeriveAccountDart _deriveAccountBridge;
  late final _FreeResultDart _freeResult;
  _ListAppsDart? _listApps;
  _NewHostEmptyDart? _newHostEmpty;
  _LoadWasmDart? _loadWasm;
  _HostStringDart? _switchVault;
  _HostStringDart? _submitUr;
  _HostVoidDart? _clearUrDedup;
  _HostString2Dart? _deriveAccountByPath;
  _HostString2Dart? _exportPrivateKey;
  _HostStringDart? _historyEncrypt;
  _HostStringDart? _historyDecrypt;
  _HostString4Dart? _storeVaultSession;
  _HostStringDart? _activateVault;
  _HostStringDart? _removeVaultSession;
  _HostString4Dart? _verifyBackup;
  _HostEncodeAccountDart? _encodeCryptoAccount;

  bool _available = false;
  bool _wasmMode = false;
  Pointer<Void>? _host;
  String? _installedSeed;
  String? _installedModule;
  String? _installedVaultId;

  /// Module the Rust host opens on creation.
  static const defaultModule = 'openledger.ethereum';

  /// Build-time backend switch for mode L2:
  ///
  ///     flutter build apk --dart-define=CHAIN_HOST_MODE=wasm
  ///
  /// Anything other than `wasm` (including the default) keeps the statically
  /// compiled chain modules.
  static const chainHostMode =
      String.fromEnvironment('CHAIN_HOST_MODE', defaultValue: 'native');

  /// Chains packaged under `assets/wasm/`, in load order.
  ///
  /// The Rust host opens the first registered module, so the first entry must
  /// stay `ethereum` to match [defaultModule].
  static const wasmChains = <String>[
    'ethereum',
    'bitcoin',
    'solana',
    'tron',
    'sui',
    'near',
    'ton',
  ];

  /// Asset path of one packaged chain module.
  static String wasmAssetFor(String chain) =>
      'assets/wasm/chain_wasm_$chain.wasm';

  /// Whether the host is running the packaged `.wasm` modules instead of the
  /// modules statically linked into the native library.
  bool get isWasmMode => _wasmMode;

  @override
  bool get isAvailable => _available;

  /// Boots mode L2 from the packaged `.wasm` assets.
  ///
  /// Only does work when the build set `CHAIN_HOST_MODE=wasm`; every failure
  /// path (missing symbol, missing asset, rejected module) logs and leaves the
  /// native host untouched, so the device keeps working instead of throwing.
  /// Call before any seed or APDU reaches the host.
  Future<bool> loadWasmModules({AssetBundle? bundle}) async {
    if (_wasmMode) return true;
    if (chainHostMode != 'wasm') return false;
    final create = _newHostEmpty;
    final load = _loadWasm;
    if (!_available || create == null || load == null) {
      debugPrint('[CHAIN HOST] wasm requested but the native build lacks L2 '
          'symbols; keeping native modules');
      return false;
    }
    // Never replace a host that may already hold a seed (e.g. hot restart).
    if (_host != null) return false;
    final stopwatch = Stopwatch()..start();
    final host = create();
    if (host == nullptr) return false;

    final sources = bundle ?? rootBundle;
    for (final chain in wasmChains) {
      final asset = wasmAssetFor(chain);
      final ByteData data;
      try {
        data = await sources.load(asset);
      } catch (error) {
        debugPrint('[CHAIN HOST] cannot read $asset: $error');
        _freeHost(host);
        return false;
      }
      final bytes =
          data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
      if (bytes.isEmpty) {
        debugPrint('[CHAIN HOST] empty wasm module: $asset');
        _freeHost(host);
        return false;
      }
      final ptr = malloc.allocate<Uint8>(bytes.length);
      try {
        ptr.asTypedList(bytes.length).setAll(0, bytes);
        if (_invoke(() => load(host, ptr, bytes.length)) == null) {
          debugPrint('[CHAIN HOST] wasm module rejected: $chain');
          _freeHost(host);
          return false;
        }
      } finally {
        malloc.free(ptr);
      }
    }

    _host = host;
    _installedModule = defaultModule;
    _wasmMode = true;
    debugPrint('[CHAIN HOST] mode=wasm (${wasmChains.length} modules loaded '
        'in ${stopwatch.elapsedMilliseconds} ms)');
    return true;
  }

  /// Chains compiled into the native host, with their objective metadata.
  ///
  /// Returns an empty list when the host or symbol is missing (older native
  /// build) or the host failed: callers must keep their existing static chain list.
  List<Map<String, dynamic>> listApps() {
    final lookup = _listApps;
    if (!_available || lookup == null) return const [];
    // A live host reports what it actually registered — native modules,
    // dynamically loaded `.wasm` ones, or a mix. A null handle keeps the
    // static (compile-time) list for callers that never created a host.
    final json = _invoke(() => lookup(_host ?? nullptr));
    if (json == null || json.isEmpty) return const [];
    return parseAppsList(json);
  }

  /// Parses the JSON payload returned by `chain_host_list_apps`.
  ///
  /// Exposed so the mapping can be unit-tested without loading native code.
  static List<Map<String, dynamic>> parseAppsList(String json) {
    try {
      final map = jsonDecode(json);
      if (map is! Map<String, dynamic>) return const [];
      final apps = map['apps'];
      if (apps is! List) return const [];
      return apps.whereType<Map<String, dynamic>>().toList(growable: false);
    } catch (_) {
      return const [];
    }
  }

  @override
  void setSeed(String? seedHex) {
    if (!_available) return;
    final normalized = (seedHex == null || seedHex.isEmpty) ? '' : seedHex;
    if (normalized == _installedSeed) return;
    // Nothing to clear before the first seed ever reached the host.
    if (normalized.isEmpty && _installedSeed == null) return;
    final host = _ensureHost();
    if (host == null) return;
    final text = normalized.toNativeUtf8();
    try {
      if (_invoke(() => _setSeed(host, text)) != null) {
        _installedSeed = normalized;
      }
    } finally {
      malloc.free(text);
    }
  }

  @override
  void openApp(String moduleId) {
    if (!_available) return;
    if (_installedModule == moduleId) return;
    final host = _ensureHost();
    if (host == null) return;
    final text = moduleId.toNativeUtf8();
    try {
      if (_invoke(() => _openAppBridge(host, text)) != null) {
        _installedModule = moduleId;
      }
    } finally {
      malloc.free(text);
    }
  }

  @override
  ChainHostReply? submit(Uint8List apdu) {
    if (!_available) return null;
    final host = _ensureHost();
    if (host == null) return null;
    final text = CryptoBridge.hexEncode(apdu).toNativeUtf8();
    try {
      final json = _invoke(() => _submit(host, text));
      return json == null ? null : parseReply(json);
    } finally {
      malloc.free(text);
    }
  }

  @override
  ChainHostReply? submitUr(Uint8List cbor) {
    final lookup = _submitUr;
    if (!_available || lookup == null) return null;
    final host = _ensureHost();
    if (host == null) return null;
    final text = CryptoBridge.hexEncode(cbor).toNativeUtf8();
    try {
      final (data, error) = _invokeWithError(() => lookup(host, text));
      if (error != null) {
        return ChainHostStatus('error', status: error);
      }
      return data == null ? null : parseReply(data);
    } finally {
      malloc.free(text);
    }
  }

  @override
  void clearUrDedup() {
    final lookup = _clearUrDedup;
    if (!_available || lookup == null) return;
    final host = _host;
    if (host == null) return;
    _invoke(() => lookup(host));
  }

  @override
  Uint8List? resolve(int reviewId, {required bool approved}) {
    if (!_available) return null;
    final host = _ensureHost();
    if (host == null) return null;
    final json = _invoke(() => _resolve(host, reviewId, approved ? 1 : 0));
    if (json == null) return null;
    final reply = parseReply(json);
    return reply is ChainHostEmit ? reply.payload : null;
  }

  @override
  ChainAccountMaterial? deriveAccount(
    String moduleId, {
    int accountProfileIndex = 0,
    required int addressIndex,
  }) {
    if (!_available) return null;
    final host = _ensureHost();
    if (host == null) return null;
    final text = moduleId.toNativeUtf8();
    try {
      final json = _invoke(() =>
          _deriveAccountBridge(host, text, accountProfileIndex, addressIndex));
      if (json == null) return null;
      // Rust runs `chain_host_derive_account` in an isolated temporary session
      // and leaves the active BLE protocol session untouched, so
      // `_installedModule` stays unchanged.
      final material = parseAccountMaterial(json);
      debugPrint('[CHAIN HOST] derive $moduleId#$addressIndex → '
          '${material?.address ?? 'fallback'}');
      return material;
    } finally {
      malloc.free(text);
    }
  }

  @override
  ChainAccountMaterial? deriveAccountByPath(String chain, String path) {
    final lookup = _deriveAccountByPath;
    if (!_available || lookup == null) return null;
    final host = _host;
    if (host == null) return null;
    final c = chain.toNativeUtf8();
    final p = path.toNativeUtf8();
    try {
      final json = _invoke(() => lookup(host, c, p));
      if (json == null || json.isEmpty) return null;
      final map = jsonDecode(json) as Map<String, dynamic>;
      final address = map['address'];
      final publicKey = map['public_key'];
      if (address is! String || address.isEmpty || publicKey is! String) {
        return null;
      }
      return ChainAccountMaterial(address: address, publicKeyHex: publicKey);
    } catch (_) {
      return null;
    } finally {
      malloc.free(c);
      malloc.free(p);
    }
  }

  @override
  String? exportPrivateKey(String chain, String path) {
    final lookup = _exportPrivateKey;
    if (!_available || lookup == null) return null;
    final host = _host;
    if (host == null) return null;
    final c = chain.toNativeUtf8();
    final p = path.toNativeUtf8();
    try {
      return _invoke(() => lookup(host, c, p));
    } finally {
      malloc.free(c);
      malloc.free(p);
    }
  }

  @override
  String? historyEncrypt(String plaintext) {
    final lookup = _historyEncrypt;
    if (!_available || lookup == null) return null;
    final host = _host;
    if (host == null) return null;
    final pt = plaintext.toNativeUtf8();
    try {
      return _invoke(() => lookup(host, pt));
    } finally {
      malloc.free(pt);
    }
  }

  @override
  String? historyDecrypt(String cipherHex) {
    final lookup = _historyDecrypt;
    if (!_available || lookup == null) return null;
    final host = _host;
    if (host == null) return null;
    final ct = cipherHex.toNativeUtf8();
    try {
      return _invoke(() => lookup(host, ct));
    } finally {
      malloc.free(ct);
    }
  }

  @override
  bool storeVaultSession({
    required String vaultId,
    required String seedHex,
    required String mnemonic,
    required String passphrase,
  }) {
    final lookup = _storeVaultSession;
    if (!_available || lookup == null || vaultId.isEmpty || seedHex.isEmpty) {
      return false;
    }
    final host = _ensureHost();
    if (host == null) return false;
    final v = vaultId.toNativeUtf8();
    final s = seedHex.toNativeUtf8();
    final m = mnemonic.toNativeUtf8();
    final p = passphrase.toNativeUtf8();
    try {
      final ok = _invoke(() => lookup(host, v, s, m, p)) != null;
      if (ok && _installedVaultId == null) {
        _installedVaultId = vaultId;
        _installedSeed = seedHex;
      }
      return ok;
    } finally {
      malloc.free(v);
      malloc.free(s);
      malloc.free(m);
      malloc.free(p);
    }
  }

  @override
  bool activateVault(String vaultId) {
    final lookup = _activateVault;
    if (!_available || lookup == null || vaultId.isEmpty) return false;
    final host = _ensureHost();
    if (host == null) return false;
    final v = vaultId.toNativeUtf8();
    try {
      final ok = _invoke(() => lookup(host, v)) != null;
      if (ok) {
        _installedVaultId = vaultId;
        _installedSeed = null;
      }
      return ok;
    } finally {
      malloc.free(v);
    }
  }

  @override
  void removeVaultSession(String vaultId) {
    final lookup = _removeVaultSession;
    if (!_available || lookup == null || vaultId.isEmpty) return;
    final host = _host;
    if (host == null) return;
    final v = vaultId.toNativeUtf8();
    try {
      _invoke(() => lookup(host, v));
      if (_installedVaultId == vaultId) {
        _installedVaultId = null;
        _installedSeed = null;
      }
    } finally {
      malloc.free(v);
    }
  }

  @override
  String? verifyBackup({
    required String mode,
    required String inputA,
    String inputB = '',
    String expected = '',
  }) {
    final lookup = _verifyBackup;
    if (!_available || lookup == null) return null;
    final host = _host;
    if (host == null) return null;
    final m = mode.toNativeUtf8();
    final a = inputA.toNativeUtf8();
    final b = inputB.toNativeUtf8();
    final e = expected.toNativeUtf8();
    try {
      return _invoke(() => lookup(host, m, a, b, e));
    } finally {
      malloc.free(m);
      malloc.free(a);
      malloc.free(b);
      malloc.free(e);
    }
  }

  @override
  CryptoAccountExport? encodeCryptoAccount({
    required String path,
    int count = 1,
    bool accountLevel = false,
    int fragmentLength = 0,
  }) {
    final lookup = _encodeCryptoAccount;
    if (!_available || lookup == null) return null;
    final host = _host;
    if (host == null) return null;
    final p = path.toNativeUtf8();
    try {
      final json = _invoke(
        () => lookup(host, p, count, accountLevel ? 1 : 0, fragmentLength),
      );
      if (json == null || json.isEmpty) return null;
      final map = jsonDecode(json);
      if (map is! Map<String, dynamic>) return null;
      final frames = map['frames'];
      final addresses = map['addresses'];
      return CryptoAccountExport(
        frames: frames is List
            ? frames.whereType<String>().toList(growable: false)
            : const [],
        address: map['address'] as String? ?? '',
        addresses: addresses is List
            ? addresses.whereType<String>().toList(growable: false)
            : const [],
        path: map['path'] as String? ?? path,
      );
    } catch (_) {
      return null;
    } finally {
      malloc.free(p);
    }
  }

  @override
  void lock() {
    if (!_available) return;
    final host = _host;
    if (host == null) return;
    _invoke(() => _lock(host));
    _installedSeed = '';
  }

  @override
  void switchVault(String vaultId) {
    if (!_available) return;
    final lookup = _switchVault;
    if (lookup == null || vaultId.isEmpty) return;
    if (vaultId == _installedVaultId) return;
    final host = _ensureHost();
    if (host == null) return;
    final text = vaultId.toNativeUtf8();
    try {
      if (_invoke(() => lookup(host, text)) != null) {
        _installedVaultId = vaultId;
        // `chain_host_switch_vault` clears the previous vault's seed on the
        // Rust side; clear the mirror so the subsequent `setSeed` always
        // installs the new vault's seed.
        _installedSeed = null;
      }
    } finally {
      malloc.free(text);
    }
  }

  /// Releases the native handle. Seed material is cleared inside Rust.
  void dispose() {
    final host = _host;
    _host = null;
    _installedSeed = null;
    _installedModule = null;
    _installedVaultId = null;
    _wasmMode = false;
    if (host != null && _available) {
      _freeHost(host);
    }
  }

  Pointer<Void>? _ensureHost() {
    final existing = _host;
    if (existing != null) return existing;
    final created = _newHost();
    if (created == nullptr) return null;
    _host = created;
    // `chain_host_new` opens the ETH module; keep the mirror in sync.
    _installedModule = defaultModule;
    return created;
  }

  /// Runs one exported call and returns `(json, null)` on success or
  /// `(null, errorMessage)` on native error.
  (String?, String?) _invokeWithError(Pointer<FfiResult> Function() call) {
    Pointer<FfiResult> result;
    try {
      result = call();
    } catch (error) {
      return (null, error.toString());
    }
    if (result == nullptr) return (null, 'null native result');
    final view = result.ref;
    final failed = view.errorCode != 0;
    final String? data;
    final String? errorMsg;
    if (failed) {
      errorMsg = view.errorMsg == nullptr
          ? 'native error ${view.errorCode}'
          : view.errorMsg.toDartString();
      debugPrint('[CHAIN HOST] ffi error ${view.errorCode}: $errorMsg');
      data = null;
    } else {
      errorMsg = null;
      data = view.data == nullptr ? '' : view.data.toDartString();
    }
    _freeResult(result);
    return (data, errorMsg);
  }

  /// Runs one exported call and returns its JSON payload, or `null` on error.
  String? _invoke(Pointer<FfiResult> Function() call) {
    final (data, _) = _invokeWithError(call);
    return data;
  }

  /// Maps one host reply (single-line JSON) onto the Dart reply types.
  ///
  /// Exposed so the mapping can be unit-tested without loading native code.
  /// Returns `null` for malformed input or a review without an address, which
  /// the caller treats as "fall back to the legacy path".
  static ChainHostReply? parseReply(String json) {
    final Map<String, dynamic> map;
    try {
      map = jsonDecode(json) as Map<String, dynamic>;
    } catch (_) {
      return null;
    }
    switch (map['kind']) {
      case 'emit':
        final payload = map['payload'];
        if (payload is! String) return null;
        return ChainHostEmit(CryptoBridge.hexToBytes(payload));
      case 'review':
        final document = map['document'];
        final action = map['action'];
        final reviewId = map['review_id'];
        if (document is! Map<String, dynamic> || reviewId is! int) return null;
        final address = _displayAddress(document);
        if (address.isEmpty) return null;
        final path = action is Map && action['path'] is String
            ? action['path'] as String
            : _firstOperationPath(action);
        final actionType =
            action is Map && action['type'] is String ? action['type'] as String : '';
        final network = document['network'];
        return ChainHostReview(
          reviewId: reviewId,
          address: address,
          path: path,
          network: network is Map && network['name'] is String
              ? network['name'] as String
              : 'Ethereum',
          actionType: actionType,
          payloadHex: _payloadHex(action),
          document: document,
        );
      default:
        return ChainHostStatus(
          map['kind'] is String ? map['kind'] as String : 'unknown',
          status: map['status'] is String ? map['status'] as String : null,
        );
    }
  }

  /// 签名类审阅的展示路径：`action` 上没有 `path` 时（BTC 等按操作携带路径的
  /// 模块），取第一条签名操作的派生路径，而不是写死某个链的默认账户。
  static String _firstOperationPath(Object? action) {
    if (action is! Map) return '';
    final operations = action['operations'];
    if (operations is! List || operations.isEmpty) return '';
    final first = operations.first;
    final raw = first is Map ? first['path'] : null;
    if (raw is! List || raw.isEmpty) return '';
    final out = StringBuffer('m');
    for (final component in raw) {
      if (component is! int) return '';
      final hardened = (component & 0x80000000) != 0;
      out.write("/${component & 0x7FFFFFFF}${hardened ? "'" : ''}");
    }
    return out.toString();
  }

  /// `public_parameters.payload_hex` of the first signing operation.
  static String _payloadHex(Object? action) {
    if (action is! Map) return '';
    final operations = action['operations'];
    if (operations is! List || operations.isEmpty) return '';
    final first = operations.first;
    final parameters = first is Map ? first['public_parameters'] : null;
    if (parameters is Map && parameters['payload_hex'] is String) {
      return parameters['payload_hex'] as String;
    }
    return '';
  }

  /// Maps the `local` reply of `chain_host_derive_account` onto the account
  /// material. Returns `null` when the module refused (empty payload).
  ///
  /// Exposed for unit tests, like [parseReply].
  static ChainAccountMaterial? parseAccountMaterial(String json) {
    try {
      final map = jsonDecode(json) as Map<String, dynamic>;
      if (map['kind'] != 'local') return null;
      final payload = map['payload'];
      if (payload is! String || payload.isEmpty) return null;
      final inner = jsonDecode(utf8.decode(CryptoBridge.hexToBytes(payload)))
          as Map<String, dynamic>;
      final address = inner['address'];
      final publicKey = inner['public_key'];
      if (address is! String || address.isEmpty) return null;
      if (publicKey is! String) return null;
      return ChainAccountMaterial(address: address, publicKeyHex: publicKey);
    } catch (_) {
      return null;
    }
  }

  /// The wire form carries 40 hex characters for ETH; other chains already use
  /// their own encoding (base58, bech32, `0x`-hex) and must pass through.
  static String _displayAddress(Map<String, dynamic> document) {
    final account = document['account'];
    if (account is String && account.isNotEmpty) {
      return _normalizeAddress(account);
    }
    final sections = document['sections'];
    if (sections is List) {
      for (final section in sections) {
        final fields = section is Map ? section['fields'] : null;
        if (fields is! List) continue;
        for (final field in fields) {
          final value = field is Map ? field['value'] : null;
          if (value is Map && value['type'] == 'address') {
            final raw = value['value'];
            if (raw is String && raw.isNotEmpty) {
              return _normalizeAddress(raw);
            }
          }
        }
      }
    }
    return '';
  }

  static String _normalizeAddress(String raw) {
    final isWireHex = RegExp(r'^[0-9a-fA-F]{40}$').hasMatch(raw);
    return isWireHex ? '0x$raw' : raw;
  }
}
