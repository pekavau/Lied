import 'dart:async';
import 'dart:developer' as developer;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import 'looks.dart';

/// Whether the app turns with the device.
enum Turning {
  landscape([DeviceOrientation.landscapeLeft]),

  /// The other way up, because holders differ.
  landscapeTurned([DeviceOrientation.landscapeRight]),
  portrait([DeviceOrientation.portraitUp]),

  /// Whatever the device does with any other app.
  device([]);

  const Turning(this.orientations);

  /// One at most: with both landscapes the page would turn over as soon as the
  /// instrument is raised or lowered.
  final List<DeviceOrientation> orientations;
}

/// Tablets and unfolded phones. Android 16 and later lets no app fix the
/// orientation there.
bool isLargeDevice(BuildContext context) {
  // The display, because the window may be only a part of it.
  final display = View.of(context).display;
  return display.size.shortestSide / display.devicePixelRatio >= 600;
}

/// How the app turns on this device. Until the musician chooses, a phone stays
/// in landscape: on the march the instrument points anywhere.
Turning turningOf(BuildContext context) =>
    LooksScope.of(context).turning ??
    (isLargeDevice(context) ? Turning.device : Turning.landscape);

/// Applies [turningOf] to the whole app, if it is installed. A browser turns as
/// it likes, and the size of its display is not measured in the same way.
class TurningLock extends StatefulWidget {
  const TurningLock({super.key, required this.child});

  final Widget child;

  @override
  State<TurningLock> createState() => _TurningLockState();
}

class _TurningLockState extends State<TurningLock> with WidgetsBindingObserver {
  Turning? _applied;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _apply();
  }

  /// A phone may have been unfolded.
  @override
  void didChangeMetrics() => _apply();

  void _apply() {
    if (kIsWeb) return;
    // Otherwise it would turn first one way and then the other.
    if (!LooksScope.of(context).loaded) return;
    final turning = turningOf(context);
    if (turning == _applied) return;
    _applied = turning;
    unawaited(_set(turning));
  }

  Future<void> _set(Turning turning) async {
    try {
      await SystemChrome.setPreferredOrientations(turning.orientations);
    } on Exception catch (e) {
      developer.log('turning failed', name: 'lied', error: e.runtimeType);
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
