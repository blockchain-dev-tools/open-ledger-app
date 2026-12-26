/// Platform-selected [ChainHostBridge]: web builds (design gallery) resolve to
/// the inert pure-Dart stub, while native builds bind Rust via `dart:ffi`.
library;

export 'chain_host_bridge_stub.dart'
    if (dart.library.ffi) 'chain_host_bridge_ffi.dart';
