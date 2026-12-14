// Widget tests for [TxDetailsCard] — the shared decoded-transaction card used
// by both the sign-approval screen and the History expanded row.
//
// Regression: the card must render the Solana summary (To / Amount / Program /
// Type) and fall back to raw hex + size when the payload could not be decoded.

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:open_ledger_app/core/models/chain_host_review_mapper.dart';
import 'package:open_ledger_app/core/models/review_document.dart';
import 'package:open_ledger_app/generated/l10n/app_localizations.dart';
import 'package:open_ledger_app/ui/theme/color_tokens.dart';
import 'package:open_ledger_app/ui/widgets/common/highlighted_address_text.dart';
import 'package:open_ledger_app/ui/widgets/tx_details_card.dart';

Widget _app({
  Map<String, dynamic>? parsed,
  ReviewDocument? reviewDocument,
  String payloadHex = 'dead',
  Locale locale = const Locale('en'),
  bool neo = false,
}) {
  return MaterialApp(
    locale: locale,
    localizationsDelegates: AppLocalizations.localizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    home: Scaffold(
      body: SingleChildScrollView(
        child: TxDetailsCard(
          reviewDocument: reviewDocument,
          parsedData: parsed,
          payloadHex: payloadHex,
          c: neo ? ColorTokens.light : ColorTokens.dark,
          neo: neo,
        ),
      ),
    ),
  );
}

