# Flutter engine and plugin registrant
-keep class io.flutter.app.** { *; }
-keep class io.flutter.plugin.** { *; }
-keep class io.flutter.util.** { *; }
-keep class io.flutter.view.** { *; }
-keep class io.flutter.** { *; }
-keep class io.flutter.plugins.** { *; }
-dontwarn io.flutter.embedding.**

# Application entrypoints and launcher disguise aliases (AndroidManifest.xml)
-keep class app.openledger.mobile.** { *; }

# Vendored universal_ble Pigeon codec and BLE peripheral callbacks
-keep class com.navideck.universal_ble.** { *; }

# flutter_secure_storage & Google Tink reflection-instantiated keyset managers
-keep class com.it_nomads.fluttersecurestorage.** { *; }
-keep class com.google.crypto.tink.** { *; }
-dontwarn com.google.crypto.tink.**

# mobile_scanner / ML Kit barcode scanning
-keep class dev.steenbakker.mobile_scanner.** { *; }
-dontwarn com.google.mlkit.**
