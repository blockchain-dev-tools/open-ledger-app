import '../../core/models/review_document.dart';
import '../../generated/l10n/app_localizations.dart';

/// Maps structured [ReviewDocument] keys (`title_key`, `label_key`, `risk.code`,
/// `parse_status`, `fee.kind`) to [AppLocalizations] strings (EN + ZH).
///
/// Unknown future keys (e.g. from a newly-loaded `.wasm` chain module) fall
/// back gracefully to a human-readable label derived from the key suffix so new
/// chains render cleanly without requiring a Flutter UI release first.
abstract final class ReviewLocalizer {
  /// Localized section heading for a `review.section.*` key.
  static String sectionTitle(AppLocalizations l10n, String titleKey) {
    return switch (titleKey) {
      'review.section.address' => l10n.reviewSectionAddress,
      'review.section.transaction' => l10n.reviewSectionTransaction,
      'review.section.safe_deploy' => l10n.safeDeployment,
      'review.section.safe_tx' => l10n.reviewSectionSafeTx,
      'review.section.eip712' => l10n.eip712TypedData,
      'review.section.message' => l10n.reviewSectionMessage,
      'review.section.bitcoin' => l10n.reviewSectionBitcoin,
      'review.section.solana' => l10n.reviewSectionSolana,
      'review.section.sui' => l10n.reviewSectionSui,
      'review.section.tron' => l10n.reviewSectionTron,
      'review.section.near' => l10n.reviewSectionNear,
      'review.section.ton' => l10n.reviewSectionTon,
      _ => _fallbackKeyLabel(titleKey, stripPrefix: 'review.section.'),
    };
  }

