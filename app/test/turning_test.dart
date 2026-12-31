import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/app.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/library/library_controller.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_lied.dart';
import 'fake_pdf.dart';

const _phone = Size(411, 890);
const _tablet = Size(800, 1280);

void main() {
  late FakeLied lied;
  late Device device;

  /// What the system was told, in this order; empty for "as the device".
  late List<List<String>> told;

  setUp(() {
    lied = FakeLied()..appPasswords['Lied app'] = 'lied_secret';
    lied.parts = [
      FakePart(1, files: {101: 'a'}),
      FakePart(2, collection: 2, files: {102: 'b'}),
    ];
    device = memoryDevice();
    told = [];
  });

  Future<void> logIn() => device.login.write(
    Login(
      server: Uri.parse(lied.address),
      username: 'anna',
      appPassword: 'lied_secret',
    ),
  );

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 20; i++) {
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  void displayOf(WidgetTester tester, Size size) {
    tester.view.display.devicePixelRatio = 2;
    tester.view.display.size = size * 2;
  }

  Future<void> start(WidgetTester tester, Size display) async {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'SystemChrome.setPreferredOrientations') {
          told.add((call.arguments as List<dynamic>).cast<String>());
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    displayOf(tester, display);
    addTearDown(tester.view.display.reset);
    addTearDown(tester.view.reset);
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

  const left = ['DeviceOrientation.landscapeLeft'];
  const right = ['DeviceOrientation.landscapeRight'];

  testWidgets('a phone stays in one landscape, from the login on', (
    tester,
  ) async {
    await start(tester, _phone);
    expect(find.text('Connect to your band'), findsOneWidget);
    expect(told, [left]);
    await stop(tester);
  });

  testWidgets('a tablet turns with the device', (tester) async {
    await start(tester, _tablet);
    expect(told, [isEmpty]);
    await stop(tester);
  });

  testWidgets('a phone that is unfolded turns, and folded it stays again', (
    tester,
  ) async {
    await start(tester, _phone);
    displayOf(tester, _tablet);
    await settle(tester);
    displayOf(tester, _phone);
    await settle(tester);
    expect(told, [left, isEmpty, left]);
    await stop(tester);
  });

  testWidgets('the player chooses, and the choice is kept', (tester) async {
    await logIn();
    await start(tester, _phone);
    await tap(tester, find.byTooltip('Appearance'));
    for (final name in [
      'Always portrait',
      'Turn with the device',
      'Always landscape, the other way up',
    ]) {
      await tester.scrollUntilVisible(find.text(name), 50);
      await tap(tester, find.text(name));
    }
    expect(find.text('Some large devices turn anyway.'), findsNothing);
    expect(told, [
      left,
      ['DeviceOrientation.portraitUp'],
      isEmpty,
      right,
    ]);
    await stop(tester);

    told.clear();
    await start(tester, _phone);
    expect(told, [right], reason: 'at once, not first the other way');
    await stop(tester);
  });

  testWidgets('a large device says that it may turn anyway', (tester) async {
    await logIn();
    await start(tester, _tablet);
    await tap(tester, find.byTooltip('Appearance'));
    await tester.scrollUntilVisible(
      find.text('Some large devices turn anyway.'),
      50,
    );
    await stop(tester);
  });

  testWidgets('the login works in landscape with the keyboard open', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 2;
    tester.view.physicalSize = _phone.flipped * 2;
    await start(tester, _phone);
    const keyboard = 230.0;
    tester.view.viewInsets = const FakeViewPadding(bottom: keyboard * 2);
    for (var i = 0; i < 3; i++) {
      final field = find.byType(TextField).at(i);
      await tester.showKeyboard(field);
      await settle(tester);
      final input = tester.getRect(
        find.descendant(of: field, matching: find.byType(EditableText)),
      );
      expect(input.top, greaterThanOrEqualTo(0), reason: 'field $i');
      expect(input.bottom, lessThanOrEqualTo(_phone.width - keyboard));
    }
    await tester.enterText(find.byType(TextField).at(0), 'lied.example');
    await tester.enterText(find.byType(TextField).at(1), 'anna');
    await tester.enterText(find.byType(TextField).at(2), lied.accountPassword);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await settle(tester);
    expect(find.text('Marschbuch'), findsOneWidget);
    await stop(tester);
  });
}
