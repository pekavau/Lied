import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

/// Rules that would drift if they only lived in prose.
void main() {
  Set<String> keys(File arb) =>
      (jsonDecode(arb.readAsStringSync()) as Map<String, dynamic>).keys
          .where((key) => !key.startsWith('@'))
          .toSet();

  test('every language has every text', () {
    final files = Directory('lib/l10n')
        .listSync()
        .whereType<File>()
        .where((f) => f.path.endsWith('.arb'));
    final english = keys(File('lib/l10n/app_en.arb'));
    expect(files.length, greaterThan(1));
    for (final file in files) {
      expect(keys(file), english, reason: file.path);
    }
  });

  test('no text is written in the code', () {
    // A string literal with a letter of its own in it, given to a widget that shows it.
    final literal = RegExp(
      r'''(\bText(\.rich)?\(|\b(title|label|labelText|hintText|helperText|errorText|tooltip|message|semanticLabel):)\s*(const\s+)?r?['"][^'"]*[A-Za-z]''',
    );
    // Names of variables are not text.
    String withoutVariables(String code) =>
        code.replaceAll(RegExp(r'\$\{[^}]*\}|\$\w+'), '');
    bool hasText(String code) => literal.hasMatch(withoutVariables(code));
    expect(hasText("Text('Open')"), isTrue);
    expect(hasText("Text(\n  'Open',\n)"), isTrue);
    expect(hasText(r"Text('$count pieces')"), isTrue);
    expect(hasText(r"Text('${part.label} · $title')"), isFalse);
    expect(hasText('Text(Texts.of(context).open)'), isFalse);

    final offenders = [
      for (final file in Directory(
        'lib',
      ).listSync(recursive: true).whereType<File>())
        if (file.path.endsWith('.dart') &&
            !file.path.startsWith('lib/l10n/generated/'))
          for (final match in literal.allMatches(
            withoutVariables(file.readAsStringSync()),
          ))
            '${file.path}: ${match[0]}',
    ];
    expect(offenders, isEmpty, reason: 'put it into lib/l10n/app_*.arb');
  });

  test('the web version turns with the browser', () {
    final manifest = jsonDecode(
      File('web/manifest.json').readAsStringSync(),
    ) as Map<String, dynamic>;
    expect(manifest.keys, isNot(contains('orientation')));
  });

  test('the web version may load only from its own server', () {
    final page = File('web/index.html').readAsStringSync();
    final policy = RegExp('Content-Security-Policy" content="([^"]*)"')
        .firstMatch(page)?[1];
    expect(policy, startsWith("default-src 'self';"));
    expect(policy, isNot(contains('http')));
    expect(policy, isNot(contains('*')));
  });
}
