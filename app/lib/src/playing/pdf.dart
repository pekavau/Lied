import 'dart:typed_data';
import 'dart:ui' as ui;

/// Opens the files of a part. Behind an interface because tests of the screen
/// need neither real files nor the native library.
abstract interface class PdfReader {
  /// Throws an [Exception] if it cannot be opened.
  Future<PdfFile> open(Uint8List content);
}

abstract interface class PdfFile {
  int get pages;

  /// Draws a whole page as large as fits into [box], in pixels. The caller
  /// disposes of the image.
  Future<ui.Image> render(int page, ui.Size box);

  Future<void> close();
}
