import 'dart:async';
import 'dart:developer' as developer;

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;

import '../device/device.dart';
import '../server/server.dart';
import 'library.dart';
import 'sync.dart';

/// The music on this device and how it is kept up to date. Opening it never
/// waits for the server.
class LibraryController extends ChangeNotifier {
  LibraryController(
    this.device, {
    http.Client Function()? client,
    this.wait,
    DateTime Function()? now,
  }) : _client = (client ?? http.Client.new)(),
       _now = now ?? DateTime.now;

  static const _whenUpToDate = Duration(minutes: 5);
  static const _afterProblem = Duration(minutes: 1);

  final Device device;
  final http.Client _client;

  /// How to wait before trying again; replaced in tests.
  final Wait? wait;
  final DateTime Function() _now;

  /// What the last sync left, and what is stored.
  Library _latest = const Library();

  /// What the player sees: behind [_latest] while a collection is open.
  Library _visible = const Library();
  ({String collectionId, String itemId})? _open;
  Login? _login;
  DeviceSession? _session;
  Future<void>? _running;
  Timer? _next;
  bool _ready = false;
  bool _refused = false;
  bool _tooOld = false;
  bool _active = true;
  bool _disposed = false;

  /// False until the device has been read, a moment after the start.
  bool get ready => _ready;
  Library get library => _visible;

  /// Null before the setup, and if the key store lost it.
  Login? get login => _login;

  /// The server no longer accepts the login; only the player can fix that.
  bool get loginRefused => _refused;

  /// The server lacks what this app needs to sync. The music that is here
  /// stays, and the next sync asks again.
  bool get serverTooOld => _tooOld;
  bool get syncing => _running != null;

  LiedServer serverAt(Uri address) => LiedServer(address, _client, wait: wait);

  /// Reads what is on the device, then syncs.
  Future<void> start() async {
    try {
      _latest = _visible = Library.decode(await device.index.read());
    } on Exception catch (e) {
      _log('reading the library failed', e);
    }
    _login = await device.login.read();
    _ready = true;
    _notify();
    unawaited(sync());
  }

  /// Takes over a new login and gets the music.
  Future<void> setUp(Login login) async {
    await device.login.write(login);
    await _running;
    _login = login;
    _session = null;
    _refused = false;
    _tooOld = false;
    _notify();
    unawaited(sync());
  }

  /// Syncs now, or joins the sync that is running.
  Future<void> sync() => _running ??= _sync();

  Future<void> _sync() async {
    // Let `_running` be set before anything else happens.
    await null;
    final login = _login;
    try {
      if (login == null || _refused || _disposed) return;
      _next?.cancel();
      _notify();
      final session = _session ??= DeviceSession(serverAt(login.server), login);
      var after = _afterProblem;
      try {
        await session.checkFeatures();
        _tooOld = false;
        await syncLibrary(
          session: session,
          music: device.music,
          before: _latest,
          changed: _changed,
          now: _now,
        );
        await _tidyUp();
        after = _whenUpToDate;
      } on LoginRefused {
        _refused = true;
      } on ServerTooOld {
        _tooOld = true;
        after = _whenUpToDate;
      } on Exception catch (e) {
        // Shown as the time of the last sync, not as an error: there is
        // nothing a player could do about it.
        _log('sync failed', e);
      }
      if (_active && !_refused && !_disposed) {
        _next = Timer(after, () => unawaited(sync()));
      }
    } finally {
      _running = null;
      _notify();
    }
  }

  Future<void> _changed(Library library) async {
    _latest = library;
    await device.index.write(library.encode());
    final open = _open;
    _visible = open == null
        ? library
        : library.whileOpen(_visible, open.collectionId, open.itemId);
    _notify();
  }

  /// Removes files that nothing opens any more. Only after a complete sync.
  Future<void> _tidyUp() async {
    final needed = {
      ..._latest.shownIds,
      ..._visible.shownIds,
      for (final part in _latest.parts)
        for (final file in part.files) file.id,
    };
    for (final id in await device.music.ids()) {
      if (!needed.contains(id)) await device.music.remove(id);
    }
  }

  /// A piece is on the stand. Until [closeCollection], its pages stay as they
  /// are, and nothing disappears from its collection.
  /// The piece that was open before may change over now.
  void openPiece(String collectionId, String itemId) {
    final open = (collectionId: collectionId, itemId: itemId);
    if (open == _open) return;
    final before = _open?.collectionId == collectionId ? _visible : _latest;
    _open = open;
    _visible = _latest.whileOpen(before, collectionId, itemId);
    _notify();
  }

  void closeCollection() {
    _open = null;
    _visible = _latest;
    _notify();
  }

  /// The app comes to the front, or leaves it.
  void setActive(bool active) {
    if (active == _active) return;
    _active = active;
    if (active) {
      unawaited(sync());
    } else {
      _next?.cancel();
    }
  }

  void _log(String what, Exception e) =>
      developer.log(what, name: 'lied', error: e.runtimeType);

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    _next?.cancel();
    _client.close();
    super.dispose();
  }
}
