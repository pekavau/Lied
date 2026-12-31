import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/app.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/finding/number_pad.dart';
import 'package:lied_app/src/library/library_controller.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_lied.dart';

void main() {
  late FakeLied lied;
  late Device device;

  setUp(() {
    lied = FakeLied()
      ..parts = [
        FakePart(1, files: {101: 'one'}),
      ];
    device = memoryDevice();
  });

  /// Lets requests finish. The test clock alone does not: the streams of the
  /// HTTP client complete outside of it.
  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 20; i++) {
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Future<void> start(
    WidgetTester tester, [
    List<Locale> languages = const [Locale('en')],
  ]) async {
    tester.platformDispatcher.localesTestValue = languages;
    addTearDown(tester.platformDispatcher.clearLocalesTestValue);
    await tester.pumpWidget(
      LiedApp(controller: LibraryController(device, client: lied.client)),
    );
    await settle(tester);
  }

  /// Takes the app down, and with it the timer for the next sync.
  Future<void> stop(WidgetTester tester) => tester.pumpWidget(const SizedBox());

  Future<void> connect(
    WidgetTester tester,
    String address,
    String password,
  ) async {
    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), address);
    await tester.enterText(fields.at(1), 'anna');
    await tester.enterText(fields.at(2), password);
    await tester.tap(find.byType(FilledButton));
    await settle(tester);
  }

  testWidgets('speaks the language of the device', (tester) async {
    await start(tester, const [Locale('de', 'AT')]);
    expect(find.text('Mit deiner Kapelle verbinden'), findsOneWidget);
  });

  testWidgets('speaks English on a device in any other language', (
    tester,
  ) async {
    await start(tester, const [Locale('fr', 'FR')]);
    expect(find.text('Connect to your band'), findsOneWidget);
  });

  testWidgets('takes the first of the device languages it knows', (
    tester,
  ) async {
    await start(tester, const [Locale('it'), Locale('de')]);
    expect(find.text('Mit deiner Kapelle verbinden'), findsOneWidget);
  });

  testWidgets('is set up once and then has the music', (tester) async {
    await start(tester);
    await connect(tester, 'lied.example', lied.accountPassword);
    expect(find.text('Marschbuch'), findsOneWidget);
    expect(find.byType(NumberPad), findsOneWidget);
    expect(find.textContaining('Last updated'), findsOneWidget);

    final login = await device.login.read();
    expect(login!.appPassword, isNot(lied.accountPassword));
    await stop(tester);
  });

  testWidgets('says what is wrong, without the words of the server', (
    tester,
  ) async {
    await start(tester);
    await connect(tester, 'lied.example', 'wrong');
    expect(find.text('Username or password is wrong.'), findsOneWidget);
    expect(find.textContaining('no player should see'), findsNothing);
    expect(await device.login.read(), isNull);
  });

  testWidgets('says that the server is too old, and still shows the music', (
    tester,
  ) async {
    lied.features = null;
    await start(tester);
    await connect(tester, 'lied.example', lied.accountPassword);
    expect(find.textContaining('too old for this app'), findsOneWidget);
    expect(await device.login.read(), isNull);

    lied.features = ['deviceTokens', 'partsRevision'];
    await connect(tester, 'lied.example', lied.accountPassword);
    await stop(tester);
    lied.features = null;
    await start(tester);
    expect(find.byType(NumberPad), findsOneWidget);
    expect(find.textContaining('too old for this app'), findsOneWidget);
    expect(find.text('Log in'), findsNothing);
    await stop(tester);
  });

  testWidgets('sends no password unencrypted without asking', (tester) async {
    lied = FakeLied(address: 'http://192.168.1.5:8080')..parts = lied.parts;
    await start(tester);
    await connect(tester, '192.168.1.5:8080', lied.accountPassword);
    expect(find.text('Not encrypted'), findsOneWidget);
    expect(lied.requests, isNot(contains('POST /v1/tokens')));

    await tester.tap(find.text('Cancel'));
    await settle(tester);
    expect(lied.requests, isNot(contains('POST /v1/tokens')));

    await tester.tap(find.byType(FilledButton));
    await settle(tester);
    await tester.tap(find.text('Continue'));
    await settle(tester);
    expect(find.text('Marschbuch'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('a refused login leaves the music and asks for a new one', (
    tester,
  ) async {
    await start(tester);
    await connect(tester, 'lied.example', lied.accountPassword);
    await stop(tester);
    lied
      ..expireTokens()
      ..appPasswords.clear();

    await start(tester);
    expect(find.text('Marschbuch'), findsOneWidget);
    expect(find.textContaining('no longer accepted'), findsOneWidget);

    await tester.tap(find.text('Log in'));
    await settle(tester);
    expect(find.text('https://lied.example'), findsOneWidget);
    await connect(tester, 'lied.example', lied.accountPassword);
    expect(find.text('Marschbuch'), findsOneWidget);
    expect(find.textContaining('Last updated'), findsOneWidget);
    await stop(tester);
  });

  testWidgets('going back while logging in again keeps the new login', (
    tester,
  ) async {
    await start(tester);
    await connect(tester, 'lied.example', lied.accountPassword);
    await stop(tester);
    lied
      ..expireTokens()
      ..appPasswords.clear();
    await start(tester);
    await tester.tap(find.text('Log in'));
    await settle(tester);

    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), 'lied.example');
    await tester.enterText(fields.at(1), 'anna');
    await tester.enterText(fields.at(2), lied.accountPassword);
    // Back is pressed while the server creates the app password.
    lied.before = (request) {
      if (request != 'POST /v1/app-passwords') return;
      lied.before = null;
      tester.state<NavigatorState>(find.byType(Navigator)).pop();
    };
    await tester.tap(find.byType(FilledButton));
    await settle(tester);

    expect(lied.before, isNull);
    expect(find.text('Marschbuch'), findsOneWidget);
    expect(find.textContaining('no longer accepted'), findsNothing);
    final login = await device.login.read();
    expect(login!.appPassword, lied.appPasswords['Lied app']);
    await stop(tester);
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
