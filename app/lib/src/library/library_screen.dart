import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../finding/search.dart';
import '../looks/looks.dart';
import 'library.dart';
import 'library_controller.dart';
import 'sync_status.dart';

/// What is on this device: the collections, by band, and when they were last
/// brought up to date.
class LibraryScreen extends StatelessWidget {
  const LibraryScreen({
    super.key,
    required this.controller,
    required this.onOpen,
    required this.onFind,
    required this.onLogIn,
  });

  final LibraryController controller;

  /// A program is played from its first piece.
  final ValueChanged<Choice> onOpen;

  /// In any other collection somebody calls out a number.
  final ValueChanged<String> onFind;
  final VoidCallback onLogIn;

  @override
  Widget build(BuildContext context) {
    final texts = Texts.of(context);
    final theme = Theme.of(context).textTheme;
    final bands = <String, List<List<List<Part>>>>{};
    for (final collection in collectionsOf(controller.library)) {
      (bands[collection.first.first.organizationId] ??= []).add(collection);
    }
    return BandColors(
      part: bands.length == 1 ? bands.values.first.first.first.first : null,
      child: Scaffold(
        body: SafeArea(
          child: Column(
            children: [
              Expanded(
                child: bands.isEmpty
                    ? Center(
                        child: Text(
                          texts.libraryEmpty,
                          style: theme.titleLarge,
                          textAlign: TextAlign.center,
                        ),
                      )
                    : ListView(
                        children: [
                          for (final collections in bands.values) ...[
                            if (bands.length > 1)
                              _Band(collections.first.first.first),
                            for (final pieces in collections)
                              ListTile(
                                title: Text(pieces.first.first.collectionName),
                                subtitle: Text(_count(texts, pieces)),
                                onTap: () => _choose(pieces),
                              ),
                          ],
                        ],
                      ),
              ),
              SyncStatus(controller: controller, onLogIn: onLogIn),
            ],
          ),
        ),
      ),
    );
  }

  void _choose(List<List<Part>> pieces) {
    final part = pieces.first.first;
    if (part.collectionType == 'program') {
      onOpen(Choice.of(pieces.first));
    } else {
      onFind(part.collectionId);
    }
  }

  String _count(Texts texts, List<List<Part>> pieces) {
    final arriving = pieces.where(
      (piece) =>
          piece.any((part) => part.files.isNotEmpty && part.shown.isEmpty),
    );
    return arriving.isEmpty
        ? texts.pieces(pieces.length)
        : texts.piecesArriving(pieces.length - arriving.length, pieces.length);
  }
}

/// The band's name, in its colour.
class _Band extends StatelessWidget {
  const _Band(this.part);

  final Part part;

  @override
  Widget build(BuildContext context) => BandColors(
    part: part,
    child: Builder(
      builder: (context) {
        final theme = Theme.of(context);
        return Padding(
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
          child: Text(
            part.organizationName,
            style: theme.textTheme.titleSmall?.copyWith(
              color: theme.colorScheme.primary,
            ),
          ),
        );
      },
    ),
  );
}
