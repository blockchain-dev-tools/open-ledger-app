import 'package:flutter/material.dart';

import '../../biz/qr_sign_flow.dart';
import '../../generated/l10n/app_localizations.dart';
import '../theme/color_tokens.dart';
import '../widgets/common/adaptive_action_button.dart';
import '../widgets/common/grid_background.dart';
import '../widgets/common/neo_app_bar.dart';
import '../widgets/common/neo_card.dart';
import '../widgets/tx_details_card.dart';
import 'keystone_signature_page.dart';

/// 一期只支持交易（1）、个人消息（3）与已编码 typed transaction（4）。
String _dataTypeLabel(AppLocalizations l10n, int dataType) {
  return switch (dataType) {
    1 => l10n.keystoneDataTypeTransaction,
    3 => l10n.keystoneDataTypePersonalMessage,
    4 => l10n.keystoneDataTypeTypedTransaction,
    _ => l10n.keystoneDataTypeUnsupported(dataType),
  };
}

/// 审阅页：直接渲染 Rust `chain-app-ethereum` 生成的统一 `ChainHostReview`（经
/// [TxDetailsCard]），不再在 Dart UI 层手写 RLP / ABI 解析（T-032 / D-016）。
class KeystoneReviewPage extends StatefulWidget {
  final QrSignFlow flow;

  const KeystoneReviewPage({super.key, required this.flow});

  @override
  State<KeystoneReviewPage> createState() => _KeystoneReviewPageState();
}

class _KeystoneReviewPageState extends State<KeystoneReviewPage> {
  bool _navigating = false;

