import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/app.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/finding/number_pad.dart';
import 'package:lied_app/src/library/library_controller.dart';
import 'package:lied_app/src/looks/theme.dart';
import 'package:lied_app/src/playing/playing_screen.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_lied.dart';
import 'fake_pdf.dart';

void main() {
  late FakeLied lied;
  late Device device;

  setUp(() async {
    lied = FakeLied()..appPasswords['Lied app'] = 'lied_secret';
    lied.colors[1] = '#1a5fb4';
    lied.parts = [
      FakePart(1, files: {101: 'a'}),
    ];
    device = memoryDevice();
    await device.login.write(
      Login(
        server: Uri.parse(lied.address),
        username: 'anna',
        appPassword: 'lied_secret',
      ),
    );
  });

  const blue = Color(0xff1a5fb4);
  const red = Color(0xff9c3b36);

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

  Future<void> choose(WidgetTester tester, String name) async {
    await tester.scrollUntilVisible(find.text(name), 100);
    await tap(tester, find.text(name));
  }

  ColorScheme colorsAt(WidgetTester tester, Finder what) =>
      Theme.of(tester.element(what)).colorScheme;

  Color keys(WidgetTester tester) =>
      colorsAt(tester, find.byType(NumberPad)).primary;

  testWidgets('has the colour of the band, also offline', (tester) async {
    await start(tester);
    expect(keys(tester), blue);
    await stop(tester);

    lied.reachable = false;
    await start(tester);
    expect(keys(tester), blue);
    await stop(tester);
  });

  testWidgets('a band that changes its colour changes the app', (tester) async {
    await start(tester);
    lied.colors.remove(1);
    await stop(tester);
    await start(tester);
    expect(keys(tester), liedColor);
    await stop(tester);
  });

  testWidgets('the musician chooses another colour and goes back', (
    tester,
  ) async {
    await start(tester);
    await tap(tester, find.byTooltip('Appearance'));
    await choose(tester, 'Red');
    expect(colorsAt(tester, find.text('Red')).primary, red);
    await stop(tester);

    await start(tester);
    expect(keys(tester), red, reason: 'kept on the device');
    await tap(tester, find.byTooltip('Appearance'));
    await choose(tester, "The band's color");
    await tap(tester, find.byType(BackButton));
    expect(keys(tester), blue);
    expect(find.byType(BackButton), findsNothing, reason: 'the first screen');
    expect(find.byTooltip('Appearance'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('the way to the colours stays after using it', (tester) async {
    lied.parts.add(FakePart(2, collection: 2, files: {102: 'b'}));
    await start(tester);
    for (final name in ['Red', 'Green']) {
      await tap(tester, find.byTooltip('Appearance'));
      await choose(tester, name);
      await tap(tester, find.byType(BackButton));
      expect(find.byTooltip('Appearance'), findsOneWidget, reason: name);
    }
    await stop(tester);
  });

  testWidgets('a library kept by an older version is read anew', (
    tester,
  ) async {
    await start(tester);
    await stop(tester);
    final kept =
        jsonDecode((await device.index.read())!) as Map<String, dynamic>;
    kept.remove('format');
    for (final part in kept['parts'] as List<dynamic>) {
      ((part as Map<String, dynamic>)['organization'] as Map<String, dynamic>)
          .remove('accentColor');
    }
    await device.index.write(jsonEncode(kept));
    final before = lied.downloads.length;

    await start(tester);
    expect(keys(tester), blue);
    expect(lied.downloads.length, before, reason: 'the music is there');
    await stop(tester);
  });

  testWidgets('light or dark follows the device until the musician chooses', (
    tester,
  ) async {
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);
    await start(tester);
    Brightness now() => colorsAt(tester, find.byType(NumberPad)).brightness;
    expect(now(), Brightness.dark);

    await tap(tester, find.byTooltip('Appearance'));
    await choose(tester, 'Light');
    await stop(tester);
    await start(tester);
    expect(now(), Brightness.light);
    expect(
      SystemChrome.latestStyle?.statusBarIconBrightness,
      Brightness.dark,
      reason: 'the clock must be readable, too',
    );

    await tap(tester, find.byTooltip('Appearance'));
    await choose(tester, 'Light or dark like the device');
    await tap(tester, find.byType(BackButton));
    expect(now(), Brightness.dark);
    await stop(tester);
  });

  testWidgets('with several bands, each has its own', (tester) async {
    lied.colors[2] = '#3c6b3f';
    lied.parts.add(
      FakePart(2, collection: 2, band: 2, files: {102: 'b'}, type: 'program'),
    );
    await start(tester);
    Color? heading(String band) =>
        tester.widget<Text>(find.text(band)).style?.color;
    expect(heading('Musikverein'), blue);
    expect(heading('Bigband'), const Color(0xff3c6b3f));

    await tap(tester, find.text('Marschbuch'));
    expect(keys(tester), blue);
    await tap(tester, find.byType(BackButton));
    await tap(tester, find.text('Konzert'));
    final music = find.descendant(
      of: find.byType(PlayingScreen),
      matching: find.byType(Scaffold),
    );
    expect(colorsAt(tester, music).primary, const Color(0xff3c6b3f));
    await stop(tester);
  });

  testWidgets('the music stays black on white', (tester) async {
    await device.looks.write('{"color":"#9c3b36","mode":"dark"}');
    lied.parts.single.files = {101: 'a'};
    await start(tester);
    await tester.tap(find.widgetWithText(FilledButton, '1'));
    await tester.pump();
    await tap(tester, find.textContaining('Marsch 1'));
    final music = tester.widget<Scaffold>(
      find.descendant(
        of: find.byType(PlayingScreen),
        matching: find.byType(Scaffold),
      ),
    );
    expect(music.backgroundColor, Colors.white);
    // No way to the colours over the music.
    await tester.tapAt(tester.getCenter(find.byType(PlayingScreen)));
    await settle(tester);
    expect(find.byType(NumberPad), findsOneWidget);
    expect(find.byTooltip('Appearance'), findsNothing);
    await stop(tester);
  });

  testWidgets('a broken file means no choice', (tester) async {
    for (final broken in ['x', '[]', '{"color":5}', '{"mode":"pink"}']) {
      await device.looks.write(broken);
      await start(tester);
      expect(keys(tester), blue, reason: broken);
      await stop(tester);
    }
  });
}
