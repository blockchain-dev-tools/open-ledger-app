import 'chain_host_reply.dart';
import 'review_document.dart';

/// Shared mapping from a Rust [ChainHostReview] to the display class and
/// structured `parsedData` envelope rendered by `TxDetailsCard` and stored in
/// `SignatureRecord`.
///
/// Used by both BLE (`BleSession`) and QR (`QrSignFlow` / `KeystoneReviewPage`)
/// so both channels pass the typed [ReviewDocument] directly to the UI without
/// flattening fields into plain text or hardcoding English labels (D-016 §7 /
/// T-033).
abstract final class ChainHostReviewMapper {
  /// Discriminator stored in `parsedData['type']` for structured
  /// [ReviewDocument] payloads.
  static const String reviewDocumentType = 'review_document';

  /// The display class comes from the module's first section title key.
  static String chainForReview(ChainHostReview review) {
    switch (review.sectionKind) {
      case 'review.section.transaction':
      case 'review.section.safe_deploy':
        return 'eth_tx';
      case 'review.section.eip712':
      case 'review.section.safe_tx':
        return 'eip712';
      case 'review.section.bitcoin':
        return 'bitcoin';
      case 'review.section.solana':
        return 'solana';
      case 'review.section.sui':
        return 'sui';
      case 'review.section.tron':
        return 'tron';
      case 'review.section.near':
        return 'near';
      case 'review.section.ton':
        return 'ton';
      default:
        return 'personal_msg';
    }
  }

  /// Wraps the module's structured [ChainHostReview.document] verbatim for
  /// `TxDetailsCard` rendering and encrypted `SignatureRecord` persistence.
  static Map<String, dynamic> parsedFromReview(ChainHostReview review) {
    return {
      'type': reviewDocumentType,
      'document': review.document,
      if (review.payloadHex.isNotEmpty) 'payloadHex': review.payloadHex,
    };
  }

  /// Extracts a typed [ReviewDocument] from a `parsedData` map when present.
  ///
  /// Returns `null` for legacy map-based `parsedData` (e.g. older persisted
  /// history records or gallery fixtures).
  static ReviewDocument? extractReviewDocument(
    Map<String, dynamic>? parsedData,
  ) {
    if (parsedData == null || parsedData['type'] != reviewDocumentType) {
      return null;
    }
    final rawDoc = parsedData['document'];
    if (rawDoc is! Map) return null;
    return ReviewDocument.tryFromJson(rawDoc);
  }
}
