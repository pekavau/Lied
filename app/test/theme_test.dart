import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lied_app/src/looks/theme.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  test('text and buttons are readable, whichever colour is chosen', () {
    final chosen = [
      liedColor,
      for (final strength in [0x00, 0x55, 0xaa, 0xff])
        for (final green in [0x00, 0x80, 0xff])
          for (final blue in [0x00, 0x55, 0xff])
            Color.fromARGB(0xff, strength, green, blue),
    ];
    for (final accent in chosen) {
      for (final brightness in Brightness.values) {
        final colors = liedTheme(brightness, accent).colorScheme;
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
            reason: '$what, $brightness, ${formatColor(accent)}',
          );
        }
      }
    }
  });

  test('a colour that can be read is taken as it is', () {
    const blue = Color(0xff1a5fb4);
    expect(liedTheme(Brightness.light, blue).colorScheme.primary, blue);
    expect(liedTheme(Brightness.light).colorScheme.primary, liedColor);
  });

  test('grey stays grey', () {
    for (final brightness in Brightness.values) {
      final colors = liedTheme(brightness, const Color(0xff5f5f5f)).colorScheme;
      for (final color in [colors.primary, colors.secondaryContainer]) {
        expect(HSLColor.fromColor(color).saturation, lessThan(0.05));
      }
    }
  });

  test('colours are read as the server writes them', () {
    expect(parseColor('#1a5fb4'), const Color(0xff1a5fb4));
    expect(formatColor(const Color(0xff005fb4)), '#005fb4');
    for (final wrong in [null, '', 'red', '1a5fb4', '#1a5fb', '#1a5fb4ff']) {
      expect(parseColor(wrong), isNull, reason: '$wrong');
    }
  });

  test('the console starts from the same colour', () {
    final server = File('../lied/src/domain/organization.rs');
    expect(
      server.readAsStringSync(),
      contains('DEFAULT_ACCENT_COLOR: &str = "${formatColor(liedColor)}"'),
    );
  });
}