  /// Localized field label for a `review.field.*` key.
  static String fieldLabel(AppLocalizations l10n, String labelKey) {
    // Dynamic EIP-712 typed-data member keys: `review.field.eip712.<name>`.
    const eip712Prefix = 'review.field.eip712.';
    if (labelKey.startsWith(eip712Prefix)) {
      return _humanizeIdentifier(labelKey.substring(eip712Prefix.length));
    }

    return switch (labelKey) {
      // Common / Ethereum
      'review.field.address' => l10n.reviewFieldAddress,
      'review.field.to' => l10n.to,
      'review.field.value' => l10n.value,
      'review.field.gas' => l10n.gasLimit,
      'review.field.gas_price' => l10n.gasPrice,
      'review.field.nonce' => l10n.nonce,
      'review.field.data' => l10n.reviewFieldData,
      'review.field.domain_hash' => l10n.domainHash,
      'review.field.struct_hash' => l10n.structHash,
      'review.field.message' => l10n.reviewFieldMessage,
      'review.field.message_hex' => l10n.reviewFieldMessageHex,
      'review.field.hash' => l10n.reviewFieldHash,
      'review.field.primary_type' => l10n.reviewFieldPrimaryType,
      'review.field.domain_name' => l10n.reviewFieldDomainName,
      'review.field.verifying_contract' => l10n.reviewFieldVerifyingContract,

      // Ethereum Safe deploy / Safe tx / ERC-20 / inner calls
      'review.field.safe_version' => l10n.safeVersion,
      'review.field.safe_address' => l10n.safeAddress,
      'review.field.safe_factory' => l10n.safeFactory,
      'review.field.safe_singleton' => l10n.safeSingleton,
      'review.field.safe_threshold' => l10n.safeThreshold,
      'review.field.safe_owner' => l10n.safeOwner,
      'review.field.safe_fallback_handler' => l10n.safeFallbackHandler,
      'review.field.safe_salt_nonce' => l10n.safeSaltNonce,
      'review.field.safe_to' => l10n.reviewFieldSafeTo,
      'review.field.safe_value' => l10n.value,
      'review.field.safe_operation' => l10n.reviewFieldSafeOperation,
      'review.field.safe_gas_price' => l10n.reviewFieldSafeGasPrice,
      'review.field.safe_gas_token' => l10n.reviewFieldSafeGasToken,
      'review.field.safe_refund_receiver' => l10n.reviewFieldSafeRefundReceiver,
      'review.field.method' => l10n.methodLabel,
      'review.field.token_recipient' => l10n.reviewFieldTokenRecipient,
      'review.field.token_amount' => l10n.reviewFieldTokenAmount,
      'review.field.owner_from' => l10n.reviewFieldOwnerFrom,
      'review.field.spender' => l10n.spender,
      'review.field.deadline' => l10n.reviewFieldDeadline,
      'review.field.inner_method' => l10n.reviewFieldInnerMethod,
      'review.field.inner_token_recipient' => l10n.reviewFieldInnerTokenRecipient,
      'review.field.inner_token_amount' => l10n.reviewFieldInnerTokenAmount,
      'review.field.inner_owner_from' => l10n.reviewFieldInnerOwnerFrom,
      'review.field.inner_spender' => l10n.reviewFieldInnerSpender,

      // Bitcoin
      'review.field.tx_version' => l10n.reviewFieldTxVersion,
      'review.field.inputs' => l10n.reviewFieldInputs,
      'review.field.input_total' => l10n.reviewFieldInputTotal,
      'review.field.outputs' => l10n.reviewFieldOutputs,
      'review.field.output_total' => l10n.reviewFieldOutputTotal,
      'review.field.fee' => l10n.reviewFieldFee,
      'review.field.fee_rate' => l10n.reviewFieldFeeRate,
      'review.field.rbf' => l10n.reviewFieldRbf,
      'review.field.locktime' => l10n.reviewFieldLocktime,
      'review.field.locktime_mode' => l10n.reviewFieldLocktimeMode,
      'review.field.wallet_policy' => l10n.reviewFieldWalletPolicy,
      'review.field.input_index' => l10n.reviewFieldInputIndex,
      'review.field.input_outpoint' => l10n.reviewFieldInputOutpoint,
      'review.field.input_amount' => l10n.reviewFieldInputAmount,
      'review.field.input_address' => l10n.reviewFieldInputAddress,
      'review.field.input_type' => l10n.reviewFieldInputType,
      'review.field.input_path' => l10n.reviewFieldInputPath,
      'review.field.input_sequence' => l10n.reviewFieldInputSequence,
      'review.field.input_sighash' => l10n.reviewFieldInputSighash,
      'review.field.input_owner' => l10n.reviewFieldInputOwner,
      'review.field.output_index' => l10n.reviewFieldOutputIndex,
      'review.field.output_address' => l10n.reviewFieldOutputAddress,
      'review.field.output_amount' => l10n.reviewFieldOutputAmount,
      'review.field.output_type' => l10n.reviewFieldOutputType,
      'review.field.output_change' => l10n.reviewFieldOutputChange,
      'review.field.output_path' => l10n.reviewFieldOutputPath,

      // Solana
      'review.field.message_size' => l10n.reviewFieldMessageSize,
      'review.field.amount' => l10n.amount,
      'review.field.program' => l10n.reviewFieldProgram,
      'review.field.version' => l10n.reviewFieldVersion,

      // Sui
      'review.field.asset' => l10n.reviewFieldAsset,
      'review.field.max_fee' => l10n.maxFee,
      'review.field.gas_payment' => l10n.reviewFieldGasPayment,

      // Tron
      'review.field.contract_index' => l10n.reviewFieldContractIndex,
      'review.field.contract_type' => l10n.reviewFieldContractType,
      'review.field.contract' => l10n.reviewFieldContract,
      'review.field.selector' => l10n.reviewFieldSelector,
      'review.field.permission' => l10n.reviewFieldPermission,
      'review.field.param' => l10n.reviewFieldParam,
      'review.field.fee_limit' => l10n.reviewFieldFeeLimit,

      _ => _fallbackKeyLabel(labelKey, stripPrefix: 'review.field.'),
    };
  }

