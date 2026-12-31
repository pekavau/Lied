import 'dart:async';
import 'dart:developer' as developer;
import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../finding/search.dart';
import '../library/library_controller.dart';
import '../looks/looks.dart';
import 'pdf.dart';
import 'places.dart';
import 'reading_state.dart';
import 'sheet_images.dart';

/// The music on the stand: one page fills the screen, and swiping leads
/// through a whole collection. No zoom, and no toolbar while playing.
class PlayingScreen extends StatefulWidget {
  const PlayingScreen({
    super.key,
    required this.controller,
    required this.reading,
    required this.pdf,
    required this.collectionId,
    this.target,
    required this.onFind,
    required this.onClose,
  });

  final LibraryController controller;
  final ReadingState reading;
  final PdfReader pdf;
  final String collectionId;

  /// The piece to go to: at first, and whenever another one is given. Without
  /// it, the page that was open last.
  final Choice? target;
  final VoidCallback onFind;
  final VoidCallback onClose;

  @override
  State<PlayingScreen> createState() => _PlayingScreenState();
}

class _PlayingScreenState extends State<PlayingScreen> {
  static const _announcement = Duration(milliseconds: 1500);

  late final _images = SheetImages(widget.controller.device.music, widget.pdf);

  /// Files that could not be opened. Tried again the next time.
  final _broken = <String>{};

  /// Null until the pages have been counted, which takes a moment once.
  List<Sheet>? _sheets;
  var _index = 0;
  PageController? _pages;

  /// A new list that waits for the end of a swipe.
  List<Sheet>? _waiting;

  /// Set when a piece or another part of it was chosen: go to its first page.
  String? _restart;
  Future<void>? _refreshing;
  bool _again = false;

  /// The part on the stand. It stays, even if another one comes first now.
  ({String itemId, String voiceId})? _held;
  bool _closed = false;
  bool _announcing = false;
  Timer? _announced;

  @override
  void initState() {
    super.initState();
    _restart = widget.target?.itemId;
    widget.controller.addListener(_refresh);
    _refresh();
  }

  @override
  void didUpdateWidget(PlayingScreen old) {
    super.didUpdateWidget(old);
    if (identical(widget.target, old.target) || widget.target == null) return;
    _restart = widget.target!.itemId;
    _refresh();
  }

  @override
  void dispose() {
    widget.controller.removeListener(_refresh);
    _announced?.cancel();
    _pages?.dispose();
    _images.dispose();
    super.dispose();
  }

  /// Leaves the music. From here on changes of the library no longer matter:
  /// closing the collection is one itself.
  void _close() {
    if (_closed) return;
    _closed = true;
    widget.controller.removeListener(_refresh);
    widget.onClose();
  }

  Map<String, String> get _voices => {
    ...widget.reading.voices,
    if (_held case (:final itemId, :final voiceId)) itemId: voiceId,
  };

  /// The library or the choice of a part has changed.
  void _refresh() {
    _again = true;
    _refreshing ??= _makeSheets();
  }

  Future<void> _makeSheets() async {
    while (_again && mounted && !_closed) {
      _again = false;
      final places = placesOf(widget.controller.library, widget.collectionId);
      await _count(places);
      if (!mounted || _closed) return;
      _take(sheetsOf(places, _voices, widget.reading.counts));
    }
    _refreshing = null;
  }

  Future<void> _count(List<Place> places) async {
    final counted = <String, int>{};
    for (final place in places.whereType<PiecePlace>()) {
      for (final file in place.parts.expand((part) => part.shown)) {
        if (widget.reading.counts.containsKey(file.id)) continue;
        if (counted.containsKey(file.id) || _broken.contains(file.id)) continue;
        try {
          final content = await widget.controller.device.music.read(file.id);
          if (content == null) throw const FormatException('file not here');
          final pdf = await widget.pdf.open(content);
          counted[file.id] = pdf.pages;
          await pdf.close();
        } on Exception catch (e) {
          developer.log('PDF not opened', name: 'lied', error: e.runtimeType);
          _broken.add(file.id);
        }
        if (!mounted) break;
      }
    }
    widget.reading.counted(counted);
  }

  /// Shows a new list, with the player on the same page as before.
  void _take(List<Sheet> sheets) {
    if (sheets.isEmpty) return _close();
    final before = _sheets;
    if (before != null && _swiping) {
      _waiting = sheets;
      return;
    }
    final itemIdBefore = before == null ? null : _itemId;
    _waiting = null;
    final int index;
    final chosen = switch (_restart) {
      null => null,
      final itemId => find(sheets, itemId, 0),
    };
    // This list is older than the choice, and the next one is on its way.
    final early = _restart != null && chosen == null && _again;
    if (early && before == null) return;
    if (!early) _restart = null;
    if (chosen != null) {
      index = chosen;
    } else if (before != null) {
      index = whereIs(sheets, before[_index]);
    } else {
      final last = widget.reading.page(widget.collectionId);
      index = last == null ? 0 : find(sheets, last.itemId, last.page) ?? 0;
    }
    setState(() {
      _sheets = sheets;
      if (_pages == null || index != _index) {
        // A new controller rather than a jump: the old one still has the
        // length of the old list.
        final old = _pages;
        _pages = PageController(initialPage: index);
        WidgetsBinding.instance.addPostFrameCallback((_) => old?.dispose());
      }
      _index = index;
    });
    _arrived(announce: before == null || itemIdBefore != _itemId);
  }

