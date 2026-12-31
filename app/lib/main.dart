import 'package:flutter/widgets.dart';

import 'src/app.dart';
import 'src/device/open_device.dart';
import 'src/library/library_controller.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(LiedApp(controller: LibraryController(await openDevice())));
}
