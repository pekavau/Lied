import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/app.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/library/library_controller.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_lied.dart';
import 'fake_pdf.dart';

void main() {
  late FakeLied lied;
  late Device device;
  late FakePdf pdf;
  late LibraryController controller;
  late List<bool> awake;

  setUp(() async {
    lied = FakeLied()..appPasswords['Lied app'] = 'lied_secret';
    lied.parts = [
      FakePart(1, files: {101: 'one|two'}),
      FakePart(2, files: {102: 'three'}),
      FakePart(3, files: {103: 'four'}),
    ];
    pdf = FakePdf();
    awake = [];
    device = memoryDevice(keepAwake: (on) async => awake.add(on));
    await device.login.write(
      Login(
        server: Uri.parse(lied.address),
        username: 'anna',
        appPassword: 'lied_secret',
      ),
    );
  });

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 20; i++) {
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Future<void> start(WidgetTester tester) async {
    controller = LibraryController(device, client: lied.client);
    await tester.pumpWidget(LiedApp(controller: controller, pdf: pdf));
    await settle(tester);
  }

  /// Ends the app as the system would, and with it the timer for the next sync.
  Future<void> stop(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox());
    await settle(tester);
  }

  Future<void> startAndOpen(WidgetTester tester) async {
    await start(tester);
    await tester.tap(find.text('Marschbuch'));
    await settle(tester);
  }

  Future<void> swipe(WidgetTester tester, {bool back = false}) async {
    await tester.fling(
      find.byType(PageView),
      Offset(back ? 400 : -400, 0),
      2000,
    );
    await settle(tester);
  }

  Finder page(int piece, int number) =>
      find.bySemanticsLabel('Marsch $piece, page $number');

  double announcement(WidgetTester tester) =>
      tester.widget<AnimatedOpacity>(find.byType(AnimatedOpacity)).opacity;

  testWidgets('swiping leads through the pages and on to the next piece', (
    tester,
  ) async {
    await startAndOpen(tester);
    expect(page(1, 1), findsOneWidget);
    await swipe(tester);
    expect(page(1, 2), findsOneWidget);
    await swipe(tester);
    expect(page(2, 1), findsOneWidget);
    await swipe(tester, back: true);
    expect(page(1, 2), findsOneWidget);
    await stop(tester);
  });

  testWidgets('the next pages are drawn before they are needed', (
    tester,
  ) async {
    await startAndOpen(tester);
    expect(pdf.drawn, ['one', 'two', 'three', 'four']);
    await stop(tester);
    expect(pdf.closed, pdf.opened);
  });

  testWidgets('a tap at the edge does nothing, one in the middle leaves', (
    tester,
  ) async {
    await startAndOpen(tester);
    for (final x in [20.0, 780.0]) {
      await tester.tapAt(Offset(x, 300));
      await settle(tester);
      expect(page(1, 1), findsOneWidget);
    }
    await tester.tapAt(const Offset(400, 300));
    await settle(tester);
    expect(find.byType(PageView), findsNothing);
    expect(find.text('Marschbuch'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('another piece is announced briefly, another page is not', (
    tester,
  ) async {
    await startAndOpen(tester);
    await tester.pump(const Duration(seconds: 2));
    expect(announcement(tester), 0);

    await swipe(tester);
    expect(announcement(tester), 0);
    await tester.fling(find.byType(PageView), const Offset(-400, 0), 2000);
    await tester.pump(const Duration(milliseconds: 100));
    await tester.pump(const Duration(milliseconds: 500));
    expect(announcement(tester), 1);
    expect(find.text('2  Marsch 2'), findsOneWidget);
    await tester.pump(const Duration(seconds: 2));
    expect(announcement(tester), 0);
    await stop(tester);
  });

  testWidgets('with several collections the name of this one is said', (
    tester,
  ) async {
    lied.parts.add(
      FakePart(9, collection: 2, position: 1, files: {109: 'nine'}),
    );
    await startAndOpen(tester);
    expect(find.text('Marschbuch  1  Marsch 1'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a place without music says why', (tester) async {
    lied.parts = [
      FakePart(1),
      FakePart(2, files: {102: null}),
      FakePart(3, files: {103: 'broken'}),
      FakePart(6, position: 6, type: 'program', files: {106: 'six'}),
    ];
    await startAndOpen(tester);
    expect(find.text('No PDF for this piece'), findsOneWidget);
    expect(find.text('1  Marsch 1'), findsWidgets);
    await swipe(tester);
    expect(find.text('The PDF has not arrived yet'), findsOneWidget);
    await swipe(tester);
    expect(find.text('This PDF cannot be shown'), findsOneWidget);
    await swipe(tester);
    expect(find.text('No part for you'), findsOneWidget);
    expect(find.text('4–5'), findsOneWidget);
    await swipe(tester);
    expect(page(6, 1), findsOneWidget);
    await stop(tester);
  });

  testWidgets('two parts are switched, and the choice is remembered', (
    tester,
  ) async {
    lied.parts = [
      FakePart(1, position: 1, files: {101: 'one|two'}),
      FakePart(8, item: 1, position: 1, files: {108: 'eight'}),
      FakePart(2, position: 2, files: {102: 'three'}),
    ];
    await startAndOpen(tester);
    await swipe(tester);
    expect(page(1, 2), findsOneWidget);
    await tester.tap(find.text('Stimme 1'));
    await settle(tester);
    expect(find.text('Stimme 8'), findsOneWidget);
    expect(page(1, 1), findsOneWidget);
    // One page now, and one place.
    await swipe(tester);
    expect(page(2, 1), findsOneWidget);
    expect(find.textContaining('Stimme'), findsNothing);
    await stop(tester);

    await start(tester);
    await swipe(tester, back: true);
    expect(find.text('Stimme 8'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('the screen stays on only while music is open', (tester) async {
    await startAndOpen(tester);
    expect(awake, [true]);
    await tester.tapAt(const Offset(400, 300));
    await settle(tester);
    expect(awake, [true, false]);
    await stop(tester);
  });

  testWidgets('starts again at the page that was open last, without a server', (
    tester,
  ) async {
    await startAndOpen(tester);
    await swipe(tester);
    await stop(tester);

    lied.reachable = false;
    await start(tester);
    expect(page(1, 2), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a collection left opens again where it was', (tester) async {
    await startAndOpen(tester);
    await swipe(tester);
    await swipe(tester);
    await tester.tapAt(const Offset(400, 300));
    await settle(tester);
    await stop(tester);

    await start(tester);
    await tester.tap(find.text('Marschbuch'));
    await settle(tester);
    expect(page(2, 1), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a sync leaves the player on the page', (tester) async {
    await startAndOpen(tester);
    await swipe(tester);
    await swipe(tester);
    expect(page(2, 1), findsOneWidget);

    // More pages before it, another file for it, and a new last piece.
    lied.parts[0].files = {201: 'a|b|c|d'};
    lied.parts[1].files = {202: 'new'};
    lied.parts.add(FakePart(4, files: {104: 'five'}));
    pdf.drawn.clear();
    await tester.runAsync(controller.sync);
    await settle(tester);
    expect(page(2, 1), findsOneWidget);
    expect(pdf.drawn, isNot(contains('new')));

    await swipe(tester, back: true);
    expect(page(1, 4), findsOneWidget);
    expect(pdf.drawn, contains('new'), reason: 'left, so it may change');
    await stop(tester);
  });

  Future<void> syncAgain(WidgetTester tester) async {
    await tester.runAsync(controller.sync);
    await settle(tester);
  }

  Future<void> leave(WidgetTester tester) async {
    await tester.tapAt(const Offset(400, 300));
    await settle(tester);
  }

  testWidgets('a collection taken away can be left, and is gone then', (
    tester,
  ) async {
    lied.parts.add(
      FakePart(9, collection: 2, position: 1, files: {109: 'nine'}),
    );
    await startAndOpen(tester);
    lied.parts.removeRange(0, 3);
    await syncAgain(tester);
    expect(page(1, 1), findsOneWidget);

    await leave(tester);
    expect(find.text('Marschbuch'), findsNothing);
    expect(find.text('Konzert'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a collection that was left is not held open', (tester) async {
    lied.parts.add(
      FakePart(9, collection: 2, position: 1, files: {109: 'nine'}),
    );
    await startAndOpen(tester);
    await leave(tester);
    expect(find.text('Marschbuch'), findsOneWidget);
    lied.parts.removeRange(0, 3);
    await syncAgain(tester);
    expect(find.text('Marschbuch'), findsNothing);
    await stop(tester);
  });

  testWidgets('the part on the stand stays when it is taken away', (
    tester,
  ) async {
    lied.parts = [
      FakePart(1, position: 1, files: {101: 'one|two'}),
      FakePart(8, item: 1, position: 1, files: {108: 'eight'}),
    ];
    await startAndOpen(tester);
    await swipe(tester);
    expect(page(1, 2), findsOneWidget);
    lied.parts.removeAt(0);
    await syncAgain(tester);
    expect(find.text('Stimme 1'), findsOneWidget);
    expect(page(1, 2), findsOneWidget);
    await stop(tester);
  });

  testWidgets('from a piece taken away the next one is still the next', (
    tester,
  ) async {
    await startAndOpen(tester);
    await swipe(tester);
    await swipe(tester);
    expect(page(2, 1), findsOneWidget);
    lied.parts.removeAt(1);
    await syncAgain(tester);
    expect(page(2, 1), findsOneWidget);
    await swipe(tester);
    expect(page(3, 1), findsOneWidget);
    await swipe(tester, back: true);
    await swipe(tester, back: true);
    expect(page(1, 2), findsOneWidget);
    await stop(tester);
  });

  testWidgets('files that cannot be shown do not hide a page between them', (
    tester,
  ) async {
    lied.parts = [
      FakePart(1, files: {101: 'broken', 102: 'good', 103: 'broken'}),
      FakePart(2, files: {104: 'next'}),
    ];
    await startAndOpen(tester);
    for (var i = 0; i < 3; i++) {
      await swipe(tester);
    }
    expect(page(2, 1), findsOneWidget);
    await swipe(tester, back: true);
    expect(find.text('This PDF cannot be shown'), findsOneWidget);
    await swipe(tester, back: true);
    expect(page(1, 2), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a page that could not be drawn gets another chance', (
    tester,
  ) async {
    addTearDown(tester.view.reset);
    await startAndOpen(tester);
    pdf.failing.add('one');
    tester.view.physicalSize = const Size(1800, 2400);
    await settle(tester);
    expect(page(1, 1), findsOneWidget, reason: 'the old image is still there');
    await stop(tester);

    await start(tester);
    expect(find.text('This PDF cannot be shown'), findsOneWidget);
    pdf.failing.clear();
    tester.view.physicalSize = const Size(2400, 1800);
    await settle(tester);
    expect(page(1, 1), findsOneWidget);
    await stop(tester);
  });

  testWidgets('the bars of the system come back, on old Android too', (
    tester,
  ) async {
    final modes = <String>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method.startsWith('SystemChrome.setEnabledSystemUI')) {
          modes.add('${call.method.split('.').last} ${call.arguments}');
        }
        return null;
      },
    );
    await startAndOpen(tester);
    modes.clear();
    await leave(tester);
    expect(modes, [
      'setEnabledSystemUIOverlays '
          '[SystemUiOverlay.top, SystemUiOverlay.bottom]',
      'setEnabledSystemUIMode SystemUiMode.edgeToEdge',
    ]);
    await stop(tester);
  });

  testWidgets('a rotation keeps the page and draws it again', (tester) async {
    addTearDown(tester.view.reset);
    await startAndOpen(tester);
    await swipe(tester);
    pdf.drawn.clear();
    tester.view.physicalSize = const Size(1800, 2400);
    await settle(tester);
    expect(page(1, 2), findsOneWidget);
    expect(pdf.drawn.first, 'two');
    await stop(tester);
  });

  testWidgets('a reading state nobody can read costs nothing', (tester) async {
    await device.reading.write('{"open": 7, "pages": []}');
    await startAndOpen(tester);
    expect(page(1, 1), findsOneWidget);
    await stop(tester);
  });
}