  /// Localized risk severity badge text.
  static String riskSeverityLabel(
    AppLocalizations l10n,
    ReviewRiskSeverity severity,
  ) {
    return switch (severity) {
      ReviewRiskSeverity.critical => l10n.reviewRiskCritical,
      ReviewRiskSeverity.warning => l10n.reviewRiskWarning,
      ReviewRiskSeverity.info => l10n.reviewRiskInfo,
    };
  }

  /// Localized risk explanation for a `risk.code`.
  static String riskMessage(AppLocalizations l10n, String code) {
    return switch (code) {
      'eth.unlimited_approval' => l10n.reviewRiskEthUnlimitedApproval,
      'eth.delegatecall' => l10n.reviewRiskEthDelegatecall,
      'eth.safe_gas_refund' => l10n.reviewRiskEthSafeGasRefund,
      'eth.unknown_selector' => l10n.reviewRiskEthUnknownSelector,
      'eth.binary_message' => l10n.reviewRiskEthBinaryMessage,
      'bitcoin.psbt' => l10n.reviewRiskBitcoinPsbt,
      'solana.unparsed_message' => l10n.reviewRiskSolanaUnparsedMessage,
      'tron.unknown_contract_type' => l10n.reviewRiskTronUnknownContractType,
      'tron.unknown_selector' => l10n.reviewRiskTronUnknownSelector,
      'tron.critical_contract_type' => l10n.reviewRiskTronCriticalContractType,
      'tron.sign_by_hash' => l10n.reviewRiskTronSignByHash,
      _ => _humanizeIdentifier(code.replaceAll('.', ' ')),
    };
  }

  /// Localized parse-status banner text for `partial` or `opaque` documents.
  static String? parseStatusMessage(
    AppLocalizations l10n,
    ReviewParseStatus status,
  ) {
    return switch (status) {
      ReviewParseStatus.complete => null,
      ReviewParseStatus.partial => l10n.reviewParsePartial,
      ReviewParseStatus.opaque => l10n.reviewParseOpaque,
    };
  }

  /// Formats a [ReviewFeeValue] respecting [ReviewFeeKind] so upper bounds and
  /// estimates are never presented as exact fees (D-016 §7).
  static String formatFee(AppLocalizations l10n, ReviewFeeValue fee) {
    if (fee.kind == ReviewFeeKind.unknown || fee.raw == null || fee.raw!.isEmpty) {
      return l10n.reviewFeeUnknown;
    }
    final formatted = ReviewDocument.formatDecimalAmount(fee.raw!, fee.decimals);
    final withUnit = fee.asset.isEmpty ? formatted : '$formatted ${fee.asset}';
    return switch (fee.kind) {
      ReviewFeeKind.known => withUnit,
      ReviewFeeKind.upperBound => l10n.reviewFeeUpperBound(withUnit),
      ReviewFeeKind.estimated => l10n.reviewFeeEstimated(withUnit),
      ReviewFeeKind.unknown => l10n.reviewFeeUnknown,
    };
  }

  /// Formats a [ReviewAmountValue] using exact BigInt decimal formatting.
  static String formatAmount(ReviewAmountValue amount) {
    final formatted =
        ReviewDocument.formatDecimalAmount(amount.raw, amount.decimals);
    final unit = amount.displayUnit;
    return unit.isEmpty ? formatted : '$formatted $unit';
  }

  static String _fallbackKeyLabel(String key, {required String stripPrefix}) {
    final stripped =
        key.startsWith(stripPrefix) ? key.substring(stripPrefix.length) : key;
    return _humanizeIdentifier(stripped);
  }

  static String _humanizeIdentifier(String raw) {
    final spaced = raw.replaceAll('_', ' ').replaceAll('.', ' ').trim();
    if (spaced.isEmpty) return raw;
    return spaced[0].toUpperCase() + spaced.substring(1);
  }
}
