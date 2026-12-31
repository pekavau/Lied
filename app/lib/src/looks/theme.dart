import 'package:material_ui/material_ui.dart';

/// Lied's colour, a muted pinkish purple. The server's console offers the same
/// one to start from (`DEFAULT_ACCENT_COLOR`).
const liedColor = Color(0xff8b4a78);

/// Reads `#rrggbb`; null if it is anything else.
Color? parseColor(String? text) {
  if (text == null || !RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(text)) return null;
  return Color(0xff000000 | int.parse(text.substring(1), radix: 16));
}

/// The form [parseColor] reads.
String formatColor(Color color) =>
    '#${(color.toARGB32() & 0xffffff).toRadixString(16).padLeft(6, '0')}';

/// How much two colours stand out from each other, from 1 to 21. Text needs
/// 4.5.
double contrast(Color a, Color b) {
  final (x, y) = (a.computeLuminance(), b.computeLuminance());
  return (x > y ? x + 0.05 : y + 0.05) / (x > y ? y + 0.05 : x + 0.05);
}

final _themes = <(Brightness, Color), ThemeData>{};

/// How Lied looks around [accent], whichever colour somebody chose: it is
/// adjusted until it can be read. The music is black on white regardless.
ThemeData liedTheme(Brightness brightness, [Color accent = liedColor]) =>
    _themes[(brightness, accent)] ??= _theme(brightness, accent);

ThemeData _theme(Brightness brightness, Color accent) {
  final color = HSLColor.fromColor(accent);
  final scheme = ColorScheme.fromSeed(
    seedColor: accent,
    brightness: brightness,
    // Otherwise a grey would come out in some colour.
    dynamicSchemeVariant: color.saturation < 0.08
        ? DynamicSchemeVariant.monochrome
        : DynamicSchemeVariant.tonalSpot,
  );
  if (brightness == Brightness.light) {
    // As chosen, or as much darker as it takes.
    var primary = color;
    while (contrast(primary.toColor(), scheme.surface) < 4.5) {
      primary = primary.withLightness(primary.lightness - 0.01);
    }
    return ThemeData(
      colorScheme: scheme.copyWith(
        primary: primary.toColor(),
        onPrimary: Colors.white,
      ),
    );
  }
  // Pale: a strong colour glares in the dark.
  var primary = color
      .withSaturation(color.saturation.clamp(0, 0.35))
      .withLightness(0.7);
  while (contrast(primary.toColor(), scheme.surface) < 7) {
    primary = primary.withLightness(primary.lightness + 0.01);
  }
  return ThemeData(
    colorScheme: scheme.copyWith(
      primary: primary.toColor(),
      onPrimary: primary.withLightness(0.14).toColor(),
    ),
  );
}
