import 'device.dart';
import 'memory_device.dart';

/// Keeps nothing, and must not store a login in the browser: the web version
/// will log in with a session.
Future<Device> openDevice() async => memoryDevice();
