import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'device.dart';

/// [MusicStore] in a folder, one file per id.
class FileMusicStore implements MusicStore {
  FileMusicStore(this._folder);

  final Directory _folder;

  @override
  Future<Set<String>> ids() async {
    if (!await _folder.exists()) return {};
    return {
      await for (final entry in _folder.list())
        if (entry is File && !entry.path.endsWith(_unfinished))
          entry.uri.pathSegments.last,
    };
  }

  @override
  Future<Uint8List?> read(String id) async {
    final file = _file(id);
    return await file.exists() ? file.readAsBytes() : null;
  }

  @override
  Future<void> write(String id, Uint8List content) =>
      _replace(_file(id), content);

  @override
  Future<void> remove(String id) async {
    final file = _file(id);
    if (await file.exists()) await file.delete();
  }

  File _file(String id) {
    // Ids come from the server; one must never name a file elsewhere.
    if (!RegExp(r'^[0-9a-zA-Z-]+$').hasMatch(id)) {
      throw ArgumentError.value(id, 'id');
    }
    return File.fromUri(_folder.uri.resolve(id));
  }
}

/// [IndexStore] in one file.
class FileIndexStore implements IndexStore {
  FileIndexStore(this._file);

  final File _file;

  @override
  Future<String?> read() async =>
      await _file.exists() ? _file.readAsString() : null;

  @override
  Future<void> write(String index) =>
      _replace(_file, Uint8List.fromList(utf8.encode(index)));
}

const _unfinished = '.part';

/// Writes next to the file and renames, so that an app killed in the middle
/// leaves the old content or the new, never half of it.
Future<void> _replace(File file, Uint8List content) async {
  await file.parent.create(recursive: true);
  final unfinished = File('${file.path}$_unfinished');
  await unfinished.writeAsBytes(content, flush: true);
  await unfinished.rename(file.path);
}
