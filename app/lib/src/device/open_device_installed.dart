import 'dart:io';

import 'package:path_provider/path_provider.dart';

import 'device.dart';
import 'files.dart';
import 'key_store_login.dart';

/// An installed app: files in its own folder, the login in the key store.
Future<Device> openDevice() async {
  final folder = (await getApplicationSupportDirectory()).uri;
  return Device(
    music: FileMusicStore(Directory.fromUri(folder.resolve('music/'))),
    index: FileIndexStore(File.fromUri(folder.resolve('library.json'))),
    login: const KeyStoreLogin(),
  );
}
