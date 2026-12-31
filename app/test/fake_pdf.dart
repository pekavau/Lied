import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:lied_app/src/playing/pdf.dart';

/// Reads `one|two` as a PDF of two pages, and `broken` as none at all.
class FakePdf implements PdfReader {
  var opened = 0;
  var closed = 0;

  /// Holds up opening until it completes.
  Future<void>? hold;

  /// Pages that cannot be drawn for now.
  final failing = <String>{};

  /// Every page drawn, by its text.
  final drawn = <String>[];

  @override
  Future<PdfFile> open(Uint8List content) async {
    await hold;
    final text = utf8.decode(content);
    if (text == 'broken') throw const FormatException('no PDF');
    opened++;
    return _FakeFile(this, text.split('|'));
  }
}

class _FakeFile implements PdfFile {
  _FakeFile(this._reader, this._texts);

  final FakePdf _reader;
  final List<String> _texts;

  @override
  int get pages => _texts.length;

  @override
  Future<ui.Image> render(int page, ui.Size box) async {
    if (_reader.failing.contains(_texts[page])) {
      throw const FormatException('no memory');
    }
    _reader.drawn.add(_texts[page]);
    final recorder = ui.PictureRecorder();
    ui.Canvas(recorder).drawColor(const ui.Color(0xffffffff), .src);
    return recorder.endRecording().toImageSync(4, 3);
  }

  @override
  Future<void> close() async => _reader.closed++;
}
