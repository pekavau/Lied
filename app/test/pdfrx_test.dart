import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/playing/pdfrx_reader.dart';
import 'package:pdfrx/pdfrx.dart';

/// The smallest PDF with pages of these sizes.
Uint8List pdf(List<(int, int)> pages) {
  final objects = [
    '<</Type/Catalog/Pages 2 0 R>>',
    '<</Type/Pages/Count ${pages.length}/Kids['
        '${[for (var i = 0; i < pages.length; i++) '${i + 3} 0 R'].join(' ')}]>>',
    for (final (width, height) in pages)
      '<</Type/Page/Parent 2 0 R/MediaBox[0 0 $width $height]>>',
  ];
  final text = StringBuffer('%PDF-1.4\n');
  final offsets = <int>[];
  for (final (i, object) in objects.indexed) {
    offsets.add(text.length);
    text.write('${i + 1} 0 obj$object endobj\n');
  }
  final start = text.length;
  text.write('xref\n0 ${objects.length + 1}\n0000000000 65535 f \n');
  for (final offset in offsets) {
    text.write('${'$offset'.padLeft(10, '0')} 00000 n \n');
  }
  text.write(
    'trailer<</Size ${objects.length + 1}/Root 1 0 R>>\n'
    'startxref\n$start\n%%EOF',
  );
  return utf8.encode('$text');
}

/// With the real library, to notice when a new version behaves differently.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  // The package asks the platform for it, which a test does not have.
  Pdfrx.cacheDirectoryPath = Directory.systemTemp.path;
  const reader = PdfrxReader();

  test('draws a page as large as fits, whole', () async {
    final file = await reader.open(pdf([(595, 842), (600, 300)]));
    expect(file.pages, 2);
    final portrait = await file.render(0, const Size(1000, 842));
    expect((portrait.width, portrait.height), (595, 842));
    final landscape = await file.render(1, const Size(1200, 2000));
    expect((landscape.width, landscape.height), (1200, 600));
    await file.close();
  });

  test('a file that is no PDF is an exception, not a crash', () {
    expect(reader.open(utf8.encode('nonsense')), throwsException);
  });
}
