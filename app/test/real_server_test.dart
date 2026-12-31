@Tags(['server'])
library;

import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http_parser/http_parser.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/library/library_controller.dart';
import 'package:lied_app/src/setup/setup.dart';

/// Setup and sync against a real Lied, because `FakeLied` only knows what we
/// believe about it. Runs when these are set, and is skipped otherwise:
///
/// - `LIED_TEST_SERVER`: address of an empty server for tests; the test creates
///   an organization, users and music there
/// - `LIED_TEST_ADMIN`, `LIED_TEST_PASSWORD`: its system admin
void main() {
  final env = Platform.environment;
  final address = env['LIED_TEST_SERVER'];

  test(
    'sets up, syncs, follows changes and survives a revoked login',
    () async {
      final admin = _Admin(Uri.parse(address!));
      await admin.logIn(env['LIED_TEST_ADMIN']!, env['LIED_TEST_PASSWORD']!);

      final name = 'anna${DateTime.now().millisecondsSinceEpoch}';
      const password = 'correct horse battery staple';
      final user = await admin.create('/v1/users', {
        'username': name,
        'displayName': 'Anna',
        'password': password,
      });
      final org = await admin.create('/v1/orgs', {'name': 'Kapelle $name'});
      final base = '/v1/orgs/$org';
      final instruments = await admin.get('/v1/instruments?limit=1');
      final instrument =
          ((instruments['items'] as List).first as Map)['id'] as String;
      final book = await admin.create('$base/collections', {
        'name': 'Marschbuch',
        'type': 'standing',
      });

      Future<({String item, String voice, String file, String assignment})>
      piece(String title, String content) async {
        final arrangement = await admin.create('$base/arrangements', {
          'title': title,
        });
        final voice = await admin.create(
          '$base/arrangements/$arrangement/voices',
          {
            'name': '1. Flügelhorn in B',
            'instrumentIds': [instrument],
          },
        );
        final files = '$base/arrangements/$arrangement/voices/$voice/files';
        final file = await admin.upload('POST', files, content);
        final item = await admin.create('$base/collections/$book/items', {
          'arrangementId': arrangement,
        });
        final assignments = '$base/collections/$book/items/$item/assignments';
        final assignment = await admin.create(assignments, {
          'userId': user,
          'voiceId': voice,
        });
        return (
          item: '$base/collections/$book/items/$item',
          voice: voice,
          file: '$files/$file',
          assignment: '$assignments/$assignment',
        );
      }

      final first = await piece('Schützen-Marsch', '%PDF-1.4 one');
      final second = await piece('Ruetz-Marsch', '%PDF-1.4 two');

      final device = memoryDevice();
      var app = LibraryController(device);
      addTearDown(() => app.dispose());
      await app.start();
      await app.sync();
      expect(app.login, isNull);

      Future<Map<String, String>> music() async => {
        for (final part in app.library.parts)
          '${part.label} ${part.title}': [
            for (final file in part.shown)
              utf8.decode((await device.music.read(file.id))!),
          ].join('+'),
      };

      final server = await findServer(address, app.serverAt);
      final login = await logIn(server, username: name, password: password);
      expect(login.appPassword, isNot(password));
      await app.setUp(login);
      await app.sync();
      expect(await music(), {
        '1 Schützen-Marsch': '%PDF-1.4 one',
        '2 Ruetz-Marsch': '%PDF-1.4 two',
      });
      expect(app.library.syncedAt, isNotNull);

      await admin.upload('PUT', first.file, '%PDF-1.4 one, corrected');
      await admin.delete(second.assignment);
      await app.sync();
      expect(await music(), {'1 Schützen-Marsch': '%PDF-1.4 one, corrected'});
      expect(await device.music.ids(), hasLength(1));

      // Another device of the same player: the name "Lied app" is taken.
      final other = await logIn(server, username: name, password: password);
      expect(other.appPassword, isNot(login.appPassword));

      // The first device is lost: revoked, and started anew.
      final player = _Admin(Uri.parse(address));
      await player.logIn(name, password);
      final passwords = await player.getList('/v1/app-passwords');
      final lost = passwords.cast<Map<String, dynamic>>().singleWhere(
        (p) => p['name'] == 'Lied app',
      );
      await player.delete('/v1/app-passwords/${lost['id']}');
      app.dispose();
      app = LibraryController(device);
      await app.start();
      await app.sync();
      expect(app.loginRefused, isTrue);
      expect(await music(), hasLength(1));

      // An app password works as the password of the setup, too.
      final again = await logIn(
        app.serverAt(server.address),
        username: name,
        password: other.appPassword,
      );
      expect(again.appPassword, other.appPassword);
      await app.setUp(
        Login(
          server: again.server,
          username: again.username,
          appPassword: again.appPassword,
        ),
      );
      await app.sync();
      expect(app.loginRefused, isFalse);
    },
    skip: address == null ? 'LIED_TEST_SERVER is not set' : null,
  );
}

/// Prepares the server over `/v1`, as the console would.
class _Admin {
  _Admin(this._server);

  final Uri _server;
  final _client = http.Client();
  var _token = '';

  Map<String, String> get _headers => {
    'authorization': 'Bearer $_token',
    'content-type': 'application/json',
  };

  Future<void> logIn(String username, String password) async {
    final answer = await _client.post(
      _server.resolve('/v1/tokens'),
      headers: {'content-type': 'application/json'},
      body: jsonEncode({'username': username, 'password': password}),
    );
    _token = _read(answer)['token'] as String;
  }

  Future<String> create(String path, Map<String, Object> body) async =>
      _read(
            await _client.post(
              _server.resolve(path),
              headers: _headers,
              body: jsonEncode(body),
            ),
          )['id']
          as String;

  Future<Map<String, dynamic>> get(String path) async =>
      _read(await _client.get(_server.resolve(path), headers: _headers));

  Future<List<dynamic>> getList(String path) async => jsonDecode(
    (await _client.get(_server.resolve(path), headers: _headers)).body,
  ) as List<dynamic>;

  Future<String> upload(String method, String path, String content) async {
    final request = http.MultipartRequest(method, _server.resolve(path))
      ..headers['authorization'] = 'Bearer $_token'
      ..files.add(
        http.MultipartFile.fromString(
          'file',
          content,
          filename: 'part.pdf',
          contentType: MediaType('application', 'pdf'),
        ),
      );
    return _read(
          await http.Response.fromStream(await _client.send(request)),
        )['id']
        as String;
  }

  Future<void> delete(String path) async {
    // Some need the version they delete; the others have none to ask for.
    final known = await _client.get(_server.resolve(path), headers: _headers);
    final answer = await _client.delete(
      _server.resolve(path),
      headers: {..._headers, 'if-match': ?known.headers['etag']},
    );
    expect(answer.statusCode, 204, reason: '$path ${answer.body}');
  }

  Map<String, dynamic> _read(http.Response answer) {
    expect(answer.statusCode, inInclusiveRange(200, 299), reason: answer.body);
    return jsonDecode(answer.body) as Map<String, dynamic>;
  }
}
