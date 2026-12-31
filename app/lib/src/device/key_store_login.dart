import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'device.dart';

/// [LoginStore] in the platform's key store.
class KeyStoreLogin implements LoginStore {
  const KeyStoreLogin([this._storage = const FlutterSecureStorage()]);

  final FlutterSecureStorage _storage;
  static const _key = 'login';

  @override
  Future<Login?> read() async {
    try {
      final text = await _storage.read(key: _key);
      if (text == null) return null;
      final json = jsonDecode(text) as Map<String, dynamic>;
      return Login(
        server: Uri.parse(json['server'] as String),
        username: json['username'] as String,
        appPassword: json['appPassword'] as String,
      );
    } on PlatformException {
      // The key is gone, for example after moving to a new phone. The music
      // still opens; the player logs in again.
      return null;
    } on FormatException {
      return null;
    }
  }

  @override
  Future<void> write(Login login) => _storage.write(
    key: _key,
    value: jsonEncode({
      'server': '${login.server}',
      'username': login.username,
      'appPassword': login.appPassword,
    }),
  );

  @override
  Future<void> clear() => _storage.delete(key: _key);
}
