import 'dart:typed_data';

/// What the app needs from the device it runs on.
///
/// An installed app keeps music in its own folder and the login in the
/// platform's key store. A browser has neither: it loads music when it is
/// needed and logs in with a session. The rest of the app only knows these
/// interfaces, so that a web version can bring its own (`docs/app-design.md`,
/// Technology).
class Device {
  const Device({
    required this.music,
    required this.index,
    required this.reading,
    required this.looks,
    required this.login,
    required this.keepAwake,
  });

  final MusicStore music;
  final IndexStore index;

  /// Where the player was.
  final IndexStore reading;

  /// The colours the player chose.
  final IndexStore looks;
  final LoginStore login;

  /// Keeps the screen on, or lets it go dark again.
  final Future<void> Function(bool awake) keepAwake;
}

/// The music files on this device, by the id the server gives them. An id
/// stands for its content, so a file never changes under its id.
abstract interface class MusicStore {
  Future<Set<String>> ids();

  /// The file's content, or null if it is not on this device.
  Future<Uint8List?> read(String id);

  /// Stores a file completely or not at all.
  Future<void> write(String id, Uint8List content);

  Future<void> remove(String id);
}

/// One text the app keeps: what the music on this device is, say, or where the
/// player was. Only its owner knows how to read it.
abstract interface class IndexStore {
  Future<String?> read();

  /// Replaces the index completely or not at all.
  Future<void> write(String index);
}

/// The login this device uses to reach the band's server.
abstract interface class LoginStore {
  /// Null until the app has been set up.
  Future<Login?> read();

  Future<void> write(Login login);

  Future<void> clear();
}

/// Never holds the account password, only a password made for this device.
class Login {
  const Login({
    required this.server,
    required this.username,
    required this.appPassword,
  });

  final Uri server;
  final String username;
  final String appPassword;

  /// Leaves the password out, so that it cannot end up in a log.
  @override
  String toString() => 'Login($username at $server)';
}
