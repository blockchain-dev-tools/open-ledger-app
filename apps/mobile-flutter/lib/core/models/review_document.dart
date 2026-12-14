/// Structured review document emitted by Rust chain-app modules (D-016 §7).
///
/// Pure Dart model in `core/models/` — no Flutter dependency. Mirrors the JSON
/// emitted by `crates/open-ledger-ffi/src/chain_host.rs` and preserves every
/// typed field (`address`, `amount`, `fee`, `text`, `bytes`, `structured`,
/// `boolean`), `risks`, and `parse_status` end-to-end into the UI and history.
library;

/// Parse completeness reported by the chain module.
enum ReviewParseStatus {
  complete,
  partial,
  opaque;

  static ReviewParseStatus fromWire(Object? raw) => switch (raw) {
        'complete' => ReviewParseStatus.complete,
        'partial' => ReviewParseStatus.partial,
        'opaque' => ReviewParseStatus.opaque,
        _ => ReviewParseStatus.opaque,
      };

  String get wire => name;
}

/// Risk severity reported by the module or host.
enum ReviewRiskSeverity {
  info,
  warning,
  critical;

  static ReviewRiskSeverity fromWire(Object? raw) => switch (raw) {
        'info' => ReviewRiskSeverity.info,
        'warning' => ReviewRiskSeverity.warning,
        'critical' => ReviewRiskSeverity.critical,
        _ => ReviewRiskSeverity.warning,
      };

  String get wire => name;
}

/// Fee certainty level (D-016 §7 — never present an upper bound as a known fee).
enum ReviewFeeKind {
  known,
  upperBound,
  estimated,
  unknown;

  static ReviewFeeKind fromWire(Object? raw) => switch (raw) {
        'known' => ReviewFeeKind.known,
        'upper_bound' => ReviewFeeKind.upperBound,
        'estimated' => ReviewFeeKind.estimated,
        _ => ReviewFeeKind.unknown,
      };

  String get wire => switch (this) {
        ReviewFeeKind.known => 'known',
        ReviewFeeKind.upperBound => 'upper_bound',
        ReviewFeeKind.estimated => 'estimated',
        ReviewFeeKind.unknown => 'unknown',
      };
}

/// Network identity attached to a [ReviewDocument].
class ReviewNetwork {
  final String name;
  final int? chainId;

  const ReviewNetwork({required this.name, this.chainId});

  factory ReviewNetwork.fromJson(Map<dynamic, dynamic> json) {
    final rawChainId = json['chain_id'];
    return ReviewNetwork(
      name: json['name'] as String? ?? '',
      chainId: rawChainId is int
          ? rawChainId
          : (rawChainId is num ? rawChainId.toInt() : null),
    );
  }

  Map<String, dynamic> toJson() => {
        'name': name,
        'chain_id': chainId,
      };
}

/// A single risk / warning entry produced by a chain module or the host.
class ReviewRisk {
  final String code;
  final ReviewRiskSeverity severity;
  final String source;

  const ReviewRisk({
    required this.code,
    required this.severity,
    this.source = 'module',
  });

  factory ReviewRisk.fromJson(Map<dynamic, dynamic> json) {
    return ReviewRisk(
      code: json['code'] as String? ?? '',
      severity: ReviewRiskSeverity.fromWire(json['severity']),
      source: json['source'] as String? ?? 'module',
    );
  }

  Map<String, dynamic> toJson() => {
        'code': code,
        'severity': severity.wire,
        'source': source,
      };
}

/// Strongly-typed value of a [ReviewField].
sealed class ReviewFieldValue {
  const ReviewFieldValue();

  factory ReviewFieldValue.fromJson(Map<dynamic, dynamic> json) {
    final type = json['type'] as String? ?? '';
    return switch (type) {
      'address' => ReviewAddressValue(
          value: json['value'] as String? ?? '',
          network: json['network'] as String? ?? '',
          role: json['role'] as String? ?? '',
        ),
      'amount' => ReviewAmountValue(
          raw: json['raw'] as String? ?? '0',
          decimals: (json['decimals'] as num?)?.toInt() ?? 0,
          asset: json['asset'] as String? ?? '',
          ticker: json['ticker'] as String?,
        ),
      'fee' => ReviewFeeValue(
          kind: ReviewFeeKind.fromWire(json['kind']),
          raw: json['raw'] as String?,
          decimals: (json['decimals'] as num?)?.toInt() ?? 0,
          asset: json['asset'] as String? ?? '',
        ),
      'text' => ReviewTextValue(value: json['value'] as String? ?? ''),
      'bytes' => ReviewBytesValue(value: json['value'] as String? ?? ''),
      'structured' => ReviewStructuredValue(
          entries: _parseFields(json['entries']),
        ),
      'boolean' => ReviewBooleanValue(value: json['value'] == true),
      _ => ReviewUnknownValue(
          type: type,
          raw: json['value']?.toString() ?? json['raw']?.toString() ?? '',
        ),
    };
  }

