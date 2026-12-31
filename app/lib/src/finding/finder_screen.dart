import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../library/library.dart';
import '../library/library_controller.dart';
import '../library/sync_status.dart';
import '../looks/looks.dart';
import 'number_pad.dart';
import 'search.dart';

/// Finds a piece: by its number on large keys, or in a list that can be
/// searched by title. Leads to the other collections, too.
class FinderScreen extends StatefulWidget {
  const FinderScreen({
    super.key,
    required this.controller,
    required this.collectionId,
    this.asList = false,
    required this.onChoose,
    required this.onLogIn,
  });

  final LibraryController controller;

  /// The collection to begin with.
  final String collectionId;

  /// Begins with the list instead of the number pad.
  final bool asList;
  final ValueChanged<Choice> onChoose;
  final VoidCallback onLogIn;

  @override
  State<FinderScreen> createState() => _FinderScreenState();
}

class _FinderScreenState extends State<FinderScreen> {
  late String _collectionId = widget.collectionId;

  late bool _list = widget.asList;
  var _query = '';

  void _choose(List<List<Part>> collection) {
    if (_isProgram(collection)) {
      return widget.onChoose(Choice.of(collection.first));
    }
    setState(() {
      _collectionId = collection.first.first.collectionId;
      _list = false;
      _query = '';
    });
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: widget.controller,
    builder: (context, _) => BandColors(
      part: widget.controller.library
          .piecesOf(_collectionId)
          .firstOrNull
          ?.first,
      child: Scaffold(
        body: SafeArea(
          child: LayoutBuilder(
            // A phone held sideways with the keyboard open: what little is left
            // belongs to the search.
            builder: (context, constraints) =>
                _content(context, tight: _list && constraints.maxHeight < 240),
          ),
        ),
      ),
    ),
  );

  Widget _content(BuildContext context, {required bool tight}) {
    final texts = Texts.of(context);
    final collections = collectionsOf(widget.controller.library);
    final pieces = widget.controller.library.piecesOf(_collectionId);
    return Column(
      children: [
        if (!tight)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            child: Row(
              children: [
                // Not `canPop`: that changes while another screen is on top.
                if (!(ModalRoute.of(context)?.isFirst ?? true))
                  const BackButton(),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    pieces.isEmpty ? '' : pieces.first.first.collectionName,
                    style: Theme.of(context).textTheme.titleLarge,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                TextButton.icon(
                  onPressed: () => setState(() {
                    _list = !_list;
                    _query = '';
                  }),
                  icon: Icon(_list ? Icons.dialpad : Icons.list),
                  label: Text(_list ? texts.byNumber : texts.byTitle),
                ),
              ],
            ),
          ),
        Expanded(
          // Keeps the text field, and with it the keyboard, when the rest goes.
          key: const ValueKey('content'),
          child: _list
              ? _pieceList(texts, collections, pieces)
              : NumberPad(
                  key: ValueKey(_collectionId),
                  pieces: pieces,
                  onOpen: (piece) => widget.onChoose(Choice.of(piece)),
                ),
        ),
        if (!tight)
          SyncStatus(controller: widget.controller, onLogIn: widget.onLogIn),
      ],
    );
  }

  Widget _pieceList(
    Texts texts,
    List<List<List<Part>>> collections,
    List<List<Part>> pieces,
  ) {
    // Builders, because a large book has a thousand pieces.
    final rows = _query.trim().isEmpty
        ? [
            for (final collection in collections)
              if (collection.first.first.collectionId != _collectionId)
                (BuildContext _) => ListTile(
                  leading: const Icon(Icons.library_music_outlined),
                  title: Text(_fullName(collections, collection)),
                  onTap: () => _choose(collection),
                ),
            if (collections.length > 1) (BuildContext _) => const Divider(),
            for (final piece in pieces)
              (BuildContext _) => _pieceRow(texts, piece),
          ]
        : [
            for (final collection in collections)
              if (withTitle(collection, _query) case final found
                  when found.isNotEmpty) ...[
                if (collections.length > 1)
                  (BuildContext _) =>
                      _Heading(_fullName(collections, collection)),
                for (final piece in found)
                  (BuildContext _) => _pieceRow(texts, piece),
              ],
          ];
    return Column(
      children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: TextField(
            key: ValueKey(_collectionId),
            autocorrect: false,
            onChanged: (text) => setState(() => _query = text),
            decoration: InputDecoration(
              prefixIcon: const Icon(Icons.search),
              hintText: texts.searchTitle,
            ),
          ),
        ),
        Expanded(
          child: rows.isEmpty
              ? Center(child: Text(texts.nothingFound))
              : ListView.builder(
                  // A search starts at the top again.
                  key: ValueKey((_collectionId, _query)),
                  itemCount: rows.length,
                  itemBuilder: (context, i) => rows[i](context),
                ),
        ),
      ],
    );
  }

  Widget _pieceRow(Texts texts, List<Part> piece) {
    final part = piece.first;
    final here = piece.any((part) => part.shown.isNotEmpty);
    final arriving = piece.any((part) => part.files.isNotEmpty);
    return ListTile(
      leading: SizedBox(
        width: 56,
        child: Text(
          part.label,
          style: const TextStyle(fontSize: 22, fontWeight: FontWeight.bold),
        ),
      ),
      title: Text(part.title, style: const TextStyle(fontSize: 20)),
      subtitle: here ? null : Text(arriving ? texts.pdfArriving : texts.noPdf),
      onTap: () => widget.onChoose(Choice.of(piece)),
    );
  }

  static bool _isProgram(List<List<Part>> collection) =>
      collection.first.first.collectionType == 'program';

  /// With the band's name if there are several bands.
  static String _fullName(
    List<List<List<Part>>> all,
    List<List<Part>> collection,
  ) {
    final part = collection.first.first;
    final bands = {for (final other in all) other.first.first.organizationId};
    return bands.length > 1
        ? '${part.organizationName} · ${part.collectionName}'
        : part.collectionName;
  }
}

class _Heading extends StatelessWidget {
  const _Heading(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
    child: Text(text, style: Theme.of(context).textTheme.titleSmall),
  );
}
