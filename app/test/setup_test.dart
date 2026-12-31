import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:lied_app/src/server/server.dart';
import 'package:lied_app/src/setup/setup.dart';

import 'fake_lied.dart';

void main() {
  group('a typed address', () {
    List<String> of(String typed) => [
      for (final address in addressesFor(typed)) '$address',
    ];

    test('is tried encrypted first', () {
      expect(of('lied.example'), [
        'https://lied.example',
        'http://lied.example',
      ]);
      expect(of(' http://192.168.1.5:8080/ '), [
        'https://192.168.1.5:8080',
        'http://192.168.1.5:8080',
      ]);
    });

    test('with https is never tried without', () {
      expect(of('HTTPS://lied.example'), ['https://lied.example']);
    });

    test('may be copied from the console or keep a path of its own', () {
      expect(
        of('https://lied.example/admin/app-passwords?x=1').single,
        'https://lied.example',
      );
      expect(
        of('https://band.example/lied/my-parts/').single,
        'https://band.example/lied',
      );
    });

    test('may have letters DNS does not know', () {
      // Checked against Python's encoder.
      expect(of('https://Musikverein-Höchst.at/x'), [
        'https://xn--musikverein-hchst-c0b.at/x',
      ]);
      expect(
        of('https://bücher.example').single,
        'https://xn--bcher-kva.example',
      );
      expect(of('https://äöü.at').single, 'https://xn--4ca0bs.at');
      expect(of('https://[fe80::1]:8080').single, 'https://[fe80::1]:8080');
    });

    test('that is none leads nowhere', () {
      for (final typed in [
        '',
        '  ',
        'two words',
        'ftp://x',
        'http://',
        'a:b',
      ]) {
        expect(of(typed), isEmpty, reason: typed);
      }
    });
  });

  group('finding the server', () {
    LiedServer Function(Uri) using(http.Client client) =>
        (address) => LiedServer(address, client);

    test('falls back to http and says so', () async {
      final lied = FakeLied(address: 'http://lied.example');
      final server = await findServer('lied.example', using(lied.client()));
      expect(server.encrypted, isFalse);
      expect(lied.requests, [
        'GET /v1/me',
        'GET /v1',
      ], reason: 'no password yet');
    });

    test('tells another website from no answer', () async {
      final website = MockClient((_) async => http.Response('<html>', 200));
      expect(
        findServer('www.example', using(website)),
        throwsA(isA<NotLied>()),
      );
      final nothing = FakeLied()..reachable = false;
      expect(
        findServer('lied.example', using(nothing.client())),
        throwsA(isA<Unreachable>()),
      );
    });

    test('says when the server is too old, before any password', () async {
      for (final features in [
        null,
        <String>[],
        ['deviceTokens'],
      ]) {
        final lied = FakeLied()..features = features;
        await expectLater(
          findServer('lied.example', using(lied.client())),
          throwsA(isA<ServerTooOld>()),
        );
        expect(lied.requests, isNot(contains('POST /v1/tokens')));
      }
    });

    test('follows no redirect', () async {
      final client = MockClient((request) async {
        expect(request.followRedirects, isFalse);
        return http.Response('', 302, headers: {'location': 'https://x'});
      });
      expect(
        findServer('lied.example', using(client)),
        throwsA(isA<NotLied>()),
      );
    });
  });

  group('logging in', () {
    late FakeLied lied;
    late LiedServer server;
    setUp(() {
      lied = FakeLied();
      server = LiedServer(
        Uri.parse(lied.address),
        lied.client(),
        wait: (_) async {},
      );
    });

    test('trades the account password for an app password', () async {
      final login = await logIn(
        server,
        username: ' anna ',
        password: lied.accountPassword,
      );
      expect(login.username, 'anna');
      expect(login.appPassword, lied.appPasswords['Lied app']);
    });

    test('finds a free name for the app password', () async {
      lied.appPasswords.addAll({'Lied app': 'a', 'Lied app 2': 'b'});
      final login = await logIn(
        server,
        username: 'anna',
        password: lied.accountPassword,
      );
      expect(login.appPassword, lied.appPasswords['Lied app 3']);
    });

    test('takes an app password as it is', () async {
      lied.appPasswords['tablet'] = 'lied_made_in_console';
      final login = await logIn(
        server,
        username: 'anna',
        password: 'lied_made_in_console',
      );
      expect(login.appPassword, 'lied_made_in_console');
      expect(lied.appPasswords, hasLength(1));
    });

    test('says when the password is wrong', () {
      expect(
        logIn(server, username: 'anna', password: 'wrong'),
        throwsA(isA<LoginRefused>()),
      );
    });
  });
}
