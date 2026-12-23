// The Android application module.
//
// There is no Java or Kotlin source: the activity is android.app.NativeActivity and the whole app
// is the Rust cdylib built by cargo-ndk. `hasCode="false"` in the manifest is what makes that work.

plugins {
    id("com.android.application")
}

android {
    namespace = "dev.unifiedinbox.app"
    // Android 16 (API 36) is the target; minSdk 26 is Android 8.0. API 37 is what we want, but the
    // platform is not in the public SDK repository yet: `sdkmanager "platforms;android-37"` answers
    // "Failed to find package". Raising this to 37 is a one line change once it ships.
    compileSdk = 36
    // Only needed if Gradle itself has to build native code; the .so files come prebuilt.
    ndkVersion = "27.0.12077973"

    defaultConfig {
        applicationId = "dev.unifiedinbox.app"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs")

    buildTypes {
        release {
            // R8 shrinks and obfuscates; the app has no Java of its own, so the keep rules only
            // protect the Slint Java helper the Android backend injects.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            // Signing comes from the -Pandroid.injected.signing.* properties the CI job passes.
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        jniLibs.useLegacyPackaging = false
    }
}

// Convenience task: build the Rust side for the three ABIs the app ships.
tasks.register<Exec>("cargoNdkBuild") {
    workingDir = rootProject.projectDir
    commandLine(
        "cargo", "ndk",
        "-t", "arm64-v8a", "-t", "armeabi-v7a", "-t", "x86_64",
        "-o", "app/src/main/jniLibs",
        "build", "--release",
        "--manifest-path", "Cargo.toml",
    )
}
