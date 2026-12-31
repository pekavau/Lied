import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../l10n/generated/texts.dart';
import 'library/library_controller.dart';
import 'library/library_screen.dart';
import 'setup/setup_screen.dart';

/// The Lied reader app. Design: `docs/app-design.md`.
class LiedApp extends StatefulWidget {
  const LiedApp({super.key, required this.controller});

  /// Started and disposed of by this widget.
  final LibraryController controller;

  @override
  State<LiedApp> createState() => _LiedAppState();
}

class _LiedAppState extends State<LiedApp> {
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(
      onShow: () => widget.controller.setActive(true),
      onHide: () => widget.controller.setActive(false),
    );
    unawaited(widget.controller.start());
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
    return LibraryScreen(
      controller: controller,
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