  Map<String, dynamic> toJson();
}

class ReviewAddressValue extends ReviewFieldValue {
  final String value;
  final String network;
  final String role;

  const ReviewAddressValue({
    required this.value,
    this.network = '',
    this.role = '',
  });

  @override
  Map<String, dynamic> toJson() => {
        'type': 'address',
        'value': value,
        'network': network,
        'role': role,
      };
}

class ReviewAmountValue extends ReviewFieldValue {
  /// Raw base-unit integer string (never floating-point).
  final String raw;
  final int decimals;
  final String asset;
  final String? ticker;

  const ReviewAmountValue({
    required this.raw,
    required this.decimals,
    required this.asset,
    this.ticker,
  });

  /// Display unit: prefers explicit ticker, falling back to asset.
  String get displayUnit {
    final t = ticker;
    if (t != null && t.isNotEmpty) return t;
    return asset;
  }

  @override
  Map<String, dynamic> toJson() => {
        'type': 'amount',
        'raw': raw,
        'decimals': decimals,
        'asset': asset,
        'ticker': ticker,
      };
}

class ReviewFeeValue extends ReviewFieldValue {
  final ReviewFeeKind kind;
  final String? raw;
  final int decimals;
  final String asset;

  const ReviewFeeValue({
    required this.kind,
    required this.raw,
    required this.decimals,
    required this.asset,
  });

  @override
  Map<String, dynamic> toJson() => {
        'type': 'fee',
        'kind': kind.wire,
        'raw': raw,
        'decimals': decimals,
        'asset': asset,
      };
}

class ReviewTextValue extends ReviewFieldValue {
  final String value;

  const ReviewTextValue({required this.value});

  @override
  Map<String, dynamic> toJson() => {'type': 'text', 'value': value};
}

class ReviewBytesValue extends ReviewFieldValue {
  /// Lowercase hex string (without `0x` prefix as emitted by Rust FFI).
  final String value;

  const ReviewBytesValue({required this.value});

  /// Normalized `0x`-prefixed hex for display.
  String get hexWithPrefix {
    if (value.isEmpty) return '0x';
    return value.startsWith('0x') || value.startsWith('0X') ? value : '0x$value';
  }

  /// Byte length represented by [value].
  int get byteLength {
    final clean = value.startsWith('0x') || value.startsWith('0X')
        ? value.substring(2)
        : value;
    return clean.length ~/ 2;
  }

  @override
  Map<String, dynamic> toJson() => {'type': 'bytes', 'value': value};
}

class ReviewStructuredValue extends ReviewFieldValue {
  final List<ReviewField> entries;

  const ReviewStructuredValue({required this.entries});

  @override
  Map<String, dynamic> toJson() => {
        'type': 'structured',
        'entries': entries.map((e) => e.toJson()).toList(),
      };
}

class ReviewBooleanValue extends ReviewFieldValue {
  final bool value;

  const ReviewBooleanValue({required this.value});

  @override
  Map<String, dynamic> toJson() => {'type': 'boolean', 'value': value};
}

class ReviewUnknownValue extends ReviewFieldValue {
  final String type;
  final String raw;

  const ReviewUnknownValue({required this.type, required this.raw});

  @override
  Map<String, dynamic> toJson() => {'type': type, 'value': raw};
}

/// One labeled field inside a [ReviewSection] or [ReviewStructuredValue].
class ReviewField {
  final String labelKey;
  final ReviewFieldValue value;

  const ReviewField({required this.labelKey, required this.value});

  factory ReviewField.fromJson(Map<dynamic, dynamic> json) {
    final rawValue = json['value'];
    return ReviewField(
      labelKey: json['label_key'] as String? ?? '',
      value: rawValue is Map
          ? ReviewFieldValue.fromJson(rawValue)
          : ReviewTextValue(value: rawValue?.toString() ?? ''),
    );
  }

  Map<String, dynamic> toJson() => {
        'label_key': labelKey,
        'value': value.toJson(),
      };
}

/// A logical section of fields with a localizable [titleKey].
class ReviewSection {
  final String titleKey;
  final List<ReviewField> fields;

  const ReviewSection({required this.titleKey, required this.fields});

