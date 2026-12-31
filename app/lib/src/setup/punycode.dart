/// A host name as DNS knows it: `höchst.at` becomes `xn--hchst-jua.at`.
/// `Uri` escapes such letters with percent signs instead, which no name server
/// understands.
String asciiHost(String host) => [
  for (final label in host.toLowerCase().split('.'))
    label.runes.every((c) => c < 0x80) ? label : 'xn--${_encode(label)}',
].join('.');

/// Punycode, RFC 3492, section 6.3.
String _encode(String label) {
  final input = label.runes.toList();
  final output = StringBuffer(
    String.fromCharCodes(input.where((c) => c < 0x80)),
  );
  final basic = output.length;
  if (basic > 0) output.write('-');

  var n = 0x80;
  var delta = 0;
  var bias = 72;
  var handled = basic;
  while (handled < input.length) {
    final next = input.where((c) => c >= n).reduce((a, b) => a < b ? a : b);
    delta += (next - n) * (handled + 1);
    n = next;
    for (final c in input) {
      if (c < n) delta++;
      if (c != n) continue;
      var q = delta;
      for (var k = 36; ; k += 36) {
        final t = (k - bias).clamp(1, 26);
        if (q < t) break;
        output.write(_digit(t + (q - t) % (36 - t)));
        q = (q - t) ~/ (36 - t);
      }
      output.write(_digit(q));
      bias = _adapt(delta, handled + 1, first: handled == basic);
      delta = 0;
      handled++;
    }
    delta++;
    n++;
  }
  return output.toString();
}

String _digit(int d) => String.fromCharCode(d < 26 ? 0x61 + d : 0x30 + d - 26);

int _adapt(int delta, int points, {required bool first}) {
  var d = first ? delta ~/ 700 : delta ~/ 2;
  d += d ~/ points;
  var k = 0;
  while (d > 455) {
    d ~/= 35;
    k += 36;
  }
  return k + 36 * d ~/ (d + 38);
}
