import 'dart:typed_data';

import '../../core/interfaces/ur_codec.dart';
import '../../core/models/ur_qr.dart';

/// Web/standalone stub for [UrBridge] — the real implementation
/// (`ur_bridge_ffi.dart`) binds the Rust BC-UR codec via `dart:ffi`, which does
/// not exist on Flutter web.
class UrBridge implements IUrCodec {
  UrBridge();

  @override
  bool get isAvailable => false;

  @override
  IUrSession newSession() =>
      throw const UrCodecException('QR codec is not available in this build');

  @override
  EthSignRequestView parseSignRequest(Uint8List cbor) =>
      throw const UrCodecException('QR codec is not available in this build');

  @override
  List<String> encodeSignature({
    required String requestIdHex,
    required Uint8List signature,
    String? origin,
    int fragmentLength = 0,
  }) =>
      throw const UrCodecException('QR codec is not available in this build');

  @override
  CryptoAccountExport encodeAccount({
    required String seedHex,
    required String path,
    int count = 1,
    bool accountLevel = false,
    int fragmentLength = 0,
  }) =>
      throw const UrCodecException('QR codec is not available in this build');
}
