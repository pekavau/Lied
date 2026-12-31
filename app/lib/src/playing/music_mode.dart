import 'dart:async';
import 'dart:developer' as developer;

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../device/device.dart';

/// While this is there, the screen stays on and belongs to the music alone.
///
/// Apart from the playing screen, because one collection may follow another:
/// the new screen starts before the old one ends, which would then turn off
/// what the new one has turned on.
class MusicMode extends StatefulWidget {
  const MusicMode({super.key, required this.device, required this.child});

  final Device device;
  final Widget child;

  @override
  State<MusicMode> createState() => _MusicModeState();
}

class _MusicModeState extends State<MusicMode> {
  @override
  void initState() {
    super.initState();
    unawaited(
      SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky),
    );
    unawaited(_keepAwake(true));
  }

  @override
  void dispose() {
    // The first for Android before 10, which does not know the second.
    unawaited(
      SystemChrome.setEnabledSystemUIMode(
        SystemUiMode.manual,
        overlays: SystemUiOverlay.values,
      ),
    );
    unawaited(SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge));
    unawaited(_keepAwake(false));
    super.dispose();
  }

  Future<void> _keepAwake(bool awake) async {
    try {
      await widget.device.keepAwake(awake);
    } on Exception catch (e) {
      developer.log('keeping awake failed', name: 'lied', error: e.runtimeType);
    }
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
