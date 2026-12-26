/// Platform-selected [UrBridge]: web builds (design gallery) resolve to the
/// inert pure-Dart stub, while native builds bind Rust BC-UR via `dart:ffi`.
library;

export 'ur_bridge_stub.dart'
    if (dart.library.ffi) 'ur_bridge_ffi.dart';
