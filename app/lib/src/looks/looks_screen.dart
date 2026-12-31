import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../library/library_controller.dart';
import 'looks.dart';
import 'theme.dart';
import 'turning.dart';

/// Where the musician chooses light or dark, a colour and whether the app turns,
/// for this device.
class LooksScreen extends StatelessWidget {
  const LooksScreen({super.key, required this.controller});

  final LibraryController controller;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: controller,
    builder: (context, _) {
      final texts = Texts.of(context);
      final looks = LooksScope.of(context);
      final brightness = Theme.brightnessOf(context);
      final bands = {
        for (final part in controller.library.parts) part.organizationId: part,
      }.values;
      final colors = {
        texts.colorRose: liedColor,
        texts.colorRed: const Color(0xff9c3b36),
        texts.colorOrange: const Color(0xff93511f),
        texts.colorGreen: const Color(0xff3c6b3f),
        texts.colorTeal: const Color(0xff24696b),
        texts.colorBlue: const Color(0xff2f5f95),
        texts.colorViolet: const Color(0xff64509a),
        texts.colorGrey: const Color(0xff5f5f5f),
      };
      return BandColors(
        part: bands.length == 1 ? bands.single : null,
        child: Scaffold(
          appBar: AppBar(title: Text(texts.looksTitle)),
          body: SafeArea(
            child: ListView(
              children: [
                for (final (mode, name, icon) in [
                  (ThemeMode.system, texts.modeDevice, Icons.brightness_auto),
                  (ThemeMode.light, texts.modeLight, Icons.light_mode),
                  (ThemeMode.dark, texts.modeDark, Icons.dark_mode),
                ])
                  _Option(
                    leading: Icon(icon),
                    name: name,
                    chosen: looks.mode == mode,
                    onTap: () => looks.chooseMode(mode),
                  ),
                const Divider(),
                // The web version turns with the browser.
                if (!kIsWeb) ...[
                  for (final (turning, name, icon) in [
                    (
                      Turning.landscape,
                      texts.turningLandscape,
                      Icons.stay_current_landscape,
                    ),
                    (
                      Turning.landscapeTurned,
                      texts.turningLandscapeTurned,
                      Icons.screen_rotation_alt,
                    ),
                    (
                      Turning.portrait,
                      texts.turningPortrait,
                      Icons.stay_current_portrait,
                    ),
                    (
                      Turning.device,
                      texts.turningDevice,
                      Icons.screen_rotation,
                    ),
                  ])
                    _Option(
                      leading: Icon(icon),
                      name: name,
                      chosen: turningOf(context) == turning,
                      onTap: () => looks.chooseTurning(turning),
                    ),
                  if (isLargeDevice(context))
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
                      child: Text(
                        texts.turningLarge,
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                    ),
                  const Divider(),
                ],
                _Option(
                  leading: bands.length == 1
                      ? _Swatch(
                          parseColor(bands.single.organizationColor) ??
                              liedColor,
                          brightness,
                        )
                      : const Icon(Icons.groups),
                  name: texts.colorOfBand,
                  chosen: looks.color == null,
                  onTap: () => looks.chooseColor(null),
                ),
                for (final MapEntry(key: name, value: color) in colors.entries)
                  _Option(
                    leading: _Swatch(color, brightness),
                    name: name,
                    chosen: looks.color == color,
                    onTap: () => looks.chooseColor(color),
                  ),
              ],
            ),
          ),
        ),
      );
    },
  );
}

/// The colour the way it comes out.
class _Swatch extends StatelessWidget {
  const _Swatch(this.color, this.brightness);

  final Color color;
  final Brightness brightness;

  @override
  Widget build(BuildContext context) => CircleAvatar(
    radius: 12,
    backgroundColor: liedTheme(brightness, color).colorScheme.primary,
  );
}

class _Option extends StatelessWidget {
  const _Option({
    required this.leading,
    required this.name,
    required this.chosen,
    required this.onTap,
  });

  final Widget leading;
  final String name;
  final bool chosen;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => ListTile(
    leading: leading,
    title: Text(name),
    // For those who cannot tell the colours apart, too.
    trailing: chosen ? const Icon(Icons.check) : null,
    selected: chosen,
    onTap: onTap,
  );
}