  factory ReviewSection.fromJson(Map<dynamic, dynamic> json) {
    return ReviewSection(
      titleKey: json['title_key'] as String? ?? '',
      fields: _parseFields(json['fields']),
    );
  }

  Map<String, dynamic> toJson() => {
        'title_key': titleKey,
        'fields': fields.map((f) => f.toJson()).toList(),
      };
}

/// Complete structured review document for a signing or confirmation request.
class ReviewDocument {
  final String operation;
  final ReviewNetwork? network;
  final String? account;
  final ReviewParseStatus parseStatus;
  final List<ReviewSection> sections;
  final List<ReviewRisk> risks;

  const ReviewDocument({
    required this.operation,
    this.network,
    this.account,
    this.parseStatus = ReviewParseStatus.complete,
    required this.sections,
    this.risks = const [],
  });

  /// Parses a JSON map emitted by the Rust chain host.
  ///
  /// Returns `null` when [json] is empty or has neither sections nor risks.
  static ReviewDocument? tryFromJson(Map<dynamic, dynamic>? json) {
    if (json == null || json.isEmpty) return null;
    final sections = _parseSections(json['sections']);
    final risks = _parseRisks(json['risks']);
    if (sections.isEmpty && risks.isEmpty && json['parse_status'] == null) {
      return null;
    }
    final rawNet = json['network'];
    return ReviewDocument(
      operation: json['operation'] as String? ?? 'transaction',
      network: rawNet is Map ? ReviewNetwork.fromJson(rawNet) : null,
      account: json['account'] as String?,
      parseStatus: json['parse_status'] != null
          ? ReviewParseStatus.fromWire(json['parse_status'])
          : ReviewParseStatus.complete,
      sections: sections,
      risks: risks,
    );
  }

  factory ReviewDocument.fromJson(Map<dynamic, dynamic> json) {
    final rawNet = json['network'];
    return ReviewDocument(
      operation: json['operation'] as String? ?? 'transaction',
      network: rawNet is Map ? ReviewNetwork.fromJson(rawNet) : null,
      account: json['account'] as String?,
      parseStatus: json['parse_status'] != null
          ? ReviewParseStatus.fromWire(json['parse_status'])
          : ReviewParseStatus.complete,
      sections: _parseSections(json['sections']),
      risks: _parseRisks(json['risks']),
    );
  }

  Map<String, dynamic> toJson() => {
        'operation': operation,
        if (network != null) 'network': network!.toJson(),
        'account': account,
        'parse_status': parseStatus.wire,
        'sections': sections.map((s) => s.toJson()).toList(),
        'risks': risks.map((r) => r.toJson()).toList(),
      };

  /// Formats an integer [raw] string with [decimals] fractional digits using
  /// [BigInt] arithmetic (never `double`), trimming trailing fractional zeros.
  ///
  /// Examples:
  /// - `formatDecimalAmount('1000000000000000000', 18)` → `'1'`
  /// - `formatDecimalAmount('1500000', 6)` → `'1.5'`
  /// - `formatDecimalAmount('10000', 9)` → `'0.00001'`
  /// - `formatDecimalAmount('0', 8)` → `'0'`
  /// - `formatDecimalAmount('42', 0)` → `'42'`
  static String formatDecimalAmount(String raw, int decimals) {
    final trimmedInput = raw.trim();
    if (trimmedInput.isEmpty) return '0';
    final parsed = BigInt.tryParse(trimmedInput);
    if (parsed == null) return trimmedInput;
    if (parsed == BigInt.zero) return '0';
    final negative = parsed.isNegative;
    final absStr = parsed.abs().toString();
    if (decimals <= 0) {
      return negative ? '-$absStr' : absStr;
    }
    final padded = absStr.padLeft(decimals + 1, '0');
    final intPart = padded.substring(0, padded.length - decimals);
    final fracPart = padded.substring(padded.length - decimals);
    final cleanFrac = fracPart.replaceAll(RegExp(r'0+$'), '');
    final formatted = cleanFrac.isEmpty ? intPart : '$intPart.$cleanFrac';
    return negative ? '-$formatted' : formatted;
  }
}

List<ReviewSection> _parseSections(Object? raw) {
  if (raw is! List) return const [];
  return [
    for (final item in raw)
      if (item is Map) ReviewSection.fromJson(item),
  ];
}

List<ReviewField> _parseFields(Object? raw) {
  if (raw is! List) return const [];
  return [
    for (final item in raw)
      if (item is Map) ReviewField.fromJson(item),
  ];
}

List<ReviewRisk> _parseRisks(Object? raw) {
  if (raw is! List) return const [];
  return [
    for (final item in raw)
      if (item is Map) ReviewRisk.fromJson(item),
  ];
}
