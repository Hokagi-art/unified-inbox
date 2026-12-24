# Building the Android app by hand

What it takes to produce `unified-inbox-release-arm64.apk` on a bare Linux box, and the traps that
cost us a wrong APK on 24 Dec 2026. CI runs the same steps; the script is `ci/gitlab-build-apk.sh`.

## What the box needs

Nothing is installed by default: no JDK, no SDK, no NDK, no Gradle, no `javac`, no `adb`, no
emulator.

| Piece | Version used | Where it came from |
| --- | --- | --- |
| JDK | 17.0.21.1+2 (Temurin) | `api.adoptium.net/v3/binary/latest/17/ga/linux/x64/jdk/hotspot/normal/eclipse` |
| Gradle | 8.7 | `services.gradle.org/distributions/gradle-8.7-bin.zip` |
| SDK platform | `platforms;android-36` | `sdkmanager` (stable channel) |
| Build tools | `36.0.0` | `sdkmanager` |
| NDK | `30.0.16248370` | `sdkmanager` |
| Rust targets | `aarch64-linux-android` (also `armv7`, `x86_64` for other ABIs) | `rustup target add` |

`cargo-ndk` is **not** used. Its prebuilt binary needs a newer glibc than the Ubuntu images carry
(`GLIBC_2.39`), so it fails to start. Calling the NDK's own clang directly is three environment
variables and one `cargo build`.

## The native library

```bash
export JAVA_HOME=/path/to/jdk17
export ANDROID_HOME=/path/to/android-sdk
export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/30.0.16248370
T=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
export CC_aarch64_linux_android=$T/aarch64-linux-android24-clang
export AR_aarch64_linux_android=$T/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$T/aarch64-linux-android24-clang
export RUSTFLAGS="-C link-arg=-Wl,--no-as-needed -C link-arg=-lc++_shared"
cargo build --release --target aarch64-linux-android --manifest-path android/Cargo.toml
```

`CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER` is not optional. Without it cargo falls back to the
host `cc`, and the build dies with `/usr/bin/ld: ... unrecognized` and a wall of linker output that
says nothing about the real cause.

The first build compiles every dependency and takes a long time on one core; after that it is a
couple of minutes.

## The APK, and the trap that matters

```bash
cp android/target/aarch64-linux-android/release/libunified_inbox_app.so \
   android/app/src/main/jniLibs/arm64-v8a/
cp $ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so \
   android/app/src/main/jniLibs/arm64-v8a/
gradle --no-daemon -p android :app:assembleRelease -Punifiedinbox.abis=arm64-v8a
```

**Gradle does not compile the Rust crate.** It packages whatever sits in
`android/app/src/main/jniLibs/`. If you rebuild the library and forget that copy, Gradle reports
`BUILD SUCCESSFUL`, produces an APK, and the APK contains the *old* native library. Nothing warns
you. On 24 Dec 2026 this shipped an APK byte-identical to the previous one, with the md5 of the
earlier build, after a rebuild that had worked perfectly.

Never trust the build's success. Check the package:

```bash
python3 - <<'PY'
import zipfile, hashlib, pathlib
z = zipfile.ZipFile('android/app/build/outputs/apk/release/app-release.apk')
d = z.read('lib/arm64-v8a/libunified_inbox_app.so')
print(len(d), hashlib.md5(d).hexdigest())
print('expected string present:', 'some string only the new build has'.encode() in d)
PY
```

Compare that md5 with the library you just built (the packaged copy is a few bytes smaller because
Gradle strips symbols), and grep the packaged bytes for a string the new code added. A timestamp on
the APK proves nothing.

## API 37 and the compileSdk divergence

Android 17 (API 37) is the intended target, and the phone build does use `targetSdk = 37`. The
canary SDK channel publishes the platform as `platforms;android-37.0`, and its
`source.properties` declares:

```
AndroidVersion.ApiLevel=37.0
```

The decimal is the problem: the Android Gradle Plugin (8.5.2) parses that as a version string it
cannot resolve, and answers `Failed to find target with hash string 'android-37'` even when the
platform is on disk under that name. Renaming the directory and patching `package.xml` does not
help, because the value it chokes on is inside `source.properties`.

So CI builds against the stable `android-36` platform and keeps the target at 37 by passing the
property the Gradle file reads:

```bash
gradle :app:assembleRelease -Punifiedinbox.compileSdk=36
```

`android/app/build.gradle.kts` uses that property for both `compileSdk` and `targetSdk`; without it
both default to 37, which is what a machine with a working API 37 platform should use.

## Other facts worth knowing

- `minSdk = 24` (Android 7.0). The release APK is arm64 only and around 26 MB.
- There is no `/dev/kvm` on these boxes, so the emulator cannot run: **nothing here has ever
  launched the app**. Every claim about the app is "compiles, packages, and the UI renders on the
  desktop build of the same Slint code", never "runs on a phone".
- The toolchain download is about 4.6 GB. Budget disk before starting.
- Gradle's own directory is deliberately not cached in CI: a cache taken before `android-37`
  existed made every later run fail with `Failed to find target` while the platform sat on disk.
