import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/finding/search.dart';
import 'package:lied_app/src/library/library.dart';

import 'fake_lied.dart';

void main() {
  List<Part> piece(String label, String title) => [
    Part(
      id: id(1),
      organizationId: id(1),
      organizationName: 'Musikverein',
      collectionId: id(1),
      collectionName: 'Marschbuch',
      collectionType: 'standing',
      itemId: id(1),
      position: 1,
      label: label,
      arrangementId: id(1),
      title: title,
      voiceId: id(1),
      voiceName: 'Stimme',
      files: const [],
    ),
  ];
  final book = [
    piece('4', 'Schönes Prag'),
    piece('12', 'Schloß Leuchtenburg'),
    piece('12a', 'Mein Heimatland'),
    piece('41', 'Ruetz-Marsch'),
    piece('120', 'Alte Kameraden'),
  ];
  List<String> labels(List<List<Part>> pieces) => [
    for (final piece in pieces) piece.first.label,
  ];

  test('a number finds the piece and those slipped in behind it', () {
    expect(labels(withNumber(book, '12')), ['12', '12a']);
    expect(labels(withNumber(book, '4')), ['4']);
    expect(withNumber(book, '1'), isEmpty);
    expect(withNumber(book, ''), isEmpty);
  });

  test('a number that has begun is not wrong yet', () {
    expect(mayContinue(book, '1'), isTrue);
    expect(mayContinue(book, '13'), isFalse);
  });

  test('a title is found by its words, with or without umlauts', () {
    expect(labels(withTitle(book, 'prag schones')), ['4']);
    expect(labels(withTitle(book, 'SCHÖN')), ['4']);
    expect(labels(withTitle(book, 'schloss')), ['12']);
    expect(labels(withTitle(book, 'schloß ')), ['12']);
    expect(withTitle(book, 'walzer'), isEmpty);
  });
}
