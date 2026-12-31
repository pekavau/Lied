import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../l10n/generated/texts.dart';
import 'library/library_controller.dart';
import 'library/library_screen.dart';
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

  /// The collection on the stand.
  String? _playing;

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

  void _open(String? collectionId) {
    if (collectionId == null) widget.controller.closeCollection();
    _reading.opened(collectionId);
    setState(() => _playing = collectionId);
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    widget.controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
    onGenerateTitle: (context) => Texts.of(context).appTitle,
    localizationsDelegates: Texts.localizationsDelegates,
    supportedLocales: Texts.supportedLocales,
    home: ListenableBuilder(
      listenable: widget.controller,
      builder: (context, _) => _home(context, widget.controller),
    ),
  );

  Widget _home(BuildContext context, LibraryController controller) {
    if (!controller.ready) return const Scaffold();
    // Music that is there is shown whatever became of the login.
    if (controller.login == null && controller.library.parts.isEmpty) {
      return SetupScreen(
        serverAt: controller.serverAt,
        onDone: controller.setUp,
      );
    }
    if (_playing case final String collectionId when _has(collectionId)) {
      return PlayingScreen(
        key: ValueKey(collectionId),
        controller: controller,
        reading: _reading,
        pdf: widget.pdf,
        collectionId: collectionId,
        onClose: () => _open(null),
      );
    }
    return LibraryScreen(
      controller: controller,
      onOpen: _open,
      onLogIn: () => Navigator.push(
        context,
        MaterialPageRoute<void>(
          builder: (context) => SetupScreen(
            serverAt: controller.serverAt,
            before: controller.login,
            onDone: (login) async {
              // The player may have gone back meanwhile. The login counts all
              // the same: the server has its app password already.
              await controller.setUp(login);
              if (context.mounted &&
                  (ModalRoute.of(context)?.isCurrent ?? false)) {
                Navigator.pop(context);
              }
            },
          ),
        ),
      ),
    );
  }
}
