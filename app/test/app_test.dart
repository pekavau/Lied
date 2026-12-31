import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/app.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';

void main() {
  Future<void> start(WidgetTester tester, List<Locale> languages) async {
    tester.platformDispatcher.localesTestValue = languages;
    addTearDown(tester.platformDispatcher.clearLocalesTestValue);
    await tester.pumpWidget(LiedApp(device: memoryDevice()));
    await tester.pumpAndSettle();
  }

  const english = 'No music on this device yet.';
  const german = 'Noch keine Noten auf diesem Gerät.';

  testWidgets('speaks the language of the device', (tester) async {
    await start(tester, const [Locale('de', 'AT')]);
    expect(find.text(german), findsOneWidget);
  });

  testWidgets('speaks English on a device in any other language', (
    tester,
  ) async {
    await start(tester, const [Locale('fr', 'FR')]);
    expect(find.text(english), findsOneWidget);
  });

  testWidgets('takes the first of the device languages it knows', (
    tester,
  ) async {
    await start(tester, const [Locale('it'), Locale('de')]);
    expect(find.text(german), findsOneWidget);
  });

  test('a login does not show its password', () {
    final login = Login(
      server: Uri.parse('https://lied.example'),
      username: 'anna',
      appPassword: 'secret-value',
    );
    expect('$login', isNot(contains('secret-value')));
  });
}
