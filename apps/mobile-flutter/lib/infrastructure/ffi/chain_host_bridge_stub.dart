import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/services.dart' show AssetBundle;

import '../../core/interfaces/chain_host_service.dart';
import '../../core/models/chain_host_reply.dart';
import '../../core/models/ur_qr.dart';
import 'crypto_bridge_stub.dart';

/// Web/standalone stub for [ChainHostBridge] — the real implementation
/// (`chain_host_bridge_ffi.dart`) binds the Rust chain-app host via `dart:ffi`,
/// which does not exist on Flutter web.
///
/// Pure-Dart parsing helpers ([parseReply], [parseAccountMaterial],
/// [parseAppsList]) and metadata constants stay functional so gallery/web
/// builds and unit tests share an identical API surface.
class ChainHostBridge implements IChainHostService {
  ChainHostBridge();

  /// Module the Rust host opens on creation.
  static const defaultModule = 'openledger.ethereum';

  /// Build-time backend switch for mode L2.
  static const chainHostMode =
      String.fromEnvironment('CHAIN_HOST_MODE', defaultValue: 'native');

  /// Chains packaged under `assets/wasm/`, in load order.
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

  bool get isWasmMode => false;

  @override
  bool get isAvailable => false;

  Future<bool> loadWasmModules({AssetBundle? bundle}) async => false;

  List<Map<String, dynamic>> listApps() => const [];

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
  void setSeed(String? seedHex) {}

  @override
  void openApp(String moduleId) {}

  @override
  ChainHostReply? submit(Uint8List apdu) => null;

  @override
  ChainHostReply? submitUr(Uint8List cbor) => null;

  @override
  void clearUrDedup() {}

  @override
  Uint8List? resolve(int reviewId, {required bool approved}) => null;

  @override
  ChainAccountMaterial? deriveAccount(
    String moduleId, {
    int accountProfileIndex = 0,
    required int addressIndex,
  }) =>
      null;

  @override
  ChainAccountMaterial? deriveAccountByPath(String chain, String path) => null;

  @override
  String? exportPrivateKey(String chain, String path) => null;

  @override
  String? historyEncrypt(String plaintext) => null;

  @override
  String? historyDecrypt(String cipherHex) => null;

  @override
  bool storeVaultSession({
    required String vaultId,
    required String seedHex,
    required String mnemonic,
    required String passphrase,
  }) =>
      false;

  @override
  bool activateVault(String vaultId) => false;

  @override
  void removeVaultSession(String vaultId) {}

  @override
  String? verifyBackup({
    required String mode,
    required String inputA,
    String inputB = '',
    String expected = '',
  }) =>
      null;

  @override
  CryptoAccountExport? encodeCryptoAccount({
    required String path,
    int count = 1,
    bool accountLevel = false,
    int fragmentLength = 0,
  }) =>
      null;

  @override
  void lock() {}

  @override
  void switchVault(String vaultId) {}

  void dispose() {}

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
        final actionType = action is Map && action['type'] is String
            ? action['type'] as String
            : '';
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
