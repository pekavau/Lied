import 'device.dart';
import 'memory_device.dart';

/// Keeps nothing yet; the app's folder and the key store come with #159.
Future<Device> openDevice() async => memoryDevice();
