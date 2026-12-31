import 'package:material_ui/material_ui.dart';

import '../l10n/generated/texts.dart';
import 'device/device.dart';

/// The Lied reader app. Design: `docs/app-design.md`.
class LiedApp extends StatelessWidget {
  const LiedApp({super.key, required this.device});

  /// Where this app keeps its music and its login.
  final Device device;

  @override
  Widget build(BuildContext context) => MaterialApp(
    onGenerateTitle: (context) => Texts.of(context).appTitle,
    localizationsDelegates: Texts.localizationsDelegates,
    supportedLocales: Texts.supportedLocales,
    home: const _EmptyLibrary(),
  );
}

/// What the app shows while there is no music on the device.
class _EmptyLibrary extends StatelessWidget {
  const _EmptyLibrary();

  @override
  Widget build(BuildContext context) => Scaffold(
    body: SafeArea(
      child: Center(
        child: Text(
          Texts.of(context).libraryEmpty,
          style: Theme.of(context).textTheme.titleLarge,
          textAlign: TextAlign.center,
        ),
      ),
    ),
  );
}
