import 'dart:convert';

/// A file of a part, as the server lists it. The id stands for the content: a
/// replaced file has another one.
class PartFile {
  const PartFile({required this.id, required this.name, this.size});

  factory PartFile.fromJson(Map<String, dynamic> json) => PartFile(
    id: _id(json['id']),
    name: json['name'] as String,
    size: json['size'] as int?,
  );

  final String id;
  final String name;

  /// In bytes; null while the server has not stored the content completely.
  final int? size;

  Map<String, dynamic> toJson() => {
    'id': id,
    'name': name,
    'format': 'pdf',
    'size': size,
  };
}

/// One part the player holds: a voice of a piece in a collection. Read from
/// `GET /v1/me/parts`, and kept on the device in the same form.
class Part {
  const Part({
    required this.id,
    required this.organizationId,
    required this.organizationName,
    this.organizationColor,
    required this.collectionId,
    required this.collectionName,
    required this.collectionType,
    required this.itemId,
    required this.position,
    required this.label,
    required this.arrangementId,
    required this.title,
    required this.voiceId,
    required this.voiceName,
    required this.files,
    this.shown = const [],
    this.keptAfter,
  });

  factory Part.fromJson(Map<String, dynamic> json) {
    final organization = json['organization'] as Map<String, dynamic>;
    final collection = json['collection'] as Map<String, dynamic>;
    final item = json['item'] as Map<String, dynamic>;
    final arrangement = json['arrangement'] as Map<String, dynamic>;
    final voice = json['voice'] as Map<String, dynamic>;
    return Part(
      id: _id(json['id']),
      organizationId: _id(organization['id']),
      organizationName: organization['name'] as String,
      organizationColor: organization['accentColor'] as String?,
      collectionId: _id(collection['id']),
      collectionName: collection['name'] as String,
      collectionType: collection['type'] as String,
      itemId: _id(item['id']),
      position: item['position'] as int,
      label: item['label'] as String,
      arrangementId: _id(arrangement['id']),
      title: arrangement['title'] as String,
      voiceId: _id(voice['id']),
      voiceName: voice['name'] as String,
      files: _files(json['files']),
      shown: _files(json['shown'] ?? const <dynamic>[]),
    );
  }

  /// The part assignment.
  final String id;
  final String organizationId;
  final String organizationName;

  /// The colour the band chose for the app, `#rrggbb`; null if it chose none.
  final String? organizationColor;
  final String collectionId;
  final String collectionName;

  /// `program` or `standing`, or something a newer server knows.
  final String collectionType;
  final String itemId;

  /// The running order, gapless on the server: a gap is a piece the player has
  /// no part in.
  final int position;

  /// The number players are called by: `12`, `12a`.
  final String label;
  final String arrangementId;
  final String title;
  final String voiceId;
  final String voiceName;

  /// The PDFs the server has for this part.
  final List<PartFile> files;

  /// The PDFs to open, all on this device. Behind [files] while a replacement
  /// has not arrived: then it is what the player had before.
  final List<PartFile> shown;

  /// Set for a part that is gone on the server and stays only while its
  /// collection is open: the piece it came after, or '' if it was the first.
  /// Its [position] means nothing any more.
  final String? keptAfter;

  Part showing(List<PartFile> shown) => _with(shown, keptAfter);

  Part keep({required String after}) => _with(shown, after);

  Part _with(List<PartFile> shown, String? keptAfter) => Part(
    id: id,
    organizationId: organizationId,
    organizationName: organizationName,
    organizationColor: organizationColor,
    collectionId: collectionId,
    collectionName: collectionName,
    collectionType: collectionType,
    itemId: itemId,
    position: position,
    label: label,
    arrangementId: arrangementId,
    title: title,
    voiceId: voiceId,
    voiceName: voiceName,
    files: files,
    shown: shown,
    keptAfter: keptAfter,
  );

  Map<String, dynamic> toJson() => {
    'id': id,
    'organization': {
      'id': organizationId,
      'name': organizationName,
      'accentColor': organizationColor,
    },
    'collection': {
      'id': collectionId,
      'name': collectionName,
      'type': collectionType,
    },
    'item': {'id': itemId, 'position': position, 'label': label},
    'arrangement': {'id': arrangementId, 'title': title},
    'voice': {'id': voiceId, 'name': voiceName},
    'files': [for (final file in files) file.toJson()],
    'shown': [for (final file in shown) file.toJson()],
  };

  static List<PartFile> _files(dynamic json) => [
    for (final file in json as List<dynamic>)
      if ((file as Map<String, dynamic>)['format'] == 'pdf')
        PartFile.fromJson(file),
  ];
}

/// Everything the player holds, as of the last complete list. Immutable.
class Library {
  const Library({this.parts = const [], this.revision, this.syncedAt});