  String? get _itemId => _sheets![_index].piece?.itemId;

  bool get _swiping {
    final pages = _pages;
    return pages != null &&
        pages.hasClients &&
        pages.position.isScrollingNotifier.value;
  }

  void _swiped() {
    if (!mounted || _closed || _swiping) return;
    if (_waiting case final List<Sheet> sheets) _take(sheets);
  }

  void _turned(int index) {
    final before = _itemId;
    setState(() => _index = index);
    _arrived(announce: _itemId != before);
  }

  void _arrived({required bool announce}) {
    final sheet = _sheets![_index];
    final itemId = sheet.piece?.itemId;
    if (itemId != null) {
      widget.reading.turnedTo(widget.collectionId, itemId, sheet.number);
    }
    _held = switch (sheet) {
      MusicSheet(:final part) ||
      NoticeSheet(:final part) => (itemId: part.itemId, voiceId: part.voiceId),
      GapSheet() => null,
    };
    if (announce) {
      _announced?.cancel();
      // A page of words says itself which piece it is.
      setState(() => _announcing = sheet is MusicSheet);
      _announced = Timer(_announcement, () {
        setState(() => _announcing = false);
      });
    }
    widget.controller.openPiece(widget.collectionId, itemId ?? '');
  }

  void _switchPart(PiecePlace piece) {
    final now = piece.part(_voices[piece.itemId]);
    final next =
        piece.parts[(piece.parts.indexOf(now) + 1) % piece.parts.length];
    widget.reading.chose(piece.itemId, next.voiceId);
    _held = (itemId: piece.itemId, voiceId: next.voiceId);
    _restart = piece.itemId;
    _refresh();
  }

  /// The title, and before it whatever tells it from other music on this
  /// device. The number is on the page.
  String _name(PiecePlace piece) {
    final all = widget.controller.library.parts;
    final part = piece.parts.first;
    return [
      if (all.any((other) => other.organizationId != part.organizationId))
        part.organizationName,
      if (all.any((other) => other.collectionId != part.collectionId))
        part.collectionName,
      piece.title,
    ].join(' · ');
  }

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: false,
    onPopInvokedWithResult: (didPop, _) {
      if (!didPop) _close();
    },
    // Paper is white, in the dark as well.
    child: BandColors(
      part: widget.controller.library.parts
          .where((part) => part.collectionId == widget.collectionId)
          .firstOrNull,
      brightness: Brightness.light,
      child: Scaffold(
        backgroundColor: Colors.white,
        body: switch (_sheets) {
          null => const Center(child: CircularProgressIndicator()),
          final sheets => _music(context, sheets),
        },
      ),
    ),
  );

  Widget _music(BuildContext context, List<Sheet> sheets) {
    final piece = sheets[_index].piece;
    return Stack(
      children: [
        LayoutBuilder(
          builder: (context, constraints) {
            _images.show(
              sheets,
              _index,
              constraints.biggest * MediaQuery.devicePixelRatioOf(context),
            );
            return GestureDetector(
              behavior: HitTestBehavior.opaque,
              // Only the middle: at the edge it would be raindrops, a sleeve or
              // the hand that holds the phone.
              onTapUp: (tap) {
                final x = tap.localPosition.dx / constraints.maxWidth;
                if (x > 0.2 && x < 0.8) widget.onFind();
              },
              child: NotificationListener<ScrollEndNotification>(
                onNotification: (_) {
                  scheduleMicrotask(_swiped);
                  return false;
                },
                child: PageView.builder(
                  key: ObjectKey(_pages),
                  controller: _pages,
                  allowImplicitScrolling: true,
                  itemCount: sheets.length,
                  onPageChanged: _turned,
                  itemBuilder: (context, i) => _sheet(context, sheets[i]),
                ),
              ),
            );
          },
        ),
        if (piece != null)
          _Announcement(
            _name(piece),
            number: piece.label,
            visible: _announcing,
          ),
        if (piece != null && piece.parts.length > 1)
          Align(
            alignment: Alignment.bottomRight,
            child: SafeArea(
              minimum: const EdgeInsets.all(12),
              child: Tooltip(
                message: Texts.of(context).otherPart,
                child: FilledButton.tonalIcon(
                  onPressed: () => _switchPart(piece),
                  icon: const Icon(Icons.swap_horiz),
                  label: Text(piece.part(_voices[piece.itemId]).voiceName),
                ),
              ),
            ),
          ),
      ],
    );
  }

  /// Each page carries its number with it, so that the two always belong
  /// together, in the middle of a swipe as well.
  Widget _sheet(BuildContext context, Sheet sheet) => Stack(
    fit: StackFit.expand,
    children: [
      _content(context, sheet),
      if (sheet.piece case final PiecePlace piece)
        ListenableBuilder(
          listenable: _images,
          builder: (context, _) => _Number(
            piece.label,
            page: sheet is MusicSheet ? _images[sheet] : null,
          ),
        ),
    ],
  );

  Widget _content(BuildContext context, Sheet sheet) {
    final texts = Texts.of(context);
    return switch (sheet) {
      MusicSheet() => ListenableBuilder(
        listenable: _images,
        builder: (context, _) => _images.failed(sheet)
            ? _Words(_heading(sheet.piece!), texts.pdfBroken)
            : _Page(
                _images[sheet],
                label: texts.pageOf(sheet.piece!.title, sheet.number + 1),
              ),
      ),
      NoticeSheet(:final notice) => _Words(
        _heading(sheet.piece!),
        switch (notice) {
          Notice.noPdf => texts.noPdf,
          Notice.arriving => texts.pdfArriving,
          Notice.broken => texts.pdfBroken,
        },
      ),
      GapSheet(:final gap) => _Words(
        !gap.numbered
            ? null
            : gap.first == gap.last
            ? '${gap.first}'
            : '${gap.first}–${gap.last}',
        texts.noPartForYou,
      ),
    };
  }

  String _heading(PiecePlace piece) => '${piece.label}  ${piece.title}';
}

