import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/app.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/finding/number_pad.dart';
import 'package:lied_app/src/library/library_controller.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_lied.dart';
import 'fake_pdf.dart';

void main() {
  late FakeLied lied;
  late Device device;
  late List<bool> awake;

  setUp(() async {
    lied = FakeLied()..appPasswords['Lied app'] = 'lied_secret';
    lied.parts = [
      FakePart(1, files: {101: 'a'}, title: 'Schönes Prag'),
      FakePart(2, label: '12', files: {102: 'b'}, title: 'Mein Heimatland'),
      FakePart(3, label: '12a', files: {103: 'c'}, title: 'Alte Kameraden'),
    ];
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

  final concert = [
    FakePart(
      8,
      collection: 2,
      type: 'program',
      position: 1,
      label: '1',
      files: {108: 'd'},
      title: 'Ouvertüre',
    ),
    FakePart(
      9,
      collection: 2,
      type: 'program',
      position: 2,
      label: '2',
      files: {109: 'e'},
      title: 'Prager Polka',
    ),
  ];

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 20; i++) {
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Future<void> start(WidgetTester tester) async {
    await tester.pumpWidget(
      LiedApp(
        controller: LibraryController(device, client: lied.client),
        pdf: FakePdf(),
      ),
    );
    await settle(tester);
  }

  Future<void> stop(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox());
    await settle(tester);
  }

  Future<void> tap(WidgetTester tester, Finder what) async {
    await tester.tap(what);
    await settle(tester);
  }

  Future<void> type(WidgetTester tester, String digits) async {
    for (final digit in digits.split('')) {
      await tester.tap(find.widgetWithText(FilledButton, digit));
      await tester.pump();
    }
  }

  Finder music(String title) => find.bySemanticsLabel('$title, page 1');

  testWidgets('one collection opens on its number pad', (tester) async {
    await start(tester);
    expect(find.byType(NumberPad), findsOneWidget);
    expect(find.textContaining('Last updated'), findsOneWidget);
    await type(tester, '12');
    expect(find.text('Open 12  Mein Heimatland'), findsOneWidget);
    await tap(tester, find.text('Open 12a  Alte Kameraden'));
    expect(music('Alte Kameraden'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a number that is not here says so, a begun one does not', (
    tester,
  ) async {
    lied.parts.removeAt(0);
    await start(tester);
    const missing = 'No part for you, or no such number';
    await type(tester, '1');
    expect(find.text(missing), findsNothing);
    await type(tester, '3');
    expect(find.text(missing), findsOneWidget);
    await tester.tap(find.byIcon(Icons.backspace_outlined));
    await type(tester, '2');
    expect(find.text('Open 12  Mein Heimatland'), findsOneWidget);
    await tester.tap(find.byIcon(Icons.clear));
    await tester.pump();
    expect(find.text('Which number?'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('one program opens on its list', (tester) async {
    lied.parts = [...concert];
    await start(tester);
    expect(find.byType(NumberPad), findsNothing);
    await tap(tester, find.text('Prager Polka'));
    expect(music('Prager Polka'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a program opens its first piece, a book its number pad', (
    tester,
  ) async {
    lied.parts.addAll(concert);
    await start(tester);
    await tap(tester, find.text('Konzert'));
    expect(music('Ouvertüre'), findsOneWidget);

    // On to the march book without leaving the music.
    await tester.tapAt(const Offset(400, 300));
    await settle(tester);
    await tap(tester, find.text('List'));
    await tap(tester, find.text('Marschbuch'));
    expect(find.byType(NumberPad), findsOneWidget);
    await type(tester, '12');
    await tap(tester, find.text('Open 12  Mein Heimatland'));
    expect(music('Mein Heimatland'), findsOneWidget);
    expect(awake.last, isTrue);
    await stop(tester);
    expect(awake.last, isFalse);
  });

  testWidgets('the search goes through all collections', (tester) async {
    lied.parts.addAll(concert);
    await start(tester);
    await tap(tester, find.text('Marschbuch'));
    await tap(tester, find.text('List'));
    expect(find.text('Schönes Prag'), findsOneWidget);
    expect(find.text('Prager Polka'), findsNothing);

    await tester.enterText(find.byType(TextField), 'prag');
    await tester.pump();
    expect(find.text('Schönes Prag'), findsOneWidget);
    expect(find.text('Alte Kameraden'), findsNothing);
    await tap(tester, find.text('Prager Polka'));
    expect(music('Prager Polka'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('there is room for results beside the keyboard', (tester) async {
    addTearDown(tester.view.reset);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(780, 360);
    await start(tester);
    await tap(tester, find.text('List'));
    await tester.tap(find.byType(TextField));
    tester.view.viewInsets = const FakeViewPadding(bottom: 210);
    await settle(tester);
    // The keyboard writes to the same field as before.
    tester.testTextInput.enterText('prag');
    await settle(tester);
    expect(tester.getRect(find.text('Schönes Prag')).bottom, lessThan(150));
    await tap(tester, find.text('Schönes Prag'));
    expect(music('Schönes Prag'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a search without a result says so', (tester) async {
    await start(tester);
    await tap(tester, find.text('List'));
    await tester.enterText(find.byType(TextField), 'walzer');
    await tester.pump();
    expect(find.text('Nothing found'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('collections are grouped by band', (tester) async {
    lied.parts.add(
      FakePart(7, collection: 3, band: 2, position: 1, files: {107: 'f'}),
    );
    await start(tester);
    double y(String text) => tester.getTopLeft(find.text(text)).dy;
    expect(y('Musikverein'), lessThan(y('Marschbuch')));
    expect(y('Marschbuch'), lessThan(y('Bigband')));
    expect(y('Bigband'), lessThan(y('Konzert')));
    await stop(tester);
  });

  testWidgets('a refused login can be renewed from the number pad', (
    tester,
  ) async {
    await start(tester);
    await stop(tester);
    lied
      ..expireTokens()
      ..appPasswords.clear();
    await start(tester);
    await tap(tester, find.text('Log in'));
    expect(find.text('Connect to your band'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('all keys fit on a phone, in both orientations', (tester) async {
    addTearDown(tester.view.reset);
    tester.view.devicePixelRatio = 1;
    for (final size in const [Size(360, 640), Size(640, 330)]) {
      tester.view.physicalSize = size;
      await start(tester);
      await type(tester, '12');
      for (var n = 0; n < 10; n++) {
        final key = tester.getSize(find.widgetWithText(FilledButton, '$n'));
        expect(key.shortestSide, greaterThanOrEqualTo(40), reason: '$n $size');
      }
      await stop(tester);
    }
  });

  testWidgets('follows light and dark, but paper stays white', (tester) async {
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    await start(tester);
    Brightness at(Finder where) => Theme.of(tester.element(where)).brightness;
    expect(at(find.byType(NumberPad)), Brightness.dark);
    await type(tester, '1');
    await tap(tester, find.text('Open 1  Schönes Prag'));
    expect(at(find.byType(PageView)), Brightness.light);
    await stop(tester);
  });
}
