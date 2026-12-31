import 'package:intl/intl.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import 'library.dart';
import 'library_controller.dart';

/// What is on this device: the collections and when they were last brought up
/// to date. A tap puts one on the stand.
class LibraryScreen extends StatelessWidget {
  const LibraryScreen({
    super.key,
    required this.controller,
    required this.onOpen,
    required this.onLogIn,
  });

  final LibraryController controller;
  final ValueChanged<String> onOpen;
  final VoidCallback onLogIn;

  @override
  Widget build(BuildContext context) {
    final texts = Texts.of(context);
    final collections = <String, List<Part>>{};
    for (final part in controller.library.parts) {
      (collections[part.collectionId] ??= []).add(part);
    }
    return Scaffold(
      body: SafeArea(
        child: Column(
          children: [
            Expanded(
              child: collections.isEmpty
                  ? Center(
                      child: Text(
                        texts.libraryEmpty,
                        style: Theme.of(context).textTheme.titleLarge,
                        textAlign: TextAlign.center,
                      ),
                    )
                  : ListView(
                      children: [
                        for (final parts in collections.values)
                          ListTile(
                            title: Text(parts.first.collectionName),
                            subtitle: Text(
                              '${parts.first.organizationName} · '
                              '${_pieces(texts, parts)}',
                            ),
                            onTap: () => onOpen(parts.first.collectionId),
                          ),
                      ],
                    ),
            ),
            _Status(controller: controller, onLogIn: onLogIn),
          ],
        ),
      ),
    );
  }

  /// Counts pieces, not parts: a player may hold two parts of one piece.
  String _pieces(Texts texts, List<Part> parts) {
    final all = {for (final part in parts) part.itemId};
    final arriving = {
      for (final part in parts)
        if (part.files.isNotEmpty && part.shown.isEmpty) part.itemId,
    };
    return arriving.isEmpty
        ? texts.pieces(all.length)
        : texts.piecesArriving(all.length - arriving.length, all.length);
  }
}

/// One quiet line. Only a refused login asks for something, because only the
/// player can fix it.
class _Status extends StatelessWidget {
  const _Status({required this.controller, required this.onLogIn});

  final LibraryController controller;
  final VoidCallback onLogIn;

  @override
  Widget build(BuildContext context) {
    final texts = Texts.of(context);
    final needsLogin = controller.loginRefused || controller.login == null;
    final syncedAt = controller.library.syncedAt?.toLocal();
    final language = Localizations.localeOf(context).toString();
    final line = needsLogin
        ? texts.loginRefused
        : controller.syncing
        ? texts.syncing
        : syncedAt == null
        ? texts.neverSynced
        : texts.syncedAt(DateFormat.MMMEd(language).add_Hm().format(syncedAt));
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
      child: Row(
        children: [
          Expanded(
            child: Text(line, style: Theme.of(context).textTheme.bodySmall),
          ),
          if (needsLogin)
            TextButton(onPressed: onLogIn, child: Text(texts.logInAgain)),
        ],
      ),
    );
  }
}
