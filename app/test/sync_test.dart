import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/device/device.dart';
import 'package:lied_app/src/device/memory_device.dart';
import 'package:lied_app/src/library/library.dart';
import 'package:lied_app/src/library/library_controller.dart';

import 'fake_lied.dart';

void main() {
  late FakeLied lied;
  late Device device;
  late LibraryController controller;
  final waits = <Duration>[];

  LibraryController open() => LibraryController(
    device,
    client: lied.client,
    wait: (time) async => waits.add(time),
    now: () => DateTime.utc(2026, 12, 31, 12),
  );

  setUp(() async {
    waits.clear();
    lied = FakeLied()..appPasswords['Lied app'] = 'lied_secret';
    lied.parts = [
      FakePart(1, files: {101: 'one'}),
      FakePart(2, files: {102: 'two'}),
      FakePart(3, files: {103: 'three'}),
    ];
    device = memoryDevice();
    await device.login.write(
      Login(
        server: Uri.parse(lied.address),
        username: 'anna',
        appPassword: 'lied_secret',
      ),
    );
    controller = open();
  });
  tearDown(() => controller.dispose());

  /// Starts the app if it is not running, and waits for one whole sync.
  Future<void> sync() async {
    if (!controller.ready) await controller.start();
    await controller.sync();
  }

  /// What the player sees: number to the content of what opens.
  Future<Map<String, String>> pages() async => {
    for (final part in controller.library.parts)
      part.label: [
        for (final file in part.shown)
          utf8.decode((await device.music.read(file.id))!),
      ].join('+'),
  };

  test('brings every part, and only PDFs', () async {
    await sync();
    expect(await pages(), {'1': 'one', '2': 'two', '3': 'three'});
    expect(await device.music.ids(), {id(101), id(102), id(103)});
    expect(controller.library.syncedAt, DateTime.utc(2026, 12, 31, 12));
  });

  test('fetches nothing twice', () async {
    await sync();
    lied.downloads.clear();
    lied.requests.clear();
    await sync();
    expect(lied.downloads, isEmpty);
    expect(lied.requests, ['GET /v1/me/parts']);
  });

  test('a new start opens the music without a server', () async {
    await sync();
    controller.dispose();
    lied.reachable = false;
    controller = open();
    await sync();
    expect(await pages(), {'1': 'one', '2': 'two', '3': 'three'});
    expect(controller.library.syncedAt, isNotNull);
  });

  test('renumbering moves a part and downloads nothing', () async {
    await sync();
    lied.downloads.clear();
    lied.parts[0].label = '12a';
    await sync();
    expect(await pages(), {'12a': 'one', '2': 'two', '3': 'three'});
    expect(lied.downloads, isEmpty);
  });

  test('a replaced part changes over, and the old file goes', () async {
    await sync();
    lied.parts[1].files = {202: 'new two'};
    await sync();
    expect((await pages())['2'], 'new two');
    expect(await device.music.ids(), isNot(contains(id(102))));
  });

  test('keeps the old file while the new one is being uploaded', () async {
    await sync();
    lied.parts[1].files = {202: null};
    await sync();
    expect((await pages())['2'], 'two');
    expect(lied.downloads, isNot(contains(id(202))));

    lied.parts[1].files = {202: 'new two'};
    await sync();
    expect((await pages())['2'], 'new two');
  });

  test('a part of two files changes over as a whole', () async {
    lied.parts[1].files = {102: 'two', 112: 'more'};
    await sync();
    lied.parts[1].files = {102: 'two', 212: null};
    await sync();
    expect((await pages())['2'], 'two+more');
  });

  test('a part taken away goes, with its file', () async {
    await sync();
    lied.parts.removeAt(0);
    await sync();
    expect((await pages()).keys, ['2', '3']);
    expect(await device.music.ids(), {id(102), id(103)});
  });

  test('a sync cut off keeps what it has and goes on later', () async {
    lied.before = (request) {
      if (request.contains(id(103))) lied.reachable = false;
    };
    await sync();
    expect(await pages(), {'1': 'one', '2': 'two', '3': ''});
    expect(controller.library.syncedAt, isNull);

    lied
      ..reachable = true
      ..before = null
      ..downloads.clear();
    await sync();
    expect((await pages())['3'], 'three');
    expect(lied.downloads, [id(103)]);
  });

  test('a list cut off between pages removes nothing', () async {
    await sync();
    lied
      ..pageSize = 1
      ..parts.removeAt(2);
    var pagesSeen = 0;
    lied.before = (_) {
      if (++pagesSeen == 2) lied.reachable = false;
    };
    await sync();
    expect((await pages()).keys, ['1', '2', '3']);
    expect(await device.music.ids(), hasLength(3));
  });

  test('a list that changes between pages is read again', () async {
    lied.pageSize = 2;
    var seen = 0;
    lied.before = (request) {
      if (request.endsWith('/parts') && ++seen == 2) lied.parts.removeAt(0);
    };
    await sync();
    expect(await pages(), {'2': 'two', '3': 'three'});
  });

  test('a list that never stands still changes nothing', () async {
    await sync();
    lied.pageSize = 1;
    var n = 10;
    lied.before = (_) => lied.parts.last.label = '${n++}';
    await sync();
    expect((await pages()).keys, ['1', '2', '3']);
  });

  test('a file of the wrong length is not taken, the others are', () async {
    lied.before = (request) {
      // Replaced after the list was made: other content under the old id.
      if (request.contains(id(101))) lied.parts[0].files = {101: 'longer'};
    };
    await sync();
    expect(await pages(), {'1': '', '2': 'two', '3': 'three'});
    expect(controller.library.syncedAt, isNull);
  });

  test('a download that always breaks off holds up no other', () async {
    lied.broken.add(102);
    await sync();
    expect(await pages(), {'1': 'one', '2': '', '3': 'three'});
    expect(controller.library.syncedAt, isNull);

    lied.broken.clear();
    await sync();
    expect(await pages(), {'1': 'one', '2': 'two', '3': 'three'});
  });

  test('a new part of several files shows those that are there', () async {
    lied.parts = [
      FakePart(1, files: {101: 'a', 102: 'b', 103: null}),
    ];
    await sync();
    expect(await pages(), {'1': 'a+b'});
  });

  test('an expired token is renewed without a word', () async {
    await sync();
    lied.expireTokens();
    lied.parts[0].files = {201: 'new one'};
    await sync();
    expect((await pages())['1'], 'new one');
    expect(controller.loginRefused, isFalse);
  });

  test('a revoked app password is reported and the music stays', () async {
    await sync();
    lied
      ..expireTokens()
      ..appPasswords.clear();
    await sync();
    expect(controller.loginRefused, isTrue);
    expect(await pages(), hasLength(3));
    lied.requests.clear();
    await sync();
    expect(lied.requests, isEmpty, reason: 'no hammering with a dead login');

    lied.appPasswords['Lied app'] = 'lied_new';
    await controller.setUp(
      Login(
        server: Uri.parse(lied.address),
        username: 'anna',
        appPassword: 'lied_new',
      ),
    );
    await controller.sync();
    expect(controller.loginRefused, isFalse);
  });

  test('a server that is too old is reported and the music stays', () async {
    await sync();
    controller.dispose();
    lied
      ..features = null
      ..parts = []
      ..requests.clear();
    controller = open();
    await sync();
    expect(controller.serverTooOld, isTrue);
    expect(controller.loginRefused, isFalse);
    expect(await pages(), hasLength(3));
    expect(lied.requests, ['GET /v1'], reason: 'nothing it may not know');

    lied.reachable = false;
    await controller.sync();
    expect(controller.serverTooOld, isTrue, reason: 'nothing new is known');

    // Somebody updated it.
    lied
      ..reachable = true
      ..features = ['deviceTokens', 'partsRevision']
      ..parts = [
        FakePart(1, files: {101: 'one'}),
      ];
    await controller.sync();
    expect(controller.serverTooOld, isFalse);
    expect(await pages(), hasLength(1));
  });

  test('asks for the features once per start', () async {
    await sync();
    await sync();
    expect(lied.requests.where((line) => line == 'GET /v1'), hasLength(1));
  });

  test('waits when the whole band logs in at once', () async {
    lied.busy = 2;
    await sync();
    expect(await pages(), hasLength(3));
    expect(waits, hasLength(2));
    // As long as the server says, at least.
    expect(
      waits,
      everyElement(greaterThanOrEqualTo(const Duration(seconds: 6))),
    );
  });

  group('while a piece is open', () {
    setUp(() async {
      await sync();
      controller.openPiece(id(1), id(2001));
    });

    test('its pages stay and its file is kept, others change over', () async {
      lied.parts[0].files = {201: 'new one'};
      lied.parts[1].files = {202: 'new two'};
      await sync();
      expect(await pages(), {'1': 'one', '2': 'new two', '3': 'three'});

      controller.closeCollection();
      expect((await pages())['1'], 'new one');
      await sync();
      expect(await device.music.ids(), isNot(contains(id(101))));
    });

    test('nothing disappears from its collection', () async {
      lied.parts.removeRange(0, 2);
      await sync();
      await sync();
      expect((await pages()).keys.toSet(), {'1', '2', '3'});

      controller.closeCollection();
      expect((await pages()).keys, ['3']);
    });

    test('other collections follow the server', () async {
      controller.closeCollection();
      lied.parts.add(FakePart(9, collection: 2, files: {109: 'nine'}));
      await sync();
      controller.openPiece(id(1), id(2001));
      lied.parts.removeLast();
      await sync();
      expect((await pages()).keys, ['1', '2', '3']);
    });
  });

  test('an index nobody can read costs no download', () async {
    await sync();
    await device.index.write('{"parts": [{"id": 7}]}');
    controller.dispose();
    lied.downloads.clear();
    controller = open();
    await sync();
    expect(await pages(), hasLength(3));
    expect(lied.downloads, isEmpty);
  });

  test('an id that is none is never used as a path', () {
    final part = {'id': '../../secret'};
    final library = jsonEncode({
      'parts': [part],
    });
    expect(Library.decode(library).parts, isEmpty);
    expect(
      () => PartFile.fromJson({'id': '../x', 'name': 'n', 'size': 1}),
      throwsFormatException,
    );
  });
}
