import 'dart:async';
import 'dart:convert';
import 'dart:math';
import 'dart:typed_data';

import 'package:http/http.dart' as http;

import '../device/device.dart';

/// Why the server did not do what the app asked. Never carries the server's
/// own words: they are English and meant for whoever looks for the fault.
sealed class ServerProblem implements Exception {
  const ServerProblem();
}

/// No answer: no network, no such address, a connection cut off.
class Unreachable extends ServerProblem {
  const Unreachable();
}

/// Something answers at the address, but it is not Lied.
class NotLied extends ServerProblem {
  const NotLied();
}

/// It is Lied, but from before something this app cannot do without. Only whoever
/// runs the server can help.
class ServerTooOld extends ServerProblem {
  const ServerTooOld();
}

/// The login is not accepted: a wrong password or a revoked app password.
class LoginRefused extends ServerProblem {
  const LoginRefused();
}

/// Too many logins from this address, still after waiting (429).
class ServerBusy extends ServerProblem {
  const ServerBusy();
}

/// Any other answer.
class UnexpectedAnswer extends ServerProblem {
  const UnexpectedAnswer(this.status, [this.type]);

  final int status;

  /// The stable error type from the problem details, if there is one.
  final String? type;

  @override
  String toString() => 'UnexpectedAnswer($status, $type)';
}

typedef Wait = Future<void> Function(Duration);

/// `/v1` of one Lied server, as far as the app needs it.
class LiedServer {
  LiedServer(this.address, this._client, {Wait? wait})
    : _wait = wait ?? Future<void>.delayed;

  /// Where Lied answers, without a trailing slash.
  final Uri address;
  final http.Client _client;
  final Wait _wait;

  static const _timeout = Duration(seconds: 30);
  static const _attempts = 5;
  static const _longestWait = Duration(seconds: 60);

  /// What this app cannot do without, by the names `GET /v1` lists. Anything
  /// else it has to leave out where the server does not have it.
  static const needed = {'deviceTokens', 'partsRevision'};

  bool get encrypted => address.scheme == 'https';

  /// Checks that a Lied server answers here. Sends nothing about the user: a
  /// request without a login is refused in a form only Lied uses.
  Future<void> check() async {
    final answer = await _send(
      'GET',
      '/v1/me',
      timeout: const Duration(seconds: 8),
    );
    final type = _errorType(answer);
    if (type == null || !type.startsWith('https://lied/errors/')) {
      throw const NotLied();
    }
  }

  /// Checks that the server has everything in [needed]. Sends nothing about the
  /// user either.
  Future<void> checkFeatures() async {
    final answer = await _send(
      'GET',
      '/v1',
      timeout: const Duration(seconds: 8),
    );
    final features = _parse(
      answer,
      200,
      // Servers from before the list do not send it.
      (json) => {...?json['features'] as List<dynamic>?},
    );
    if (!features.containsAll(needed)) throw const ServerTooOld();
  }

  /// Gets a token for an account password (`full`) or an app password
  /// (`device`).
  Future<({String token, bool forDevice})> logIn(
    String username,
    String password,
  ) async {
    final answer = await _send(
      'POST',
      '/v1/tokens',
      body: {'username': username, 'password': password},
    );
    if (answer.statusCode == 401) throw const LoginRefused();
    return _parse(
      answer,
      200,
      (json) => (
        token: json['token'] as String,
        forDevice: json['scope'] == 'device',
      ),
    );
  }

  /// Creates an app password and returns it, or null if the name is taken.
  Future<String?> createAppPassword(String token, String name) async {
    final answer = await _send(
      'POST',
      '/v1/app-passwords',
      token: token,
      body: {'name': name},
    );
    if (answer.statusCode == 409) return null;
    return _parse(answer, 201, (json) => json['token'] as String);
  }

  Uri _url(String path, Map<String, String>? query) =>
      address.replace(path: '${address.path}$path', queryParameters: query);

