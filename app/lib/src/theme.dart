import 'package:material_ui/material_ui.dart';

/// Lied's colour, a muted pinkish purple, and its counterpart in the dark. The
/// tones derived from the first alone would be a glaring pink there.
const _accent = Color(0xff8b4a78);
const _accentInTheDark = Color(0xffcf9bbf);

/// How Lied looks, except for the music, which is black on white.
ThemeData liedTheme(Brightness brightness) {
  final scheme = ColorScheme.fromSeed(
    seedColor: _accent,
    brightness: brightness,
  );
  return ThemeData(
    colorScheme: brightness == Brightness.light
        ? scheme.copyWith(primary: _accent, onPrimary: Colors.white)
        : scheme.copyWith(
            primary: _accentInTheDark,
            onPrimary: const Color(0xff351a2d),
          ),
  );
}
