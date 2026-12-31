/// Picks the [Device] for where the app runs: installed, or in a browser.
library;

export 'open_device_installed.dart'
    if (dart.library.js_interop) 'open_device_web.dart';
