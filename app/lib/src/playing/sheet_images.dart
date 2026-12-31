import 'dart:async';
import 'dart:developer' as developer;
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

import '../device/device.dart';
import 'pdf.dart';
import 'places.dart';

/// Draws the pages around the current one ahead of time, so that turning is
/// instant, and lets go of those further away.
class SheetImages extends ChangeNotifier {
  SheetImages(this._music, this._pdf);

  /// Pages kept ready in each direction.
  static const ahead = 3;

  final MusicStore _music;
  final PdfReader _pdf;
  final _images = <MusicSheet, ({ui.Image image, ui.Size box})>{};

  /// Pages that could not be drawn, and for which size. It may have been for
  /// want of memory, so they get another chance.
  final _failed = <MusicSheet, ui.Size>{};
  final _files = <String, PdfFile>{};
  var _sheets = const <Sheet>[];
  var _current = 0;
  ui.Size _box = ui.Size.zero;
  bool _working = false;
  bool _disposed = false;

  ui.Image? operator [](MusicSheet sheet) => _images[sheet]?.image;

  /// There is nothing to show for this page, although its file could be opened.
  bool failed(MusicSheet sheet) =>
      _failed.containsKey(sheet) && !_images.containsKey(sheet);

  /// [box] is the size of the screen in pixels. After a rotation the old
  /// images stay until the new ones are there.
  void show(List<Sheet> sheets, int current, ui.Size box) {
    _sheets = sheets;
    _current = current;
    _box = box;
    unawaited(_work());
  }

  Iterable<MusicSheet> _around(int distance) sync* {
    for (var d = 0; d <= distance; d++) {
      for (final i in {_current + d, _current - d}) {
        if (i < 0 || i >= _sheets.length) continue;
        if (_sheets[i] case final MusicSheet sheet) yield sheet;
      }
    }
  }

  MusicSheet? _next() {
    if (_disposed || _box.isEmpty) return null;
    for (final sheet in _around(ahead)) {
      if (_images[sheet]?.box != _box && _failed[sheet] != _box) return sheet;
    }
    return null;
  }

  Future<void> _work() async {
    if (_working) return;
    _working = true;
    // Not while the screen is being built.
    await null;
    for (var sheet = _next(); sheet != null; sheet = _next()) {
      final box = _box;
      try {
        final file = await _open(sheet.fileId);
        final image = await file.render(sheet.page, box);
        if (_disposed) {
          image.dispose();
          break;
        }
        _drop(_images.remove(sheet)?.image);
        _images[sheet] = (image: image, box: box);
        _failed.remove(sheet);
      } on Exception catch (e) {
        developer.log('page not drawn', name: 'lied', error: e.runtimeType);
        _failed[sheet] = box;
      }
      if (!_disposed) notifyListeners();
    }
    await _trim();
    if (_disposed) await _trim();
    _working = false;
    // Something may have changed while files were being closed.
    if (_next() != null) unawaited(_work());
  }

  Future<PdfFile> _open(String fileId) async {
    final open = _files[fileId];
    if (open != null) return open;
    final content = await _music.read(fileId);
    if (content == null) throw const FormatException('file not here');
    return _files[fileId] = await _pdf.open(content);
  }

  Future<void> _trim() async {
    final near = _disposed ? const <MusicSheet>{} : _around(ahead + 1).toSet();
    for (final sheet in _images.keys.toList()) {
      if (!near.contains(sheet)) _drop(_images.remove(sheet)!.image);
    }
    _failed.removeWhere((sheet, _) => !near.contains(sheet));
    final files = {for (final sheet in near) sheet.fileId};
    for (final id in _files.keys.toList()) {
      if (!files.contains(id)) await _files.remove(id)!.close();
    }
  }

  /// Disposes of an image once no frame shows it any more.
  void _drop(ui.Image? image) {
    if (image == null) return;
    if (_disposed) return image.dispose();
    notifyListeners();
    WidgetsBinding.instance
      ..addPostFrameCallback((_) => image.dispose())
      ..scheduleFrame();
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
    if (!_working) unawaited(_trim());
  }
}
