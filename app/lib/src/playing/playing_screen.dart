import 'dart:async';
import 'dart:developer' as developer;
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../library/library_controller.dart';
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
    required this.onClose,
  });

  final LibraryController controller;
  final ReadingState reading;
  final PdfReader pdf;
  final String collectionId;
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

  /// Set when another part was chosen: go to its first page.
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
    widget.controller.addListener(_refresh);
    unawaited(
      SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky),
    );
    unawaited(_keepAwake(true));
    _refresh();
  }

  @override
  void dispose() {
    widget.controller.removeListener(_refresh);
    // The first for Android before 10, which does not know the second.
    unawaited(
      SystemChrome.setEnabledSystemUIMode(
        SystemUiMode.manual,
        overlays: SystemUiOverlay.values,
      ),
    );
    unawaited(SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge));
    unawaited(_keepAwake(false));
    _announced?.cancel();
    _pages?.dispose();
    _images.dispose();
    super.dispose();
  }

  Future<void> _keepAwake(bool awake) async {
    try {
      await widget.controller.device.keepAwake(awake);
    } on Exception catch (e) {
      developer.log('keeping awake failed', name: 'lied', error: e.runtimeType);
    }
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
    _waiting = null;
    final int index;
    if (_restart case final String itemId) {
      index = find(sheets, itemId, 0) ?? 0;
      _restart = null;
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
    _arrived(announce: before == null);
  }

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
    final before = _sheets![_index].piece?.itemId;
    setState(() => _index = index);
    _arrived(announce: _sheets![index].piece?.itemId != before);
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

  /// Number and title, and before them whatever tells it from other music on
  /// this device.
  String _name(PiecePlace piece) {
    final all = widget.controller.library.parts;
    final part = piece.parts.first;
    return [
      if (all.any((other) => other.organizationId != part.organizationId))
        part.organizationName,
      if (all.any((other) => other.collectionId != part.collectionId))
        part.collectionName,
      piece.label,
      piece.title,
    ].join('  ');
  }

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: false,
    onPopInvokedWithResult: (didPop, _) {
      if (!didPop) _close();
    },
    child: Scaffold(
      backgroundColor: Colors.white,
      body: switch (_sheets) {
        null => const Center(child: CircularProgressIndicator()),
        final sheets => _music(context, sheets),
      },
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
                if (x > 0.2 && x < 0.8) _close();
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
        if (piece != null) _Announcement(_name(piece), visible: _announcing),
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

  Widget _sheet(BuildContext context, Sheet sheet) {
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
  const _Announcement(this.text, {required this.visible});

  final String text;
  final bool visible;

  @override
  Widget build(BuildContext context) => IgnorePointer(
    child: AnimatedOpacity(
      opacity: visible ? 1 : 0,
      duration: const Duration(milliseconds: 200),
      child: Align(
        alignment: Alignment.topCenter,
        child: SafeArea(
          minimum: const EdgeInsets.all(16),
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
              ),
            ),
          ),
        ),
      ),
    ),
  );
}
