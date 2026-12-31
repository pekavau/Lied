import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/device/files.dart';

import 'fake_lied.dart';

void main() {
  late Directory folder;
  setUp(() => folder = Directory.systemTemp.createTempSync('lied_app'));
  tearDown(() => folder.deleteSync(recursive: true));

  test('music is kept by id', () async {
    final music = FileMusicStore(Directory('${folder.path}/music/'));
    expect(await music.ids(), isEmpty);
    expect(await music.read(id(1)), isNull);

    await music.write(id(1), Uint8List.fromList([1, 2]));
    expect(await music.ids(), {id(1)});
    expect(await music.read(id(1)), [1, 2]);

    await music.remove(id(1));
    await music.remove(id(1));
    expect(await music.ids(), isEmpty);
  });

  test('a file cut off while writing does not count', () async {
    final music = FileMusicStore(Directory('${folder.path}/'));
    File('${folder.path}/${id(1)}.part').writeAsBytesSync([1]);
    expect(await music.ids(), isEmpty);
  });

  test('an id cannot lead out of the folder', () async {
    final music = FileMusicStore(Directory('${folder.path}/music/'));
    expect(() => music.write('../x', Uint8List(1)), throwsArgumentError);
  });

  test('the index is replaced as a whole', () async {
    final index = FileIndexStore(File('${folder.path}/library.json'));
    expect(await index.read(), isNull);
    await index.write('Flügelhorn');
    await index.write('Tuba');
    expect(await index.read(), 'Tuba');
    expect(folder.listSync(), hasLength(1));
  });
}
