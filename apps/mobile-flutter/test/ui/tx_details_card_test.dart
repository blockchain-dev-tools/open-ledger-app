// Widget tests for [TxDetailsCard] — the shared decoded-transaction card used
// by both the sign-approval screen and the History expanded row.
//
// Regression: the card must render the Solana summary (To / Amount / Program /
// Type) and fall back to raw hex + size when the payload could not be decoded.

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:open_ledger_app/generated/l10n/app_localizations.dart';
import 'package:open_ledger_app/ui/theme/color_tokens.dart';
import 'package:open_ledger_app/ui/widgets/tx_details_card.dart';

Widget _app({Map<String, dynamic>? parsed, String payloadHex = 'dead'}) {
  return MaterialApp(
    localizationsDelegates: const [AppLocalizations.delegate],
    supportedLocales: AppLocalizations.supportedLocales,
    home: Scaffold(
      body: TxDetailsCard(
        parsedData: parsed,
        payloadHex: payloadHex,
        c: ColorTokens.dark,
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
}
