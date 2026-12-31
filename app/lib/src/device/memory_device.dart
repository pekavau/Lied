import 'dart:typed_data';

import 'device.dart';

/// A [Device] that forgets everything when the app ends. For tests, and for the
/// web version, which keeps nothing.
Device memoryDevice({Future<void> Function(bool)? keepAwake}) => Device(
  music: _MemoryMusicStore(),
  index: _MemoryIndexStore(),
  reading: _MemoryIndexStore(),
  looks: _MemoryIndexStore(),
  login: _MemoryLoginStore(),
  keepAwake: keepAwake ?? (_) async {},
);

class _MemoryMusicStore implements MusicStore {
  final _files = <String, Uint8List>{};

  @override
  Future<Set<String>> ids() async => _files.keys.toSet();

  @override
  Future<Uint8List?> read(String id) async => _files[id];

  @override
  Future<void> write(String id, Uint8List content) async =>
      _files[id] = content;

  @override
  Future<void> remove(String id) async => _files.remove(id);
}

class _MemoryIndexStore implements IndexStore {
  String? _index;

  @override
  Future<String?> read() async => _index;

  @override
  Future<void> write(String index) async => _index = index;
}

class _MemoryLoginStore implements LoginStore {
  Login? _login;

  @override
  Future<Login?> read() async => _login;

  @override
  Future<void> write(Login login) async => _login = login;

  @override
  Future<void> clear() async => _login = null;
}
