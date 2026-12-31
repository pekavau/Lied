import '../device/device.dart';
import '../server/server.dart';
import 'punycode.dart';

/// Where a typed address may lead, the encrypted one first. Empty if it is no
/// address at all.
List<Uri> addressesFor(String typed) {
  var text = typed.trim();
  if (text.isEmpty || text.contains(RegExp(r'\s'))) return const [];
  final scheme = RegExp(
    '^(https?)://',
    caseSensitive: false,
  ).firstMatch(text)?[1]?.toLowerCase();
  if (scheme == null && text.contains('://')) return const [];
  if (scheme != null) text = text.substring(scheme.length + 3);

  final Uri parsed;
  final String host;
  try {
    parsed = Uri.parse('https://$text');
    // Throws if the port is no number.
    parsed.port;
    // An IPv6 address keeps its form.
    host = parsed.host.contains(':')
        ? parsed.host
        : asciiHost(Uri.decodeComponent(parsed.host));
  } on FormatException {
    return const [];
  }
  if (host.isEmpty) return const [];

  // People copy the address from the browser, or from the App passwords page.
  final path = parsed.path
      .replaceFirst(RegExp(r'/(admin|v1|my-parts|orgs|users)(/.*)?$'), '')
      .replaceFirst(RegExp(r'/+$'), '');
  Uri at(String scheme) => Uri(
    scheme: scheme,
    host: host,
    port: parsed.hasPort ? parsed.port : null,
    path: path,
  );
  // Somebody who typed https gets nothing less.
  return [at('https'), if (scheme != 'https') at('http')];
}

/// Finds the Lied server at a typed address, before anything about the user is
/// sent, and that this app can work with it. Check [LiedServer.encrypted] before
/// sending a password.
Future<LiedServer> findServer(
  String typed,
  LiedServer Function(Uri) serverAt,
) async {
  ServerProblem problem = const Unreachable();
  for (final address in addressesFor(typed)) {
    final server = serverAt(address);
    try {
      await server.check();
    } on Unreachable {
      // Say "not Lied" if anything answered at all.
      continue;
    } on ServerProblem catch (e) {
      problem = e;
      continue;
    }
    await server.checkFeatures();
    return server;
  }
  throw problem;
}

/// Turns what the player typed into a login for this device. The password is
/// the account's, which is used once and not kept, or an app password made in
/// the console, which then is the login.
Future<Login> logIn(
  LiedServer server, {
  required String username,
  required String password,
}) async {
  final name = username.trim();
  final answer = await server.logIn(name, password);
  var appPassword = answer.forDevice ? password : null;
  // Another device of the same player may have the name already.
  for (var i = 1; appPassword == null; i++) {
    if (i > 50) throw const UnexpectedAnswer(409);
    appPassword = await server.createAppPassword(
      answer.token,
      i == 1 ? 'Lied app' : 'Lied app $i',
    );
  }
  return Login(
    server: server.address,
    username: name,
    appPassword: appPassword,
  );
}
