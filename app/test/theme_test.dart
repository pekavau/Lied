import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/theme.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  test('text and buttons are readable in light and dark', () {
    double contrast(Color a, Color b) {
      final (x, y) = (a.computeLuminance(), b.computeLuminance());
      return (x > y ? x + 0.05 : y + 0.05) / (x > y ? y + 0.05 : x + 0.05);
    }

    for (final brightness in Brightness.values) {
      final colors = liedTheme(brightness).colorScheme;
      for (final (what, on, under) in [
        ('button', colors.onPrimary, colors.primary),
        ('text button', colors.primary, colors.surface),
        ('key', colors.onSecondaryContainer, colors.secondaryContainer),
        ('text', colors.onSurface, colors.surface),
        ('small text', colors.onSurfaceVariant, colors.surface),
        ('problem', colors.error, colors.surface),
      ]) {
        expect(
          contrast(on, under),
          greaterThanOrEqualTo(4.5),
          reason: '$what, $brightness',
        );
      }
    }
  });
}
