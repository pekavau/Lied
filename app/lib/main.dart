import 'package:flutter/widgets.dart';

import 'src/app.dart';
import 'src/device/open_device.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(LiedApp(device: await openDevice()));
}
