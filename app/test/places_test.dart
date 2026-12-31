import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/library/library.dart';
import 'package:lied_app/src/playing/places.dart';

import 'fake_lied.dart';

Part part(
  int number, {
  int? item,
  List<int> files = const [],
  List<int>? shown,
  String type = 'program',
}) {
  List<PartFile> pdfs(List<int> ids) => [
    for (final n in ids) PartFile(id: id(n), name: 'part', size: 1),
  ];
  return Part(
    id: id(1000 + number),
    organizationId: id(1),
    organizationName: 'Musikverein',
    collectionId: id(1),
    collectionName: 'Konzert',
    collectionType: type,
    itemId: id(2000 + (item ?? number)),
    position: item ?? number,
    label: '${item ?? number}',
    arrangementId: id(3000 + number),
    title: 'Marsch',
    voiceId: id(number),
    voiceName: 'Stimme',
    files: pdfs(files),
    shown: pdfs(shown ?? files),
  );
}

void main() {
  List<String> order(List<Part> parts) => [
    for (final place in placesOf(Library(parts: parts), id(1)))
      switch (place) {
        PiecePlace(:final label, :final parts) => '$label x${parts.length}',
        GapPlace(:final first, :final last, :final numbered) =>
          'gap ${numbered ? '$first-$last' : ''}',
      },
  ];

  test('pieces come in running order, whatever the list has', () {
    expect(order([part(3), part(1), part(2)]), ['1 x1', '2 x1', '3 x1']);
  });

  test('pieces without a part are one place for several in a row', () {
    expect(order([part(2), part(6), part(7)]), [
      'gap 1-1',
      '2 x1',
      'gap 3-5',
      '6 x1',
      '7 x1',
    ]);
  });

  test('a position is no number in a standing collection', () {
    expect(order([part(1, type: 'standing'), part(3, type: 'standing')]), [
      '1 x1',
      'gap ',
      '3 x1',
    ]);
  });

  test('two parts in one piece are one place', () {
    expect(order([part(1), part(9, item: 2), part(2), part(3)]), [
      '1 x1',
      '2 x2',
      '3 x1',
    ]);
  });

  List<Sheet> sheets(
    List<Part> parts, {
    Map<String, int> pages = const {},
    Map<String, String> voices = const {},
  }) => sheetsOf(placesOf(Library(parts: parts), id(1)), voices, pages);

  test('a part of several files is one run of pages', () {
    final all = sheets(
      [
        part(1, files: [101, 102]),
      ],
      pages: {id(101): 2, id(102): 1},
    );
    expect(
      [for (final sheet in all.cast<MusicSheet>()) (sheet.page, sheet.number)],
      [(0, 0), (1, 1), (0, 2)],
    );
  });

  test('a piece without music keeps its place and says why', () {
    final all = sheets([
      part(1),
      part(2, files: [102], shown: []),
      part(3, files: [103]),
    ]);
    expect(
      [for (final sheet in all.cast<NoticeSheet>()) sheet.notice],
      [Notice.noPdf, Notice.arriving, Notice.broken],
    );
  });

  test('the chosen part is shown, and the first if that one is gone', () {
    final parts = [
      part(1, files: [101]),
      part(8, item: 1, files: [108]),
    ];
    final pages = {id(101): 1, id(108): 1};
    String file(int voice) =>
        (sheets(parts, pages: pages, voices: {id(2001): id(voice)}).single
                as MusicSheet)
            .fileId;
    expect(file(8), id(108));
    expect(file(7), id(101));
  });

  test('pieces taken away stay behind the one they followed', () {
    final before = Library(parts: [for (var n = 1; n <= 5; n++) part(n)]);
    Part moved(int number, int position) {
      final json = part(number).toJson();
      (json['item'] as Map<String, dynamic>)['position'] = position;
      return Part.fromJson(json);
    }

    // 1, 2 and 3 are gone, and the server has closed the gap.
    final after = Library(parts: [moved(4, 1), moved(5, 2)])
        .whileOpen(before, id(1), id(2002));
    List<String> labels(Library library) => [
      for (final place in placesOf(library, id(1)).cast<PiecePlace>())
        place.label,
    ];
    expect(labels(after), ['1', '2', '3', '4', '5']);
    // And with the next sync, too.
    final later = Library(parts: [moved(5, 1)])
        .whileOpen(after, id(1), id(2002));
    expect(labels(later), ['1', '2', '3', '4', '5']);
  });

  test('from a gap the player gets to what is in its place now', () {
    final pages = {for (var n = 101; n < 110; n++) id(n): 2};
    List<Sheet> of(List<int> numbers) => sheets([
      for (final n in numbers) part(n, files: [100 + n]),
    ], pages: pages);
    final gap = of([1, 4])[2];
    expect(gap, isA<GapSheet>());
    int at(List<int> numbers) => whereIs(of(numbers), gap);
    expect(at([1, 2, 4]), 2, reason: 'the first page of piece 2');
    expect(at([1, 3, 4]), 2, reason: 'a shorter gap');
    expect(at([4]), 0, reason: 'a longer gap');
  });

  test('the player stays on the same page of a changed list', () {
    final pages = {id(101): 2, id(102): 3, id(202): 2};
    final before = sheets([
      part(1, files: [101]),
      part(2, files: [102]),
    ], pages: pages);
    final without = sheets([
      part(2, files: [102]),
    ], pages: pages);
    // A gap in place of the first piece.
    expect(whereIs(without, before[3]), 2);

    final replaced = sheets([
      part(1, files: [101]),
      part(2, files: [202]),
    ], pages: pages);
    expect(whereIs(replaced, before[3]), 3);
    expect(whereIs(replaced, before[4]), 3, reason: 'one page fewer');
    expect(whereIs(without, before[0]), 0, reason: 'the piece is gone');
  });
}
