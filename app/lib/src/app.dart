import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../l10n/generated/texts.dart';
import 'finding/finder_screen.dart';
import 'finding/search.dart';
import 'library/library_controller.dart';
import 'library/library_screen.dart';
import 'looks/looks.dart';
import 'looks/theme.dart';
import 'looks/turning.dart';
import 'playing/music_mode.dart';
import 'playing/pdf.dart';
import 'playing/pdfrx_reader.dart';
import 'playing/playing_screen.dart';
import 'playing/reading_state.dart';
import 'setup/setup_screen.dart';

/// The Lied reader app. Design: `docs/app-design.md`.
class LiedApp extends StatefulWidget {
  const LiedApp({
    super.key,
    required this.controller,
    this.pdf = const PdfrxReader(),
  });

  /// Started and disposed of by this widget.
  final LibraryController controller;
  final PdfReader pdf;

  @override
  State<LiedApp> createState() => _LiedAppState();
}

class _LiedAppState extends State<LiedApp> {
  late final AppLifecycleListener _lifecycle;
  late final _reading = ReadingState(widget.controller.device.reading);
  late final _looks = Looks(widget.controller.device.looks);

  /// The collection on the stand.
  String? _playing;

  /// The piece last chosen; swiping leads away from it.
  Choice? _target;
  final _navigator = GlobalKey<NavigatorState>();

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(
      onShow: () => widget.controller.setActive(true),
      onHide: () => widget.controller.setActive(false),
    );
    unawaited(_start());
  }

  Future<void> _start() async {
    await _looks.load();
    await _reading.load();
    // Known before the library is, so that the first thing shown is the page
    // that was open last.
    _playing = _reading.open;
    await widget.controller.start();
    if (!mounted) return;
    if (!_has(_playing)) setState(() => _playing = null);
    _reading.keepCounts({
      for (final part in widget.controller.library.parts)
        for (final file in [...part.files, ...part.shown]) file.id,
    });
  }

  bool _has(String? collectionId) => widget.controller.library.parts.any(
    (part) => part.collectionId == collectionId,
  );

  void _open(Choice choice) {
    _reading.opened(choice.collectionId);
    setState(() {
      _playing = choice.collectionId;
      _target = choice;
    });
  }

  void _close() {
    widget.controller.closeCollection();
    _reading.opened(null);
    setState(() {
      _playing = null;
      _target = null;
    });
  }

  Widget _finder(
    String collectionId,
    ValueChanged<Choice> onChoose, {
    bool asList = false,
  }) => FinderScreen(
    key: ValueKey(collectionId),
    controller: widget.controller,
    collectionId: collectionId,
    asList: asList,
    onChoose: onChoose,
    onLogIn: _logIn,
  );

  /// Over whatever is there, so that going back leads to the same page.
  Future<void> _find(String collectionId) async {
    final navigator = _navigator.currentState!;
    final choice = await navigator.push(
      MaterialPageRoute<Choice>(
        builder: (context) => _finder(collectionId, navigator.pop),
      ),
    );
    if (choice != null && mounted) _open(choice);
  }

  Future<void> _logIn() => _navigator.currentState!.push(
    MaterialPageRoute<void>(
      builder: (context) => SetupScreen(
        serverAt: widget.controller.serverAt,
        before: widget.controller.login,
        onDone: (login) async {
          // The player may have gone back meanwhile. The login counts all the
          // same: the server has its app password already.
          await widget.controller.setUp(login);
          if (context.mounted && (ModalRoute.of(context)?.isCurrent ?? false)) {
            Navigator.pop(context);
          }
        },
      ),
    ),
  );

  @override
  void dispose() {
    _lifecycle.dispose();
    widget.controller.dispose();
    _looks.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => LooksScope(
    looks: _looks,
    child: TurningLock(child: Builder(builder: _app)),
  );

  Widget _app(BuildContext context) => MaterialApp(
    onGenerateTitle: (context) => Texts.of(context).appTitle,
    localizationsDelegates: Texts.localizationsDelegates,
    supportedLocales: Texts.supportedLocales,
    navigatorKey: _navigator,
    // What belongs to a band has its colour ([BandColors]).
    theme: liedTheme(Brightness.light, LooksScope.of(context).colorFor(null)),
    darkTheme: liedTheme(
      Brightness.dark,
      LooksScope.of(context).colorFor(null),
    ),
    themeMode: LooksScope.of(context).mode,
    builder: (context, child) => AnnotatedRegion(
      // The clock and the battery must stay readable, too.
      value: Theme.brightnessOf(context) == Brightness.dark
          ? SystemUiOverlayStyle.light
          : SystemUiOverlayStyle.dark,
      child: child!,
    ),
    home: ListenableBuilder(
      listenable: widget.controller,
      builder: (context, _) => _home(widget.controller),
    ),
  );

  Widget _home(LibraryController controller) {
    if (!controller.ready) return const Scaffold();
    final parts = controller.library.parts;
    // Music that is there is shown whatever became of the login.
    if (controller.login == null && parts.isEmpty) {
      return SetupScreen(
        serverAt: controller.serverAt,
        onDone: controller.setUp,
      );
    }
    if (_playing case final String collectionId when _has(collectionId)) {
      return MusicMode(
        device: controller.device,
        child: PlayingScreen(
          key: ValueKey(collectionId),
          controller: controller,
          reading: _reading,
          pdf: widget.pdf,
          collectionId: collectionId,
          target: _target,
          onFind: () => _find(collectionId),
          onClose: _close,
        ),
      );
    }
    final collections = {for (final part in parts) part.collectionId};
    // With one collection there is nothing to choose. A program is played in
    // order, so its list says more than a number pad.
    if (collections.length == 1) {
      return _finder(
        collections.single,
        _open,
        asList: parts.first.collectionType == 'program',
      );
    }
    return LibraryScreen(
      controller: controller,
      onOpen: _open,
      onFind: _find,
      onLogIn: _logIn,
    );
  }
}
