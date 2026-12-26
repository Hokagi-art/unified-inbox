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
    // API 37 ships only as a canary platform, and the Gradle plugin in use cannot resolve it on a
    // clean CI machine even when the platform is present. The phone build targets 37; a build
    // machine that cannot resolve it can pass -Punifiedinbox.compileSdk=36 and produce the same app
    // against the public platform, which installs and runs on his device exactly the same way.
    val sdkOverride = (findProperty("unifiedinbox.compileSdk") as String?)?.toIntOrNull()
    compileSdk = sdkOverride ?: 37
    // Only needed if Gradle itself has to build native code; the .so files come prebuilt.
    // Must match android/native-build.sh, which is where the NDK version is pinned. Gradle uses
    // this for the symbol stripping of the .so files; the compiling is done by that script.
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "dev.unifiedinbox.app"
        minSdk = 24
        targetSdk = sdkOverride ?: 37
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            // A build can narrow the ABIs with -Punifiedinbox.abis=arm64-v8a, which is how the arm64
            // only APK for a phone install is produced. The default is all three.
            val requested = (findProperty("unifiedinbox.abis") as String?)
                ?.split(',')
                ?.map { it.trim() }
                ?.filter { it.isNotEmpty() }
                ?: listOf("arm64-v8a", "armeabi-v7a", "x86_64", "x86")
            abiFilters += requested
        }
    }

    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs")

    buildTypes {
        release {
            // Debug signing for the test build: a release-signed APK would need the keystore, and
            // this build exists so it can be installed and opened, not shipped.
            signingConfig = signingConfigs.getByName("debug")
            // R8 stays off. The only Java in the app is the Slint helper the Android backend
            // injects, and a shrinker that removes a class nobody references from our own code
            // produces an APK that installs and then dies at launch. Size is not worth that
            // without a device to prove the shrunk build still runs.
            isMinifyEnabled = false
            isShrinkResources = false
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

    // Lint is not a gate for this build. `lintVitalReportRelease` is the one task that cannot
    // resolve a compileSdk the plugin does not know (API 37 ships only as a canary platform), and
    // it fails the release packaging before the APK is assembled. Reports are welcome from a build
    // machine that can resolve it; an installable APK matters more here.
    lint {
        checkReleaseBuilds = false
        abortOnError = false
    }

    packaging {
        jniLibs.useLegacyPackaging = false
    }
}

// Build the Rust side and package the C++ runtime.
//
// This task used to repeat the cargo-ndk command, and it drifted from the CI step: it was missing
// --platform 26 and the RUSTFLAGS that link libc++_shared, so a local build produced a different
// library from the one CI shipped. Both now call the same script, which is the only place the
// command, the ABI list and the NDK version are written down.
tasks.register<Exec>("cargoNdkBuild") {
    workingDir = rootProject.projectDir
    commandLine("bash", "native-build.sh")
}

dependencies {
    // The QR scanner: a capture activity that decodes and hands back the string, with the camera
    // permission asked at the moment of scanning. Chosen over ML Kit plus a custom preview because
    // this is one dependency and no preview code of our own.
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
    // The scanner's capture code calls androidx.core's ContextCompat and ActivityCompat, and its
    // published POM declares only zxing core: no androidx at all. Without this the app starts, draws,
    // and dies with NoClassDefFoundError the moment the scan button opens the camera. Declared here
    // rather than relying on the scanner to pull it in, because it never will.
    implementation("androidx.core:core:1.13.1")
}
