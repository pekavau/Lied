import 'dart:convert';
import 'dart:developer' as developer;

import '../device/device.dart';

/// What the player left behind: the page in each collection, the part chosen
/// in each piece. Also the page count of each file, which never changes and
/// takes time to find out. Losing all of it costs a swipe, never music.
class ReadingState {
  ReadingState(this._store);

  final IndexStore _store;

  String? _open;
  final _pages = <String, ({String itemId, int page})>{};
  final _voices = <String, String>{};
  final _counts = <String, int>{};
  Future<void>? _writing;
  bool _changed = false;

  /// The collection that is open, to be opened again at the next start.
  String? get open => _open;

  /// The part chosen in each piece, by item.
  Map<String, String> get voices => Map.unmodifiable(_voices);

  /// Pages of each file whose number is known.
  Map<String, int> get counts => Map.unmodifiable(_counts);

  /// The page that was open last in a collection.
  ({String itemId, int page})? page(String collectionId) =>
      _pages[collectionId];

  Future<void> load() async {
    try {
      final text = await _store.read();
      if (text == null) return;
      final json = jsonDecode(text) as Map<String, dynamic>;
      final pages = {
        for (final MapEntry(:key, :value)
            in (json['pages'] as Map<String, dynamic>).entries)
          key: (
            itemId: (value as Map<String, dynamic>)['itemId'] as String,
            page: value['page'] as int,
          ),
      };
      final voices = (json['voices'] as Map<String, dynamic>)
          .cast<String, String>();
      final counts = (json['counts'] as Map<String, dynamic>)
          .cast<String, int>();
      // `cast` checks on reading, so read everything before taking it over.
      final read = (Map.of(voices), Map.of(counts), json['open'] as String?);
      _pages.addAll(pages);
      _voices.addAll(read.$1);
      _counts.addAll(read.$2);
      _open = read.$3;
    } on Exception catch (e) {
      _log(e);
    } on TypeError catch (e) {
      _log(e);
    }
  }

  void opened(String? collectionId) {
    _open = collectionId;
    _save();
  }

  void turnedTo(String collectionId, String itemId, int page) {
    _pages[collectionId] = (itemId: itemId, page: page);
    _save();
  }

  void chose(String itemId, String voiceId) {
    _voices[itemId] = voiceId;
    _save();
  }

  void counted(Map<String, int> counts) {
    if (counts.isEmpty) return;
    _counts.addAll(counts);
    _save();
  }

  /// Forgets files that are no longer on the device.
  void keepCounts(Set<String> fileIds) =>
      _counts.removeWhere((id, _) => !fileIds.contains(id));

  /// Completes when everything so far is stored.
  Future<void> get saved => _writing ?? Future.value();

  void _save() {
    _changed = true;
    _writing ??= _write();
  }

  /// One write at a time; turning quickly leaves out what is outdated already.
  Future<void> _write() async {
    await null;
    while (_changed) {
      _changed = false;
      try {
        await _store.write(
          jsonEncode({
            'open': _open,
            'pages': {
              for (final MapEntry(:key, :value) in _pages.entries)
                key: {'itemId': value.itemId, 'page': value.page},
            },
            'voices': _voices,
            'counts': _counts,
          }),
        );
      } on Exception catch (e) {
        _log(e);
      }
    }
    _writing = null;
  }

  static void _log(Object e) => developer.log(
    'the reading state failed',
    name: 'lied',
    error: e.runtimeType,
  );
}
