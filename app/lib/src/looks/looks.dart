import 'dart:convert';
import 'dart:developer' as developer;

import 'package:material_ui/material_ui.dart';

import '../device/device.dart';
import '../library/library.dart';
import 'theme.dart';
import 'turning.dart';

/// What the musician chose for this device. What they leave open, the band
/// decides, and then Lied.
class Looks extends ChangeNotifier {
  Looks(this._store);

  final IndexStore _store;
  Color? _color;
  ThemeMode _mode = ThemeMode.system;
  Turning? _turning;
  bool _loaded = false;
  bool _disposed = false;
  Future<void> _writing = Future.value();

  /// Null for the band's colour.
  Color? get color => _color;
  ThemeMode get mode => _mode;

  /// Null for what suits the device.
  Turning? get turning => _turning;

  /// False until the choices have been read, a moment after the start.
  bool get loaded => _loaded;

  /// The colour for music of [part]'s band, or for what belongs to no band.
  Color colorFor(Part? part) =>
      _color ?? parseColor(part?.organizationColor) ?? liedColor;

  Future<void> load() async {
    try {
      final text = await _store.read();
      if (text == null) return;
      final json = jsonDecode(text) as Map<String, dynamic>;
      _color = parseColor(json['color'] as String?);
      _mode = ThemeMode.values.asNameMap()[json['mode']] ?? ThemeMode.system;
      _turning = Turning.values.asNameMap()[json['turning']];
    } on Exception catch (e) {
      _log(e);
    } on TypeError catch (e) {
      _log(e);
    } finally {
      _loaded = true;
      if (!_disposed) notifyListeners();
    }
  }

  void chooseColor(Color? color) {
    _color = color;
    _changed();
  }

  void chooseMode(ThemeMode mode) {
    _mode = mode;
    _changed();
  }

  void chooseTurning(Turning turning) {
    _turning = turning;
    _changed();
  }

  void _changed() {
    notifyListeners();
    final color = _color;
    final text = jsonEncode({
      'color': color == null ? null : formatColor(color),
      'mode': _mode.name,
      'turning': _turning?.name,
    });
    // One after the other, so that the last choice is the one that stays.
    _writing = _writing.then((_) async {
      try {
        await _store.write(text);
      } on Exception catch (e) {
        _log(e);
      }
    });
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }

  static void _log(Object e) =>
      developer.log('the looks failed', name: 'lied', error: e.runtimeType);
}

/// Hands the [Looks] to every screen.
class LooksScope extends InheritedNotifier<Looks> {
  const LooksScope({super.key, required Looks looks, required super.child})
    : super(notifier: looks);

  static Looks of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<LooksScope>()!.notifier!;
}

/// Everything below has the colour of [part]'s band, unless the musician chose
/// one.
class BandColors extends StatelessWidget {
  const BandColors({
    super.key,
    required this.part,
    this.brightness,
    required this.child,
  });

  /// Any part of the band; null for what belongs to no band.
  final Part? part;

  /// Null for the one around it.
  final Brightness? brightness;
  final Widget child;

  @override
  Widget build(BuildContext context) => Theme(
    data: liedTheme(
      brightness ?? Theme.brightnessOf(context),
      LooksScope.of(context).colorFor(part),
    ),
    child: child,
  );
}
