import java.io.FileInputStream
import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

// Release signing material is read from android/key.properties when it exists.
// Both key.properties and the keystore are git-ignored; CI or release builders
// supply them outside Git. Release builds NEVER silently fall back to the debug
// key — local development must explicitly opt in with
// `-PallowDebugReleaseSigning=true` or `OPEN_LEDGER_ALLOW_DEBUG_RELEASE_SIGNING=true`.
val keystorePropertiesFile = rootProject.file("key.properties")
val keystoreProperties = Properties().apply {
    if (keystorePropertiesFile.exists()) {
        FileInputStream(keystorePropertiesFile).use { load(it) }
    }
}
val allowDebugReleaseSigning =
    (project.findProperty("allowDebugReleaseSigning")?.toString()?.toBoolean() == true) ||
        (System.getenv("OPEN_LEDGER_ALLOW_DEBUG_RELEASE_SIGNING")?.toBoolean() == true)

android {
    namespace = "app.openledger.mobile"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "app.openledger.mobile"
        // flutter_secure_storage (ADR-007) needs API 24+.
        minSdk = maxOf(flutter.minSdkVersion, 24)
        targetSdk = flutter.targetSdkVersion
        versionCode = flutter.versionCode
        versionName = flutter.versionName
        // Native Rust crypto SDK is packaged for arm64-v8a; restrict APK ABIs
        // so unsupported architectures never install an APK missing libopen_ledger_crypto.so.
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    signingConfigs {
        if (keystorePropertiesFile.exists()) {
            create("release") {
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
                storeFile = file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
            }
        }
    }

    buildTypes {
        release {
            // Enable R8 code shrinking/obfuscation and resource shrinking.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            signingConfig = when {
                keystorePropertiesFile.exists() -> signingConfigs.getByName("release")
                allowDebugReleaseSigning -> signingConfigs.getByName("debug")
                else -> null
            }
        }
    }
}

gradle.taskGraph.whenReady {
    val buildingRelease = allTasks.any { task ->
        val name = task.name.lowercase()
        (name.contains("assemblerelease") || name.contains("bundlerelease")) &&
            task.project.path == ":app"
    }
    if (buildingRelease && !keystorePropertiesFile.exists() && !allowDebugReleaseSigning) {
        throw GradleException(
            "Release signing is not configured: android/key.properties is missing. " +
                "Configure a release keystore in android/key.properties, or for local " +
                "development only pass -PallowDebugReleaseSigning=true " +
                "(or set OPEN_LEDGER_ALLOW_DEBUG_RELEASE_SIGNING=true)."
        )
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}
