import 'package:flutter/material.dart';

import '../../core/models/review_document.dart';
import '../../generated/l10n/app_localizations.dart';
import '../theme/color_tokens.dart';
import 'common/highlighted_address_text.dart';
import 'common/neo_card.dart';
import 'review_localizer.dart';

/// Structured renderer for a Rust chain-app [ReviewDocument] (D-016 §7 / T-033).
///
/// Renders `parse_status`, `risks`, optional `network`, and `sections` ->
/// typed `fields` (`address`, `amount`, `fee`, `text`, `bytes`, `structured`,
/// `boolean`) directly without flattening into plain text or hardcoding
/// English strings.
class ReviewDocumentView extends StatefulWidget {
  final ReviewDocument document;
  final ColorTokens c;
  final bool neo;

  /// Optional resolver for `chainId` → display name (injected by
  /// [TxDetailsCard] so `assets/chains.json` is reused).
  final String Function(String chainId)? chainNameResolver;

  const ReviewDocumentView({
    super.key,
    required this.document,
    required this.c,
    this.neo = false,
    this.chainNameResolver,
  });

  @override
  State<ReviewDocumentView> createState() => _ReviewDocumentViewState();
}

class _ReviewDocumentViewState extends State<ReviewDocumentView> {
  final Set<String> _expandedBytesKeys = {};

  ColorTokens get c => widget.c;

  TextStyle _labelStyle(double size) => TextStyle(
        color: widget.neo ? c.text : c.text.withAlpha(130),
        fontSize: size,
        fontWeight: widget.neo ? FontWeight.w600 : FontWeight.normal,
      );

  Widget _divider() {
    if (widget.neo) {
      return Divider(
        height: Neo.edge,
        thickness: Neo.edge,
        color: c.neoEdge,
      );
    }
    return Container(
      height: 1,
      color: c.border.withAlpha(60),
    );
  }

  Widget _hpad(Widget child) {
    if (widget.neo) {
      return Padding(
        padding: const EdgeInsets.symmetric(horizontal: 20),
        child: child,
      );
    }
    return child;
  }

