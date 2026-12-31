import '../device/device.dart';
import '../server/server.dart';
import 'library.dart';

/// Brings the player's parts from the server to the device, one way.
///
/// [changed] is called with every new state, first when the list is complete
/// and then after each file, so that a sync cut off in the middle keeps what
/// it has. It throws a [ServerProblem] if not everything could be brought up
/// to date; what [changed] was given stays valid.
Future<void> syncLibrary({
  required DeviceSession session,
  required MusicStore music,
  required Library before,
  required Future<void> Function(Library) changed,
  required DateTime Function() now,
}) async {
  final list = await _completeList(session, before);
  final onDevice = await music.ids();
  var library = list.showing(before, onDevice);
  await changed(library);

  ServerProblem? problem;
  for (final (part, file) in library.missing(onDevice)) {
    try {
      final content = await session.getBytes(
        '/v1/orgs/${part.organizationId}/arrangements/${part.arrangementId}'
        '/voices/${part.voiceId}/files/${file.id}',
      );
      if (content.length != file.size) throw const UnexpectedAnswer(200);
      await music.write(file.id, content);
    } on UnexpectedAnswer catch (e) {
      // This one file: replaced or taken away since the list was made, for
      // example. The others may still come; the next sync sees the new list.
      problem = e;
      continue;
    } on Unreachable catch (e) {
      // Only this file, or the server? One that always breaks off must not
      // keep the files after it from arriving.
      await session.check();
      problem = e;
      continue;
    }
    onDevice.add(file.id);
    library = library.showing(library, onDevice);
    await changed(library);
  }
  if (problem != null) throw problem;
  await changed(library.synced(now()));
}

/// The whole list, from pages that belong together. Never a part of it: parts
/// missing from the list are removed from the device.
Future<Library> _completeList(DeviceSession session, Library before) async {
  for (var attempt = 0; attempt < 5; attempt++) {
    final parts = <Part>[];
    String? revision;
    while (true) {
      final page = await session.getJson(
        '/v1/me/parts',
        {'limit': '200', 'offset': '${parts.length}'},
        (json) => (
          revision: json['revision'] as String,
          total: json['total'] as int,
          parts: [
            for (final part in json['items'] as List<dynamic>)
              Part.fromJson(part as Map<String, dynamic>),
          ],
        ),
      );
      revision ??= page.revision;
      if (page.revision != revision) break;
      if (revision == before.revision) return before;
      parts.addAll(page.parts);
      if (parts.length == page.total) {
        return Library(
          parts: parts,
          revision: revision,
          syncedAt: before.syncedAt,
        );
      }
      if (page.parts.isEmpty || parts.length > page.total) break;
    }
  }
  // Somebody is changing the plan right now. The next sync will do.
  throw const UnexpectedAnswer(200);
}