  /// Sends a request. On a 429 it waits and tries again: the limit counts per
  /// address, and a whole band in one wireless network has one address.
  Future<http.Response> _send(
    String method,
    String path, {
    String? token,
    Map<String, String>? query,
    Map<String, String>? body,
    Duration timeout = _timeout,
  }) async {
    for (var attempt = 1; ; attempt++) {
      // Lied never redirects; a redirect must not carry a password elsewhere.
      final request = http.Request(method, _url(path, query))
        ..followRedirects = false;
      if (token != null) request.headers['authorization'] = 'Bearer $token';
      if (body != null) {
        request.headers['content-type'] = 'application/json';
        request.body = jsonEncode(body);
      }
      final http.Response answer;
      try {
        answer = await _receive(request, timeout);
      } on Exception {
        // Silence, a refused or lost connection, a certificate that does not
        // fit: to the player it is all the same.
        throw const Unreachable();
      }
      if (answer.statusCode != 429) return answer;
      if (attempt == _attempts) throw const ServerBusy();
      await _wait(_delay(answer, attempt));
    }
  }

  /// The timeout is for silence, not for the whole answer: a large part may
  /// take long over a slow connection.
  Future<http.Response> _receive(http.Request request, Duration timeout) async {
    final streamed = await _client.send(request).timeout(timeout);
    final bytes = BytesBuilder(copy: false);
    await streamed.stream.timeout(timeout).forEach(bytes.add);
    return http.Response.bytes(
      bytes.takeBytes(),
      streamed.statusCode,
      headers: streamed.headers,
    );
  }

  static Duration _delay(http.Response answer, int attempt) {
    // Lied's own limit names the time in a header of its own, a proxy in front
    // of it in the standard one.
    final asked = int.tryParse(
      answer.headers['x-ratelimit-after'] ??
          answer.headers['retry-after'] ??
          '',
    );
    // It is the time until one more login is let through, and the whole band
    // is told the same. So the devices spread out, further each time.
    final spread = Duration(milliseconds: Random().nextInt(4000 << attempt));
    final wait = Duration(seconds: asked ?? 1 << attempt) + spread;
    return wait < _longestWait ? wait : _longestWait;
  }

  static String? _errorType(http.Response answer) {
    try {
      final json = jsonDecode(utf8.decode(answer.bodyBytes));
      return json is Map && json['type'] is String
          ? json['type'] as String
          : null;
    } on FormatException {
      return null;
    }
  }

  static T _parse<T>(
    http.Response answer,
    int expected,
    T Function(Map<String, dynamic>) read,
  ) {
    if (answer.statusCode != expected) {
      throw UnexpectedAnswer(answer.statusCode, _errorType(answer));
    }
    try {
      return read(
        jsonDecode(utf8.decode(answer.bodyBytes)) as Map<String, dynamic>,
      );
    } on FormatException {
      throw UnexpectedAnswer(answer.statusCode);
    } on TypeError {
      throw UnexpectedAnswer(answer.statusCode);
    }
  }
}

/// Requests with this device's login. The token lasts an hour and is renewed
/// when the server no longer takes it, so the device's clock does not matter.
class DeviceSession {
  DeviceSession(this._server, this._login);

  final LiedServer _server;
  final Login _login;
  String? _token;

  /// See [LiedServer.check].
  Future<void> check() => _server.check();

  bool _hasFeatures = false;

  /// See [LiedServer.checkFeatures]. Asks again until it succeeds, because the
  /// server may be updated meanwhile.
  Future<void> checkFeatures() async {
    if (_hasFeatures) return;
    await _server.checkFeatures();
    _hasFeatures = true;
  }

  Future<T> getJson<T>(
    String path,
    Map<String, String> query,
    T Function(Map<String, dynamic>) read,
  ) async => LiedServer._parse(await _get(path, query), 200, read);

  Future<Uint8List> getBytes(String path) async {
    final answer = await _get(path, null);
    if (answer.statusCode != 200) {
      throw UnexpectedAnswer(answer.statusCode, LiedServer._errorType(answer));
    }
    return answer.bodyBytes;
  }

  Future<http.Response> _get(String path, Map<String, String>? query) async {
    final known = _token;
    if (known != null) {
      final answer = await _server._send(
        'GET',
        path,
        token: known,
        query: query,
      );
      if (answer.statusCode != 401) return answer;
    }
    final fresh = _token = (await _server.logIn(
      _login.username,
      _login.appPassword,
    )).token;
    final answer = await _server._send('GET', path, token: fresh, query: query);
    // A token just issued and refused is the server's fault, not the login's.
    if (answer.statusCode == 401) throw const UnexpectedAnswer(401);
    return answer;
  }
}