  @override
  void initState() {
    super.initState();
    widget.flow.addListener(_onFlowChanged);
    TxDetailsCard.loadChainNames().then((_) {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    widget.flow.removeListener(_onFlowChanged);
    super.dispose();
  }

  void _onFlowChanged() {
    if (!mounted) return;
    setState(() {});
    if (widget.flow.phase == QrSignPhase.signature && !_navigating) {
      _navigating = true;
      Navigator.of(context).pushReplacement(
        MaterialPageRoute<void>(
          builder: (_) => KeystoneSignaturePage(flow: widget.flow),
        ),
      );
    }
  }

  void _reject() {
    widget.flow.reject();
    Navigator.of(context).pop();
  }

  void _retry() {
    widget.flow.start();
    Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final c = isDark ? ColorTokens.dark : ColorTokens.light;
    final l10n = AppLocalizations.of(context)!;
    final request = widget.flow.request;
    final review = widget.flow.review;
    final parsedData = widget.flow.parsedData;
    final signing = widget.flow.phase == QrSignPhase.signing;
    final failed = widget.flow.phase == QrSignPhase.failed;
    final errorMessage = widget.flow.failure == QrSignFailure.timeout
        ? l10n.keystoneErrorTimeout
        : l10n.keystoneErrorSigning;

    return PopScope(
      canPop: !signing,
      onPopInvokedWithResult: (didPop, _) {
        if (didPop && widget.flow.phase == QrSignPhase.review) {
          widget.flow.reject();
        }
      },
      child: Scaffold(
        key: const Key('keystone-review-page'),
        backgroundColor: c.groupedBg,
        appBar: neoAppBar(
          c: c,
          darkBackground: c.groupedBg,
          automaticallyImplyLeading: false,
          title: Text(l10n.keystoneReviewTitle),
        ),
        body: request == null
            ? const SizedBox.shrink()
            : GridBackground(
                child: SafeArea(
                  child: Column(
                    children: [
                      Expanded(
                        child: ListView(
                          padding: const EdgeInsets.fromLTRB(20, 12, 20, 16),
                          children: [
                            _DetailBlock(
                              c: c,
                              children: [
                                _Row(
                                  label: l10n.keystoneReviewDataType,
                                  value: _dataTypeLabel(l10n, request.dataType),
                                  c: c,
                                ),
                                _Row(
                                  label: l10n.keystoneReviewOrigin,
                                  value: request.origin ?? '—',
                                  c: c,
                                  emphasize: true,
                                ),
                                _Row(
                                  label: l10n.keystoneReviewPath,
                                  value: review?.path.isNotEmpty == true
                                      ? review!.path
                                      : request.path,
                                  c: c,
                                  mono: true,
                                ),
                                _Row(
                                  label: l10n.keystoneReviewAddress,
                                  value: review?.address.isNotEmpty == true
                                      ? review!.address
                                      : (request.address ?? '—'),
                                  c: c,
                                  mono: true,
                                  emphasize: true,
                                ),
                                _Row(
                                  label: l10n.keystoneReviewDataHash,
                                  value: request.signingHashHex,
                                  c: c,
                                  mono: true,
                                ),
                                _Row(
                                  label: l10n.keystoneReviewDataSize,
                                  value: '${request.signDataBytes} B',
                                  c: c,
                                ),
                              ],
                            ),
                            const SizedBox(height: 12),
                            TxDetailsCard(
                              key: const Key('keystone-review-tx-details'),
                              reviewDocument: review?.reviewDocument,
                              parsedData: parsedData,
                              payloadHex: review?.payloadHex.isNotEmpty == true
                                  ? review!.payloadHex
                                  : request.signDataHex,
                              c: c,
                              neo: c.neobrutalism,
                            ),
                            const SizedBox(height: 12),
                            Container(
                              padding: const EdgeInsets.all(12),
                              decoration: BoxDecoration(
                                color: c.error.withAlpha(
                                  c.neobrutalism ? 20 : 24,
                                ),
                                borderRadius: BorderRadius.circular(
                                  c.neobrutalism ? Neo.radius : 12,
                                ),
                                border: Border.all(
                                  color: c.neobrutalism
                                      ? c.neoEdge
                                      : c.error.withAlpha(80),
                                  width: c.neobrutalism ? Neo.edge : 1,
                                ),
                              ),
                              child: Row(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  if (c.neobrutalism) ...[
                                    Icon(
                                      Icons.warning_amber_rounded,
                                      size: 18,
                                      color: c.error,
                                    ),
                                    const SizedBox(width: 8),
                                  ],
                                  Expanded(
                                    child: Text(
                                      l10n.keystoneReviewWarning,
                                      style: TextStyle(
                                        color: c.text,
                                        fontSize: 12,
                                        height: 1.4,
                                      ),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            if (failed) ...[
                              const SizedBox(height: 12),
                              Text(
                                errorMessage,
                                key: const Key('keystone-review-error'),
                                style: TextStyle(color: c.error, fontSize: 13),
                              ),
                              if (widget.flow.errorDetail != null)
                                Text(
                                  widget.flow.errorDetail!,
                                  style: TextStyle(
                                    color: c.text.withAlpha(130),
                                    fontSize: 11,
                                  ),
                                ),
                            ],
                          ],
                        ),
                      ),
                      Padding(
                        padding: const EdgeInsets.fromLTRB(20, 4, 20, 20),
                        child: Row(
                          children: [
                            Expanded(
                              child: AdaptiveActionButton(
                                key: const Key('keystone-review-reject'),
                                label: l10n.keystoneReject,
                                quiet: true,
                                legacyOutlineColor: c.error,
                                onTap: signing ? null : _reject,
                              ),
                            ),
                            const SizedBox(width: 12),
                            Expanded(
                              child: AdaptiveActionButton(
                                key: const Key('keystone-review-approve'),
                                label: failed
                                    ? l10n.keystoneRetry
                                    : l10n.keystoneApprove,
                                loading: signing,
                                onTap: failed ? _retry : widget.flow.approve,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
      ),
    );
  }
}

/// Detail rows as one block: a neo card in light mode, bare rows in dark.
class _DetailBlock extends StatelessWidget {
  final ColorTokens c;
  final List<Widget> children;

  const _DetailBlock({required this.c, required this.children});

  @override
  Widget build(BuildContext context) {
    if (!c.neobrutalism) return Column(children: children);
    return NeoCard(
      padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
      child: Column(children: children),
    );
  }
}

class _Row extends StatelessWidget {
  final String label;
  final String value;
  final ColorTokens c;
  final bool mono;
  final bool emphasize;
  const _Row({
    required this.label,
    required this.value,
    required this.c,
    this.mono = false,
    this.emphasize = false,
  });

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            label,
            style: TextStyle(
              color: c.mutedText(120),
              fontSize: 11,
              fontWeight: c.neobrutalism ? FontWeight.w600 : null,
            ),
          ),
          const SizedBox(height: 2),
          SelectableText(
            value,
            style: TextStyle(
              color: c.text,
              fontSize: emphasize ? 14 : 13,
              fontWeight: emphasize ? FontWeight.w600 : FontWeight.w400,
              fontFamily: mono ? 'monospace' : null,
              height: 1.35,
            ),
          ),
        ],
      ),
    );
  }
}
