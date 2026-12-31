import '../library/library.dart';

/// A piece to put on the stand.
class Choice {
  const Choice(this.collectionId, this.itemId);

  Choice.of(List<Part> piece)
    : this(piece.first.collectionId, piece.first.itemId);

  final String collectionId;
  final String itemId;
}

/// The collections on this device in the server's order, which is by band, each
/// with its pieces in running order.
List<List<List<Part>>> collectionsOf(Library library) => [
  for (final id in {for (final part in library.parts) part.collectionId})
    library.piecesOf(id),
];

/// What a typed number may mean: the piece itself, and those slipped in behind
/// it (`12`, `12a`). Empty if there is none on this device.
List<List<Part>> withNumber(List<List<Part>> pieces, String typed) {
  final number = RegExp('^${RegExp.escape(typed)}[a-z]*\$');
  return [
    for (final piece in pieces)
      if (typed.isNotEmpty && number.hasMatch(piece.first.label)) piece,
  ];
}

/// Whether typing on may still lead to a piece.
bool mayContinue(List<List<Part>> pieces, String typed) =>
    pieces.any((piece) => piece.first.label.startsWith(typed));

/// Pieces whose title has all the typed words, in any order.
List<List<Part>> withTitle(List<List<Part>> pieces, String typed) {
  final words = _plain(typed).split(RegExp(r'\s+'));
  return [
    for (final piece in pieces)
      if (words.every(_plain(piece.first.title).contains)) piece,
  ];
}

/// Nobody looks for the umlaut on a foreign keyboard, or in the dark.
String _plain(String text) => text.trim().toLowerCase().splitMapJoin(
  RegExp('[^\x00-\x7f]'),
  onMatch: (letter) => _letters[letter[0]] ?? letter[0]!,
);

const _letters = {
  'ä': 'a', 'à': 'a', 'á': 'a', 'â': 'a', 'å': 'a', 'ã': 'a', //
  'ö': 'o', 'ò': 'o', 'ó': 'o', 'ô': 'o', 'ø': 'o', 'ő': 'o',
  'ü': 'u', 'ù': 'u', 'ú': 'u', 'û': 'u', 'ů': 'u', 'ű': 'u',
  'è': 'e', 'é': 'e', 'ê': 'e', 'ë': 'e', 'ě': 'e',
  'ì': 'i', 'í': 'i', 'î': 'i', 'ï': 'i',
  'ç': 'c', 'č': 'c', 'ć': 'c', 'ñ': 'n', 'ń': 'n', 'ň': 'n',
  'š': 's', 'ś': 's', 'ž': 'z', 'ź': 'z', 'ż': 'z', 'ý': 'y', 'ř': 'r',
  'ł': 'l', 'ß': 'ss',
};