/// One page of music, always whole.
class _Page extends StatelessWidget {
  const _Page(this.image, {required this.label});

  final ui.Image? image;
  final String label;

  @override
  Widget build(BuildContext context) => Semantics(
    container: true,
    image: true,
    label: label,
    child: SizedBox.expand(
      child: RawImage(
        image: image,
        fit: BoxFit.contain,
        filterQuality: FilterQuality.medium,
      ),
    ),
  );
}

/// The piece's number, always there: whoever hears a number called out sees at a
/// glance whether it is the right piece. White on black, so that nobody takes it
/// for a number printed on the sheet. Never in the way of a touch.
class _Number extends StatelessWidget {
  const _Number(this.label, {required this.page});

  final String label;

  /// What a large number takes at most, with the space around it.
  static double widthOf(String label) => 48.0 + 24 * label.length;

  /// The page next to it, if there is one.
  final ui.Image? page;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final size = _hasRoom(constraints.biggest, MediaQuery.paddingOf(context))
          ? 40.0
          : 20.0;
      return IgnorePointer(
        child: Align(
          alignment: Alignment.topRight,
          child: SafeArea(
            minimum: EdgeInsets.all(size / 5),
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: Colors.black87,
                borderRadius: BorderRadius.circular(size / 4),
              ),
              child: Padding(
                padding: EdgeInsets.symmetric(horizontal: size / 3),
                child: Text(
                  label,
                  // As large as there is room, whatever the device is set to.
                  textScaler: TextScaler.noScaling,
                  style: TextStyle(
                    color: Colors.white,
                    fontSize: size,
                    fontWeight: FontWeight.bold,
                  ),
                ),
              ),
            ),
          ),
        ),
      );
    },
  );

  /// Whether a large number fits beside the page or above it. Where the page
  /// fills the screen, a small one has to do, in the margin of the paper.
  bool _hasRoom(Size screen, EdgeInsets cutout) {
    final page = this.page;
    if (page == null) return true;
    final shown = applyBoxFit(
      BoxFit.contain,
      Size(page.width.toDouble(), page.height.toDouble()),
      screen,
    ).destination;
    return (screen.width - shown.width) / 2 >= widthOf(label) + cutout.right ||
        (screen.height - shown.height) / 2 >= 72 + cutout.top;
  }
}

/// A place without music, in letters that can be read from the stand.
class _Words extends StatelessWidget {
  const _Words(this.heading, this.text);

  final String? heading;
  final String text;

  @override
  Widget build(BuildContext context) {
    final style = Theme.of(context).textTheme;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          spacing: 12,
          children: [
            if (heading case final String heading)
              Text(
                heading,
                style: style.headlineMedium,
                textAlign: TextAlign.center,
              ),
            Text(text, style: style.titleLarge, textAlign: TextAlign.center),
          ],
        ),
      ),
    );
  }
}

/// Says briefly which piece this is. Never in the way of a touch.
class _Announcement extends StatelessWidget {
  const _Announcement(this.text, {required this.number, required this.visible});

  final String text;

  /// In the corner, which has to stay free.
  final String number;
  final bool visible;

  @override
  Widget build(BuildContext context) => IgnorePointer(
    child: AnimatedOpacity(
      opacity: visible ? 1 : 0,
      duration: const Duration(milliseconds: 200),
      child: Align(
        alignment: Alignment.topCenter,
        child: SafeArea(
          minimum: EdgeInsets.fromLTRB(
            16,
            16,
            MediaQuery.paddingOf(context).right + _Number.widthOf(number),
            16,
          ),
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: Colors.black87,
              borderRadius: BorderRadius.circular(12),
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 10),
              child: Text(
                text,
                style: const TextStyle(color: Colors.white, fontSize: 22),
                textAlign: TextAlign.center,
                maxLines: 3,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ),
        ),
      ),
    ),
  );
}