  Widget _card(Widget child) {
    if (widget.neo) {
      return SizedBox(
        width: double.infinity,
        child: NeoCard(
          lifted: false,
          padding: const EdgeInsets.symmetric(vertical: 20),
          child: child,
        ),
      );
    }
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(20),
      decoration: BoxDecoration(
        color: c.surface,
        borderRadius: BorderRadius.circular(R.lg),
        border: Border.all(color: c.border.withAlpha(80)),
      ),
      child: child,
    );
  }

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context)!;
    final doc = widget.document;
    final rows = <Widget>[];

    void addSeparated(Widget child) {
      if (rows.isNotEmpty) {
        rows.add(const SizedBox(height: 10));
        rows.add(_divider());
        rows.add(const SizedBox(height: 10));
      }
      rows.add(_hpad(child));
    }

    // 1. Parse-status badge when partial or opaque.
    final parseMsg = ReviewLocalizer.parseStatusMessage(l10n, doc.parseStatus);
    if (parseMsg != null) {
      addSeparated(_buildParseStatusBadge(doc.parseStatus, parseMsg));
    }

    // 2. Risk badges (Critical / Warning / Info).
    for (var i = 0; i < doc.risks.length; i++) {
      addSeparated(_buildRiskBadge(l10n, doc.risks[i], i));
    }

    // 3. Network row when a chain_id or network name is provided.
    final network = doc.network;
    if (network != null &&
        (network.name.isNotEmpty || network.chainId != null)) {
      final String networkDisplay;
      if (network.chainId != null) {
        final resolver = widget.chainNameResolver;
        networkDisplay = resolver != null
            ? resolver('${network.chainId}')
            : (network.name.isNotEmpty
                ? '${network.name} (ID: ${network.chainId})'
                : 'Chain ID: ${network.chainId}');
      } else {
        networkDisplay = network.name;
      }
      addSeparated(_textRow(l10n.reviewNetworkLabel, networkDisplay));
    }

    // 4. Sections and their strongly-typed fields.
    final headingColor = widget.neo ? c.accent : c.primary;
    for (var sIdx = 0; sIdx < doc.sections.length; sIdx++) {
      final section = doc.sections[sIdx];
      if (section.titleKey.isNotEmpty) {
        addSeparated(
          Align(
            alignment: Alignment.centerLeft,
            child: Text(
              ReviewLocalizer.sectionTitle(l10n, section.titleKey),
              key: ValueKey('review-section-$sIdx-${section.titleKey}'),
              style: TextStyle(
                color: headingColor,
                fontSize: 14,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        );
      }

      var safeOwnerCount = 0;
      for (var fIdx = 0; fIdx < section.fields.length; fIdx++) {
        final field = section.fields[fIdx];
        var label = ReviewLocalizer.fieldLabel(l10n, field.labelKey);
        if (field.labelKey == 'review.field.safe_owner') {
          safeOwnerCount += 1;
          label = '$label #$safeOwnerCount';
        }
        final fieldWidget = _buildField(
          l10n: l10n,
          label: label,
          value: field.value,
          bytesKey: '$sIdx:$fIdx:${field.labelKey}',
          depth: 0,
        );
        addSeparated(fieldWidget);
      }
    }

    return _card(
      Column(
        key: const ValueKey('review-document-view'),
        crossAxisAlignment: CrossAxisAlignment.start,
        children: rows,
      ),
    );
  }

  Widget _buildParseStatusBadge(ReviewParseStatus status, String message) {
    final isOpaque = status == ReviewParseStatus.opaque;
    final accent = isOpaque ? c.error : c.accent;
    return Container(
      key: ValueKey('review-parse-status-${status.wire}'),
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: accent.withAlpha(widget.neo ? 24 : 28),
        borderRadius: BorderRadius.circular(widget.neo ? Neo.radius : R.sm),
        border: Border.all(
          color: widget.neo ? c.neoEdge : accent.withAlpha(110),
          width: widget.neo ? Neo.edge : 1,
        ),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(
            isOpaque ? Icons.visibility_off_outlined : Icons.help_outline,
            size: 16,
            color: accent,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              message,
              style: TextStyle(
                color: isOpaque ? c.error : c.text,
                fontSize: 12,
                fontWeight: FontWeight.w600,
                height: 1.35,
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildRiskBadge(AppLocalizations l10n, ReviewRisk risk, int index) {
    final severityLabel = ReviewLocalizer.riskSeverityLabel(l10n, risk.severity);
    final message = ReviewLocalizer.riskMessage(l10n, risk.code);

    final Color badgeColor;
    final IconData icon;
    switch (risk.severity) {
      case ReviewRiskSeverity.critical:
        badgeColor = c.error;
        icon = Icons.gpp_bad_outlined;
      case ReviewRiskSeverity.warning:
        badgeColor = widget.neo ? c.accent : c.primary;
        icon = Icons.warning_amber_rounded;
      case ReviewRiskSeverity.info:
        badgeColor = c.text.withAlpha(150);
        icon = Icons.info_outline;
    }

    return Container(
      key: ValueKey('review-risk-${risk.severity.wire}-${risk.code}-$index'),
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: badgeColor.withAlpha(risk.severity == ReviewRiskSeverity.info ? 16 : 24),
        borderRadius: BorderRadius.circular(widget.neo ? Neo.radius : R.sm),
        border: Border.all(
          color: widget.neo ? c.neoEdge : badgeColor.withAlpha(110),
          width: widget.neo ? Neo.edge : 1,
        ),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(icon, size: 16, color: badgeColor),
          const SizedBox(width: 8),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                  decoration: BoxDecoration(
                    color: badgeColor.withAlpha(risk.severity == ReviewRiskSeverity.critical ? 35 : 28),
                    borderRadius: BorderRadius.circular(4),
                  ),
                  child: Text(
                    severityLabel,
                    style: TextStyle(
                      color: risk.severity == ReviewRiskSeverity.critical
                          ? c.error
                          : c.text,
                      fontSize: 10,
                      fontWeight: FontWeight.w700,
                      letterSpacing: 0.4,
                    ),
                  ),
                ),
                const SizedBox(height: 4),
                SelectableText(
                  message,
                  style: TextStyle(
                    color: risk.severity == ReviewRiskSeverity.critical
                        ? c.error
                        : c.text,
                    fontSize: 12,
                    fontWeight: risk.severity == ReviewRiskSeverity.critical
                        ? FontWeight.w600
                        : FontWeight.normal,
                    height: 1.35,
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildField({
    required AppLocalizations l10n,
    required String label,
    required ReviewFieldValue value,
    required String bytesKey,
    required int depth,
  }) {
    switch (value) {
      case ReviewAddressValue():
        return _addressRow(label, value);
      case ReviewAmountValue():
        return _textRow(label, ReviewLocalizer.formatAmount(value), mono: true);
      case ReviewFeeValue():
        return _textRow(
          label,
          ReviewLocalizer.formatFee(l10n, value),
          mono: true,
        );
      case ReviewTextValue():
        if (value.value.contains('\n') || value.value.length > 64) {
          return _multilineTextBlock(label, value.value);
        }
        return _textRow(label, value.value, mono: true);
      case ReviewBytesValue():
        return _bytesRow(l10n, label, value, bytesKey);
      case ReviewBooleanValue():
        return _textRow(
          label,
          value.value ? l10n.reviewBoolYes : l10n.reviewBoolNo,
        );
      case ReviewStructuredValue():
        return _structuredBlock(l10n, label, value, bytesKey, depth);
      case ReviewUnknownValue():
        return _textRow(label, value.raw, mono: true);
    }
  }

  Widget _addressRow(String label, ReviewAddressValue address) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 92,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(label, style: _labelStyle(12)),
              if (address.role.isNotEmpty)
                Text(
                  address.role,
                  style: TextStyle(
                    color: c.text.withAlpha(100),
                    fontSize: 10,
                  ),
                ),
            ],
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: HighlightedAddressText(
            address: address.value,
            c: c,
            textAlign: TextAlign.right,
          ),
        ),
      ],
    );
  }

  Widget _textRow(String label, String value, {bool mono = false}) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 92,
          child: Text(label, style: _labelStyle(12)),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: SelectableText(
            value,
            style: TextStyle(
              color: c.text,
              fontSize: 13,
              fontFamily: mono ? 'monospace' : null,
            ),
            textAlign: TextAlign.right,
          ),
        ),
      ],
    );
  }

  Widget _multilineTextBlock(String label, String text) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(label, style: _labelStyle(12)),
        const SizedBox(height: 6),
        Container(
          width: double.infinity,
          padding: const EdgeInsets.all(10),
          decoration: BoxDecoration(
            color: c.bg,
            borderRadius: BorderRadius.circular(R.sm),
          ),
          child: SelectableText(
            text,
            style: TextStyle(
              color: c.text,
              fontSize: 13,
              fontFamily: 'monospace',
              height: 1.4,
            ),
          ),
        ),
      ],
    );
  }

  Widget _bytesRow(
    AppLocalizations l10n,
    String label,
    ReviewBytesValue bytes,
    String bytesKey,
  ) {
    final hex = bytes.hexWithPrefix;
    final isLong = bytes.byteLength > 32;
    final expanded = _expandedBytesKeys.contains(bytesKey);
    final toggleColor = widget.neo ? c.accent : c.primary;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(child: Text(label, style: _labelStyle(12))),
            if (isLong)
              GestureDetector(
                key: ValueKey('review-bytes-toggle-$bytesKey'),
                onTap: () {
                  setState(() {
                    if (expanded) {
                      _expandedBytesKeys.remove(bytesKey);
                    } else {
                      _expandedBytesKeys.add(bytesKey);
                    }
                  });
                },
                child: Text(
                  expanded
                      ? l10n.showLess
                      : l10n.showAll(bytes.byteLength),
                  style: TextStyle(
                    color: toggleColor,
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
          ],
        ),
        const SizedBox(height: 4),
        SelectableText(
          hex,
          maxLines: (!isLong || expanded) ? null : 3,
          style: TextStyle(
            color: c.text.withAlpha(180),
            fontSize: 11,
            fontFamily: 'monospace',
            height: 1.4,
          ),
        ),
      ],
    );
  }

  Widget _structuredBlock(
    AppLocalizations l10n,
    String label,
    ReviewStructuredValue structured,
    String bytesKey,
    int depth,
  ) {
    // Guard against pathological nesting depth (D-016 §7).
    if (depth >= 4) {
      return _textRow(label, '(${structured.entries.length})');
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(label, style: _labelStyle(12)),
        const SizedBox(height: 6),
        Padding(
          padding: const EdgeInsets.only(left: 12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              for (var i = 0; i < structured.entries.length; i++) ...[
                if (i > 0) const SizedBox(height: 6),
                _buildField(
                  l10n: l10n,
                  label: ReviewLocalizer.fieldLabel(
                    l10n,
                    structured.entries[i].labelKey,
                  ),
                  value: structured.entries[i].value,
                  bytesKey: '$bytesKey:$i',
                  depth: depth + 1,
                ),
              ],
            ],
          ),
        ),
      ],
    );
  }
}