  /// Reads what [encode] wrote. Anything else is no library: the next sync
  /// makes a new one, and finds the files that are already there.
  factory Library.decode(String? text) {
    if (text == null) return const Library();
    try {
      final json = jsonDecode(text) as Map<String, dynamic>;
      final syncedAt = json['syncedAt'] as String?;
      return Library(
        parts: [
          for (final part in json['parts'] as List<dynamic>)
            Part.fromJson(part as Map<String, dynamic>),
        ],
        // What an older version left out comes only with a new list.
        revision: json['format'] == _format
            ? json['revision'] as String?
            : null,
        syncedAt: syncedAt == null ? null : DateTime.parse(syncedAt),
      );
    } on FormatException {
      return const Library();
    } on TypeError {
      return const Library();
    }
  }

  final List<Part> parts;

  /// The server's mark for this list; the same mark means the same list.
  final String? revision;

  /// When everything was last known to be up to date.
  final DateTime? syncedAt;

  /// Goes up when a [Part] keeps something new from the server.
  static const _format = 2;

  String encode() => jsonEncode({
    'format': _format,
    'revision': revision,
    'syncedAt': syncedAt?.toUtc().toIso8601String(),
    'parts': [for (final part in parts) part.toJson()],
  });

  Library synced(DateTime at) =>
      Library(parts: parts, revision: revision, syncedAt: at);

  /// The pieces of a collection in running order, each with all its parts. The
  /// server closes the gap a removed piece leaves, so one that is kept has no
  /// position of its own and stays behind the piece it came after.
  List<List<Part>> piecesOf(String collectionId) {
    final all = <String, List<Part>>{};
    for (final part in parts) {
      if (part.collectionId == collectionId) {
        (all[part.itemId] ??= []).add(part);
      }
    }
    // A piece may keep one part and still have another: that one leads.
    final here = [
      for (final piece in all.values)
        if (piece.first.keptAfter == null) piece,
    ]..sort((a, b) => a.first.position.compareTo(b.first.position));
    for (final piece in all.values) {
      final after = piece.first.keptAfter;
      if (after == null) continue;
      here.insert(
        here.indexWhere((other) => other.first.itemId == after) + 1,
        piece,
      );
    }
    return here;
  }

  /// The files this library opens.
  Set<String> get shownIds => {
    for (final part in parts)
      for (final file in part.shown) file.id,
  };

  /// Files the server has completely and the device does not, each once.
  List<(Part, PartFile)> missing(Set<String> onDevice) {
    final seen = {...onDevice};
    return [
      for (final part in parts)
        for (final file in part.files)
          if (file.size != null && seen.add(file.id)) (part, file),
    ];
  }

  /// Decides for each part what to open. A part changes over to new files only
  /// when all of them are there; until then it stays with what [before] opened.
  /// A part that only gains files shows what is there.
  Library showing(Library before, Set<String> onDevice) {
    final had = {for (final part in before.parts) part.voiceId: part.shown};
    List<PartFile> choose(Part part) {
      final here = [
        for (final file in part.files)
          if (onDevice.contains(file.id)) file,
      ];
      if (here.length == part.files.length) return here;
      final old = had[part.voiceId] ?? const [];
      final current = {for (final file in part.files) file.id};
      final replaced = old.any((file) => !current.contains(file.id));
      final oldIsHere = old.every((file) => onDevice.contains(file.id));
      return replaced && oldIsHere ? old : here;
    }

    return Library(
      parts: [for (final part in parts) part.showing(choose(part))],
      revision: revision,
      syncedAt: syncedAt,
    );
  }

  /// This library as a player sees it who has [collectionId] open at [itemId]
  /// and saw [before] until now: nothing disappears from the open collection,
  /// and the open piece keeps its pages.
  Library whileOpen(Library before, String collectionId, String itemId) {
    // By piece and voice: the same part assigned anew is no other part.
    (String, String) place(Part part) => (part.itemId, part.voiceId);
    final now = {for (final part in parts) place(part)};
    final open = {
      for (final part in before.parts)
        if (part.itemId == itemId && part.shown.isNotEmpty)
          part.voiceId: part.shown,
    };
    var after = '';
    final gone = <Part>[];
    for (final piece in before.piecesOf(collectionId)) {
      for (final part in piece) {
        if (!now.contains(place(part))) gone.add(part.keep(after: after));
      }
      after = piece.first.itemId;
    }
    List<PartFile>? kept(Part part) =>
        part.itemId == itemId ? open[part.voiceId] : null;
    return Library(
      parts: [
        for (final part in parts) part.showing(kept(part) ?? part.shown),
        ...gone,
      ],
      revision: revision,
      syncedAt: syncedAt,
    );
  }
}

/// An id from the server, which becomes part of paths and file names.
String _id(dynamic value) {
  final id = value as String;
  if (!RegExp(r'^[0-9a-fA-F-]{36}$').hasMatch(id)) {
    throw FormatException('not an id', id);
  }
  return id;
}
