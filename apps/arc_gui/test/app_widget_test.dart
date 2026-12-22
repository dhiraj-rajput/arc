import 'package:arc_gui/data/repositories/arc_repository.dart';
import 'package:arc_gui/data/services/fake_arc_backend.dart';
import 'package:arc_gui/main.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets(
    'renders adaptive desktop shell, navigates across screens, and meets WCAG a11y guidelines',
    (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        tester.view.physicalSize = const Size(1280, 800);
        tester.view.devicePixelRatio = 1.0;
        addTearDown(tester.view.reset);

        final repo = ArcRepository(backend: FakeArcBackend());
        await repo.refreshAll();

        await tester.pumpWidget(ArcGuiApp(repository: repo));
        await tester.pumpAndSettle();

        expect(find.text('Arc P2P Transfer'), findsOneWidget);
        expect(find.text('@local-A1B2'), findsOneWidget);
        await expectLater(tester, meetsGuideline(textContrastGuideline));
        await expectLater(tester, meetsGuideline(androidTapTargetGuideline));
        await expectLater(tester, meetsGuideline(iOSTapTargetGuideline));
        await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));

        // Navigate to Share screen and create a share ticket.
        await tester.tap(find.text('Share'));
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byKey(const Key('share_paths_field')),
          '/tmp/demo.txt',
        );
        await tester.tap(find.byKey(const Key('share_submit_btn')));
        await tester.pumpAndSettle();
        expect(find.textContaining('arc1_demo_'), findsOneWidget);
        await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));

        // Navigate to Receive screen and verify offers + approvals render.
        await tester.tap(find.text('Receive'));
        await tester.pumpAndSettle();
        expect(find.textContaining('@sam-7F3A'), findsOneWidget);
        expect(find.textContaining('appr-001'), findsOneWidget);
        await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));

        // Navigate to Transfers and open Waiting Room (Dino Dash + Snake).
        await tester.tap(find.text('Transfers'));
        await tester.pumpAndSettle();
        expect(find.textContaining('tr-demo-01'), findsOneWidget);
        await tester.tap(find.byKey(const Key('open_waiting_room_btn')));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 50));
        expect(find.text('Dino Dash'), findsOneWidget);
        expect(find.text('Snake'), findsOneWidget);

        // Navigate to Doctor and run loopback benchmark.
        await tester.tap(find.text('Doctor'));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('run_bench_btn')));
        await tester.pumpAndSettle();
        expect(find.textContaining('158.2 MB/s'), findsOneWidget);
        await expectLater(tester, meetsGuideline(textContrastGuideline));
        await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));
      } finally {
        semantics.dispose();
      }
    },
  );

  testWidgets(
    'compact mobile layout supports 2.0x text scale without overflow and meets a11y guidelines',
    (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        tester.view.physicalSize = const Size(390, 844);
        tester.view.devicePixelRatio = 1.0;
        tester.platformDispatcher.textScaleFactorTestValue = 2.0;
        addTearDown(() {
          tester.platformDispatcher.clearTextScaleFactorTestValue();
          tester.view.reset();
        });

        final repo = ArcRepository(backend: FakeArcBackend());
        await repo.refreshAll();

        await tester.pumpWidget(ArcGuiApp(repository: repo));
        await tester.pumpAndSettle();

        expect(find.byType(NavigationBar), findsOneWidget);
        await expectLater(tester, meetsGuideline(androidTapTargetGuideline));
        await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));
      } finally {
        semantics.dispose();
      }
    },
  );
}
