import 'dart:convert';
import 'dart:typed_data';

import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

/// Makes an id from a number, readable in a failing test.
String id(int n) => '00000000-0000-7000-8000-${'$n'.padLeft(12, '0')}';

class FakePart {
  FakePart(
    this.number, {
    this.files = const {},
    this.collection = 1,
    int? voice,
    int? item,
    this.position,
    this.type = 'standing',
    this.band = 1,
    this.title,
    String? label,
  }) : voice = voice ?? number,
       item = item ?? number,
       label = label ?? '$number';

  final int number;
  final int voice;

  /// The piece in the collection; the same for two parts of one piece.
  final int item;

  /// Where it is not simply the next one.
  final int? position;
  final String type;
  final int band;
  final String? title;
  final int collection;
  String label;

  /// File id to its content; null while it is still being uploaded.
  Map<int, String?> files;
}

/// As much of Lied's `/v1` as the app uses, with the behaviour the app relies
/// on. `docs/openapi.json` is the contract.
class FakeLied {
  FakeLied({this.address = 'https://lied.example'});

  final String address;
  String username = 'anna';
  String accountPassword = 'account-password';
  final appPasswords = <String, String>{};
  List<FakePart> parts = [];
  int pageSize = 200;

  /// What each band chose, `#rrggbb`.
  final colors = <int, String>{};

  /// What `GET /v1` lists; null for a server from before the list.
  List<String>? features = ['deviceTokens', 'partsRevision', 'somethingNew'];

  bool reachable = true;

  /// How many logins are answered with 429 before one is let through.
  int busy = 0;

  /// Files whose download always breaks off.
  final broken = <int>{};
  final requests = <String>[];
  final downloads = <String>[];

  /// Called before each request is answered.
  void Function(String request)? before;

  var _tokens = 0;
  final _valid = <String>{};

  void expireTokens() => _valid.clear();

  String get revision => base64Encode(
    utf8.encode(
      jsonEncode([
        for (final part in parts)
          [
            part.number,
            part.label,
            part.files.keys.toList(),
            _sizes(part),
            colors[part.band],
          ],
      ]),
    ),
  );

  http.Client client() => MockClient((request) async {
    final line = '${request.method} ${request.url.path}';
    if (!reachable || request.url.origin != address) {
      throw http.ClientException('no route');
    }
    requests.add(line);
    before?.call(line);
    if (!reachable) throw http.ClientException('cut off');
    return _answer(request, line);
  });

  http.Response _answer(http.Request request, String line) {
    if (line == 'GET /v1') {
      return _json(200, {'apiVersion': 'v1', 'features': ?features});
    }
    if (line == 'POST /v1/tokens') {
      if (busy > 0) {
        busy--;
        return http.Response(
          'Too Many Requests!',
          429,
          headers: {'x-ratelimit-after': '6'},
        );
      }
      final body = jsonDecode(request.body) as Map<String, dynamic>;
      final device = appPasswords.containsValue(body['password']);
      if (body['username'] != username ||
          !(device || body['password'] == accountPassword)) {
        return _problem(401, 'unauthorized');
      }
      final token = '${device ? 'device' : 'full'}-${++_tokens}';
      _valid.add(token);
      return _json(200, {
        'token': token,
        'expiresAt': '2026-12-31T12:00:00Z',
        'scope': device ? 'device' : 'full',
      });
    }

    final token = request.headers['authorization']?.replaceFirst('Bearer ', '');
    if (!_valid.contains(token)) return _problem(401, 'unauthorized');
    if (line == 'POST /v1/app-passwords') {
      if (!token!.startsWith('full')) {
        return _problem(403, 'device-token-not-allowed');
      }
      final name =
          (jsonDecode(request.body) as Map<String, dynamic>)['name'] as String;
      if (appPasswords.containsKey(name)) return _problem(409, 'conflict');
      final password = appPasswords[name] = 'lied_${appPasswords.length}';
      return _json(201, {'name': name, 'token': password});
    }
    if (line == 'GET /v1/me/parts') {
      final query = request.url.queryParameters;
      final offset = int.parse(query['offset']!);
      return _json(200, {
        'items': [
          for (final part in parts.skip(offset).take(pageSize)) _part(part),
        ],
        'total': parts.length,
        'limit': pageSize,
        'offset': offset,
        'revision': revision,
      });
    }
    final file = RegExp(r'/voices/([^/]+)/files/([^/]+)$').firstMatch(line);
    for (final part in parts) {
      for (final entry in part.files.entries) {
        if (id(part.voice) == file?[1] && id(entry.key) == file?[2]) {
          if (broken.contains(entry.key)) {
            throw http.ClientException('cut off');
          }
          downloads.add(id(entry.key));
          return http.Response.bytes(utf8.encode(entry.value ?? 'old'), 200);
        }
      }
    }
    return _problem(403, 'forbidden');
  }

  List<int?> _sizes(FakePart part) => [
    for (final content in part.files.values)
      content == null ? null : utf8.encode(content).length,
  ];

  Map<String, dynamic> _part(FakePart part) => {
    'id': id(1000 + part.number),
    'organization': {
      'id': id(part.band),
      'name': part.band == 1 ? 'Musikverein' : 'Bigband',
      'slug': 'mv',
      'accentColor': colors[part.band],
    },
    'collection': {
      'id': id(part.collection),
      'name': part.collection == 1 ? 'Marschbuch' : 'Konzert',
      'type': part.type,
    },
    'item': {
      'id': id(2000 + part.item),
      'position': part.position ?? parts.indexOf(part) + 1,
      'label': part.label,
    },
    'arrangement': {
      'id': id(3000 + part.item),
      'title': part.title ?? 'Marsch ${part.item}',
    },
    'voice': {
      'id': id(part.voice),
      'name': 'Stimme ${part.voice}',
      'instrumentIds': <String>[],
    },
    'files': [
      for (final entry in part.files.entries)
        {
          'id': id(entry.key),
          'name': 'part',
          'format': 'pdf',
          'mimeType': 'application/pdf',
          'size': entry.value == null ? null : utf8.encode(entry.value!).length,
        },
      {
        'id': id(9000 + part.number),
        'name': 'source',
        'format': 'musicxml',
        'mimeType': 'application/xml',
        'size': 5,
      },
    ],
    'notifiedAt': null,
    'acknowledgedAt': null,
  };

  static http.Response _json(int status, Object body) => http.Response.bytes(
    Uint8List.fromList(utf8.encode(jsonEncode(body))),
    status,
    headers: {'content-type': 'application/json'},
  );

  static http.Response _problem(int status, String type) => _json(status, {
    'type': 'https://lied/errors/$type',
    'title': type,
    'status': status,
    'detail': 'English text no player should see',
    'instance': 'urn:uuid:${id(0)}',
  });
}
