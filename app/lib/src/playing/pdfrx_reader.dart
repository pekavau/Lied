import 'dart:math';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:pdfrx/pdfrx.dart';

import 'pdf.dart';

/// Reads PDFs with PDFium, which comes with the app.
class PdfrxReader implements PdfReader {
  const PdfrxReader();

  @override
  Future<PdfFile> open(Uint8List content) async {
    await pdfrxFlutterInitialize();
    return _PdfrxFile(await PdfDocument.openData(content));
  }
}

class _PdfrxFile implements PdfFile {
  _PdfrxFile(this._document);

  final PdfDocument _document;

  @override
  int get pages => _document.pages.length;

  @override
  Future<ui.Image> render(int page, ui.Size box) async {
    final source = _document.pages[page];
    final scale = min(box.width / source.width, box.height / source.height);
    final drawn = await source.render(
      fullWidth: source.width * scale,
      fullHeight: source.height * scale,
      backgroundColor: 0xffffffff,
    );
    if (drawn == null) throw const FormatException('page not drawn');
    try {
      return await drawn.createImage();
    } finally {
      drawn.dispose();
    }
  }

  @override
  Future<void> close() => _document.dispose();
}
