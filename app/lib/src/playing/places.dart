import '../library/library.dart';

/// A place in the running order of a collection, as the player swipes through
/// it.
sealed class Place {
  const Place();
}

/// A piece the player holds a part in, or several.
class PiecePlace extends Place {
  const PiecePlace(this.parts);

  /// At least one, all of the same piece.
  final List<Part> parts;

  Part get _any => parts.first;
  String get itemId => _any.itemId;
  String get label => _any.label;
  String get title => _any.title;

  /// Null for a piece that is gone and stays only while it may be open.
  int? get position => _any.keptAfter == null ? _any.position : null;

  /// The part with this voice, or the first one.
  Part part(String? voiceId) =>
      parts.firstWhere((part) => part.voiceId == voiceId, orElse: () => _any);
}

/// One piece or several in a row the player has no part in. The server does
/// not name them; they show only as a gap in the positions.
class GapPlace extends Place {
  const GapPlace(this.first, this.last, {required this.numbered});

  final int first;
  final int last;

  /// In a program a position is the number players know. In a standing
  /// collection it is not, and must not be shown.
  final bool numbered;
}

/// The collection's places in running order. Pieces missing at the end cannot
/// be noticed.
List<Place> placesOf(Library library, String collectionId) {
  final all = <Place>[];
  var next = 1;
  for (final parts in library.piecesOf(collectionId)) {
    final piece = PiecePlace(parts);
    if (piece.position case final int position) {
      if (position > next) {
        all.add(
          GapPlace(
            next,
            position - 1,
            numbered: parts.first.collectionType == 'program',
          ),
        );
      }
      next = position + 1;
    }
    all.add(piece);
  }
  return all;
}

/// Why a place shows words instead of music.
enum Notice {
  /// The band has no PDF of this part.
  noPdf,

  /// There is one, but it is not on this device yet.
  arriving,

  /// It is here and cannot be shown.
  broken,
}

/// What fills the screen between two swipes.
sealed class Sheet {
  const Sheet(this.place, {this.number = 0});

  final Place place;

  /// Within the place, from 0. A part may consist of several files.
  final int number;

  /// The piece, or null in a gap.
  PiecePlace? get piece => switch (place) {
    final PiecePlace piece => piece,
    GapPlace() => null,
  };
}

/// A page of music.
class MusicSheet extends Sheet {
  const MusicSheet(
    super.place,
    this.part,
    this.fileId,
    this.page, {
    required super.number,
  });

  final Part part;
  final String fileId;

  /// Within the file, from 0.
  final int page;

  @override
  bool operator ==(Object other) =>
      other is MusicSheet &&
      other.piece!.itemId == piece!.itemId &&
      other.fileId == fileId &&
      other.page == page;

  @override
  int get hashCode => Object.hash(piece!.itemId, fileId, page);
}

/// A piece without music to show. It keeps its place, so that nobody swipes to
/// the wrong piece without noticing.
class NoticeSheet extends Sheet {
  const NoticeSheet(super.place, this.part, this.notice, {super.number});

  final Part part;
  final Notice notice;

  @override
  bool operator ==(Object other) =>
      other is NoticeSheet &&
      other.part.itemId == part.itemId &&
      other.part.voiceId == part.voiceId &&
      other.notice == notice &&
      other.number == number;

  @override
  int get hashCode => Object.hash(part.itemId, part.voiceId, notice, number);
}

class GapSheet extends Sheet {
  const GapSheet(GapPlace super.place);

  GapPlace get gap => place as GapPlace;

  @override
  bool operator ==(Object other) =>
      other is GapSheet &&
      other.gap.first == gap.first &&
      other.gap.last == gap.last;

  @override
  int get hashCode => Object.hash(gap.first, gap.last);
}

/// All sheets of a collection in order. [voices] is the part chosen for each
/// piece, [pages] the number of pages of each file; one that is missing there
/// could not be opened.
List<Sheet> sheetsOf(
  List<Place> places,
  Map<String, String> voices,
  Map<String, int> pages,
) => [
  for (final place in places)
    ...switch (place) {
      final GapPlace gap => [GapSheet(gap)],
      final PiecePlace piece => _sheetsOf(
        piece,
        piece.part(voices[piece.itemId]),
        pages,
      ),
    },
];

List<Sheet> _sheetsOf(PiecePlace place, Part part, Map<String, int> pages) {
  if (part.shown.isEmpty) {
    return [
      NoticeSheet(
        place,
        part,
        part.files.isEmpty ? Notice.noPdf : Notice.arriving,
      ),
    ];
  }
  final sheets = <Sheet>[];
  for (final file in part.shown) {
    final count = pages[file.id] ?? 0;
    if (count == 0) {
      sheets.add(
        NoticeSheet(place, part, Notice.broken, number: sheets.length),
      );
    }
    for (var page = 0; page < count; page++) {
      sheets.add(MusicSheet(place, part, file.id, page, number: sheets.length));
    }
  }
  return sheets;
}

/// Where [sheet] of an earlier list is in this one. If it is gone, the same
/// page of the same piece, or what is now in the place of a gap.
int whereIs(List<Sheet> sheets, Sheet sheet) {
  final same = sheets.indexOf(sheet);
  if (same >= 0) return same;
  switch (sheet.place) {
    case final PiecePlace piece:
      return find(sheets, piece.itemId, sheet.number) ?? 0;
    case GapPlace(:final first):
      final at = sheets.lastIndexWhere(
        (other) =>
            other.number == 0 &&
            switch (other.place) {
              GapPlace(first: final start) => start <= first,
              PiecePlace(:final position) =>
                position != null && position <= first,
            },
      );
      return at < 0 ? 0 : at;
  }
}

/// The page [number] of a piece, or its last one if it has fewer. Null if the
/// piece is not there.
int? find(List<Sheet> sheets, String itemId, int number) {
  final first = sheets.indexWhere((sheet) => sheet.piece?.itemId == itemId);
  if (first < 0) return null;
  var last = first;
  while (last + 1 < sheets.length && sheets[last + 1].piece?.itemId == itemId) {
    last++;
  }
  return first + number <= last ? first + number : last;
}