void main() {
  testWidgets('renders the Solana transfer summary', (tester) async {
    await tester.pumpWidget(_app(parsed: {
      'type': 'solana_tx',
      'chain': 'solana',
      'version': 'legacy',
      'feePayer': '7Z1b92qmpkuMxqXyYLZgbmTToxzq2jZ7J83oVZ12rPbY',
      'to': '7Z1b92qmpkuMxqXyYLZgbmTToxzq2jZ7J83oVZ12rPbY',
      'programId': '11111111111111111111111111111111',
      'action': 'transfer',
      'lamports': '10000',
      'instructionCount': 1,
    }));
    await tester.pumpAndSettle();

    expect(find.text('To'), findsOneWidget);
    expect(find.text('Amount'), findsOneWidget);
    expect(find.text('0.00001 SOL'), findsOneWidget);
    expect(find.text('Program'), findsOneWidget);
    expect(find.text('Type'), findsOneWidget);
    expect(find.text('legacy'), findsOneWidget);
  });

  testWidgets('renders the Safe v1.5.0 deployment summary', (tester) async {
    await tester.pumpWidget(_app(parsed: {
      'type': 'safe_deploy',
      'fields': [
        {
          'key': 'review.field.safe_version',
          'value': '1.5.0',
          'type': 'text',
        },
        {
          'key': 'review.field.safe_address',
          'value': '0xb40A87da44B6dE909a12Da8249C6ecDfab13244f',
          'type': 'address',
        },
        {
          'key': 'review.field.safe_factory',
          'value': '0x14F2982D601c9458F93bd70B218933A6f8165e7b',
          'type': 'address',
        },
        {
          'key': 'review.field.safe_singleton',
          'value': '0xFf51A5898e281Db6DfC7855790607438dF2ca44b',
          'type': 'address',
        },
        {
          'key': 'review.field.safe_threshold',
          'value': '2 / 2',
          'type': 'text',
        },
        {
          'key': 'review.field.safe_owner',
          'value': '0x1111111111111111111111111111111111111111',
          'type': 'address',
        },
        {
          'key': 'review.field.safe_owner',
          'value': '0x2222222222222222222222222222222222222222',
          'type': 'address',
        },
      ],
      'messageHex': 'dead',
    }));
    await tester.pumpAndSettle();

    expect(find.text('Safe Deployment'), findsOneWidget);
    expect(find.text('Safe version'), findsOneWidget);
    expect(find.text('Safe address'), findsOneWidget);
    expect(find.text('1.5.0'), findsOneWidget);
    expect(find.text('Factory'), findsOneWidget);
    expect(find.text('Singleton'), findsOneWidget);
    expect(find.text('Threshold'), findsOneWidget);
    expect(find.text('2 / 2'), findsOneWidget);
    expect(find.text('Owner #1'), findsOneWidget);
    expect(find.text('Owner #2'), findsOneWidget);
  });

  testWidgets('falls back to raw hex + size when nothing was decoded',
      (tester) async {
    await tester.pumpWidget(_app(parsed: null, payloadHex: 'abcd'));
    await tester.pumpAndSettle();

    expect(find.text('Data hex'), findsOneWidget);
    expect(find.text('0xabcd'), findsOneWidget);
    expect(find.text('Data size'), findsOneWidget);
    expect(find.text('2 bytes'), findsOneWidget);
  });

  testWidgets('renders a decoded ERC-20 approve with its warning banner',
      (tester) async {
    // 卡片 Column 不可滚动，eth_tx 全字段 + uint 调节行超过默认视口高度。
    tester.view.physicalSize = const Size(800, 1400);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(parsed: {
      'type': 'eth_tx',
      'to': '0x7777777777777777777777777777777777777777',
      'value': '0',
      'gas': '60000',
      'gasPrice': '2000000000',
      'nonce': '3',
      'data': '0x095ea7b3d41b2ee02a0a0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b',
      'action': {
        'method': 'approve',
        'params': [
          {
            'name': 'spender',
            'type': 'address',
            'value': '0x9999999999999999999999999999999999999999',
          },
          {'name': 'amount', 'type': 'uint256', 'value': '1000000000000000000'},
        ],
      },
      'riskLines': [
        '[WARNING] Unlimited approval — the spender can move the full token balance',
      ],
    }));
    await tester.pumpAndSettle();

    expect(find.text('Decoded Action'), findsOneWidget);
    expect(find.text('Method'), findsOneWidget);
    expect(find.text('approve'), findsOneWidget);
    expect(find.text('Spender'), findsOneWidget);
    expect(find.text('Amount'), findsOneWidget);
    expect(find.textContaining('Unlimited approval'), findsOneWidget);
  });

  testWidgets('renders the delegatecall banner as high risk', (tester) async {
    await tester.pumpWidget(_app(parsed: {
      'type': 'eth_tx',
      'to': '0x446AdB4C426dEf95b4d1b3C2b0Efac61b0F4DcA9',
      'value': '0',
      'gas': '500000',
      'gasPrice': '2000000000',
      'nonce': '0',
      'data': '0x6a761202',
      'riskLines': [
        '[HIGH RISK] DelegateCall — the target contract can act as this wallet',
      ],
    }));
    await tester.pumpAndSettle();

    expect(find.textContaining('DelegateCall'), findsOneWidget);
  });

  group('structured ReviewDocument rendering (T-033)', () {
    final fullDocumentJson = <String, dynamic>{
      'operation': 'transaction',
      'network': {'name': 'Bitcoin', 'chain_id': null},
      'account': 'bc1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh',
      'parse_status': 'partial',
      'sections': [
        {
          'title_key': 'review.section.bitcoin',
          'fields': [
            {
              'label_key': 'review.field.output_address',
              'value': {
                'type': 'address',
                'value': 'bc1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh',
                'network': 'Bitcoin',
                'role': 'recipient',
              },
            },
            {
              'label_key': 'review.field.output_amount',
              'value': {
                'type': 'amount',
                'raw': '1234567890123456789012345',
                'decimals': 8,
                'asset': 'sat',
                'ticker': 'BTC',
              },
            },
            {
              'label_key': 'review.field.fee',
              'value': {
                'type': 'fee',
                'kind': 'upper_bound',
                'raw': '15000',
                'decimals': 8,
                'asset': 'BTC',
              },
            },
            {
              'label_key': 'review.field.rbf',
              'value': {'type': 'boolean', 'value': true},
            },
            {
              'label_key': 'review.field.data',
              'value': {
                'type': 'bytes',
                'value': List.filled(40, 'ab').join(),
              },
            },
            {
              'label_key': 'review.field.param',
              'value': {
                'type': 'structured',
                'entries': [
                  {
                    'label_key': 'review.field.nonce',
                    'value': {'type': 'text', 'value': '7'},
                  },
                ],
              },
            },
          ],
        },
      ],
      'risks': [
        {
          'code': 'eth.delegatecall',
          'severity': 'critical',
          'source': 'module',
        },
        {
          'code': 'eth.unlimited_approval',
          'severity': 'warning',
          'source': 'module',
        },
        {
          'code': 'bitcoin.psbt',
          'severity': 'info',
          'source': 'module',
        },
      ],
    };

    testWidgets(
      'renders address highlight, BigInt decimals, fee kind, parse status, and risk badges in EN',
      (tester) async {
        final doc = ReviewDocument.fromJson(fullDocumentJson);
        await tester.pumpWidget(_app(reviewDocument: doc));
        await tester.pumpAndSettle();

        expect(find.byKey(const ValueKey('review-document-view')), findsOneWidget);
        expect(
          find.byKey(const ValueKey('review-parse-status-partial')),
          findsOneWidget,
        );
        expect(find.textContaining('Partially parsed'), findsOneWidget);

        // Distinct Critical / Warning / Info risk badges.
        expect(find.text('HIGH RISK'), findsOneWidget);
        expect(find.text('WARNING'), findsOneWidget);
        expect(find.text('INFO'), findsOneWidget);
        expect(find.textContaining('DelegateCall'), findsOneWidget);
        expect(find.textContaining('Unlimited approval'), findsOneWidget);
        expect(find.textContaining('PSBT signing'), findsOneWidget);

        // Address uses HighlightedAddressText.
        expect(find.byType(HighlightedAddressText), findsOneWidget);
        expect(find.text('Output address'), findsOneWidget);

        // Exact BigInt decimal formatting (exceeds double precision).
        expect(find.text('12345678901234567.89012345 BTC'), findsOneWidget);

        // Fee upper bound never rendered as a fixed fee.
        expect(find.text('Max 0.00015 BTC'), findsOneWidget);

        // Boolean + nested structured field.
        expect(find.text('RBF'), findsOneWidget);
        expect(find.text('Yes'), findsOneWidget);
        expect(find.text('Nonce'), findsOneWidget);
        expect(find.text('7'), findsOneWidget);

        // Collapsible bytes toggle.
        final toggleFinder =
            find.byKey(const ValueKey('review-bytes-toggle-0:4:review.field.data'));
        expect(toggleFinder, findsOneWidget);
        expect(find.textContaining('40'), findsWidgets);
        await tester.ensureVisible(toggleFinder);
        await tester.tap(toggleFinder);
        await tester.pumpAndSettle();
        expect(find.text('Show less'), findsOneWidget);
      },
    );

    testWidgets(
      'localizes title_key, label_key, risk codes, parse_status, and fee kind in ZH',
      (tester) async {
        await tester.pumpWidget(_app(
          parsed: {
            'type': ChainHostReviewMapper.reviewDocumentType,
            'document': fullDocumentJson,
          },
          locale: const Locale('zh'),
          neo: true,
        ));
        await tester.pumpAndSettle();

        expect(find.text('比特币交易'), findsOneWidget);
        expect(find.text('输出地址'), findsOneWidget);
        expect(find.text('输出金额'), findsOneWidget);
        expect(find.text('手续费'), findsOneWidget);
        expect(find.text('上限 0.00015 BTC'), findsOneWidget);
        expect(find.text('是'), findsOneWidget);
        expect(find.text('高风险'), findsOneWidget);
        expect(find.text('警告'), findsOneWidget);
        expect(find.text('提示'), findsOneWidget);
        expect(find.textContaining('部分解析'), findsOneWidget);
        expect(find.textContaining('无限授权'), findsOneWidget);
      },
    );

    testWidgets(
      'gracefully falls back for unknown future wasm keys and opaque parse_status',
      (tester) async {
        final futureDoc = ReviewDocument.fromJson(const {
          'operation': 'transaction',
          'parse_status': 'opaque',
          'sections': [
            {
              'title_key': 'review.section.future_cosmos',
              'fields': [
                {
                  'label_key': 'review.field.validator_memo',
                  'value': {'type': 'text', 'value': 'stake-1'},
                },
              ],
            },
          ],
          'risks': [
            {
              'code': 'cosmos.custom_authz',
              'severity': 'warning',
              'source': 'module',
            },
          ],
        });

        await tester.pumpWidget(_app(reviewDocument: futureDoc));
        await tester.pumpAndSettle();

        expect(
          find.byKey(const ValueKey('review-parse-status-opaque')),
          findsOneWidget,
        );
        expect(find.text('Future cosmos'), findsOneWidget);
        expect(find.text('Validator memo'), findsOneWidget);
        expect(find.text('stake-1'), findsOneWidget);
        expect(find.text('Cosmos custom authz'), findsOneWidget);
      },
    );
  });
}
