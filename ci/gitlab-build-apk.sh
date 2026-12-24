#!/usr/bin/env bash
# Build the arm64 APK on a GitLab runner.
#
# The same steps this box needed by hand: JDK 17, Gradle 8.7, the SDK platform the
# build targets, the pinned NDK, the Rust Android target, and then the native
# library through the NDK's clang directly. cargo-ndk is deliberately not used: its
# prebuilt binary needs a newer glibc than the images carry, and the NDK clang call
# is three environment variables and one cargo build.
#
# Everything it downloads lives under $CI_PROJECT_DIR/.toolchain, which is cached, so
# the second build only pays for the compile.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TC="$ROOT/.toolchain"
NDK_VERSION="30.0.16248370"
PLATFORM="android-36"
BUILD_TOOLS="36.0.0"

mkdir -p "$TC"

# --- JDK 17 -------------------------------------------------------------------
if [ ! -d "$TC/jdk" ]; then
  echo "installing JDK 17"
  curl -sSL -o "$TC/jdk.tar.gz" \
    "https://api.adoptium.net/v3/binary/latest/17/ga/linux/x64/jdk/hotspot/normal/eclipse"
  mkdir -p "$TC/jdk"
  tar xf "$TC/jdk.tar.gz" -C "$TC/jdk" --strip-components=1
  rm -f "$TC/jdk.tar.gz"
fi
export JAVA_HOME="$TC/jdk"
export PATH="$JAVA_HOME/bin:$PATH"

# --- Gradle -------------------------------------------------------------------
if [ ! -d "$TC/gradle" ]; then
  echo "installing Gradle 8.7"
  curl -sSL -o "$TC/gradle.zip" "https://services.gradle.org/distributions/gradle-8.7-bin.zip"
  unzip -q "$TC/gradle.zip" -d "$TC"
  mv "$TC/gradle-8.7" "$TC/gradle"
  rm -f "$TC/gradle.zip"
fi

# --- Android SDK --------------------------------------------------------------
export ANDROID_HOME="$TC/android-sdk"
export ANDROID_SDK_ROOT="$ANDROID_HOME"
if [ ! -x "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" ]; then
  echo "installing the SDK command-line tools"
  curl -sSL -o "$TC/cmdline-tools.zip" \
    "https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip"
  mkdir -p "$ANDROID_HOME/cmdline-tools"
  unzip -q "$TC/cmdline-tools.zip" -d "$ANDROID_HOME/cmdline-tools"
  mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest"
  rm -f "$TC/cmdline-tools.zip"
fi
SDKMANAGER="$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager"
# `yes` gets SIGPIPE the moment sdkmanager has read enough, and with pipefail on that turns into
# exit 141 for the whole job. It is expected here, so it is tolerated on this line only.
set +o pipefail
yes | "$SDKMANAGER" --sdk_root="$ANDROID_HOME" --licenses > /dev/null || true
set -o pipefail
"$SDKMANAGER" --sdk_root="$ANDROID_HOME" \
  "platform-tools" "platforms;$PLATFORM" "build-tools;$BUILD_TOOLS" \
  "ndk;$NDK_VERSION"

# The build targets API 37, which the public repository does not carry yet; the
# canary channel names the package android-37.0 and the Gradle plugin looks for
# android-37, so the directory and its package.xml are renamed to match.
# Which platform to compile against. 37 is the phone build's target and ships only as a canary
# platform; 36 is public and is what CI uses, because the plugin here cannot resolve 37 on a clean
# machine. The APK from either installs and runs on Android 17.
COMPILE_SDK="${COMPILE_SDK:-36}"
echo "compile sdk: $COMPILE_SDK"

# The build targets API 37. The public repository does not carry it; the canary channel does,
# under the name android-37.0. The Gradle plugin looks for a platform whose source.properties
# reports ApiLevel 37 and whose package.xml calls itself platforms;android-37, so the directory is
# rebuilt from whatever the channel produced, every run, rather than trusted from the cache.
echo "platforms before: $(ls "$ANDROID_HOME/platforms" 2>/dev/null | tr '\n' ' ')"
if [ "$COMPILE_SDK" = "37" ]; then
  rm -rf "$ANDROID_HOME/platforms/android-37"
  "$SDKMANAGER" --sdk_root="$ANDROID_HOME" --channel=3 "platforms;android-37.0" "build-tools;37.0.0"
  src="$(ls -d "$ANDROID_HOME"/platforms/android-37* 2>/dev/null | head -1)"
  if [ -n "$src" ]; then
    echo "canary platform installed as: $src"
    echo "source.properties says:"
    cat "$src/source.properties" 2>/dev/null | head -8
    cp -r "$src" "$ANDROID_HOME/platforms/android-37"
    sed -i 's#platforms;android-37[^"<]*#platforms;android-37#g' "$ANDROID_HOME/platforms/android-37/package.xml"
    # ApiLevel is what the plugin matches on. If the channel wrote 37.0 there, it has to read 37.
    if [ -f "$ANDROID_HOME/platforms/android-37/source.properties" ]; then
      sed -i 's/^AndroidVersion\.ApiLevel=.*/AndroidVersion.ApiLevel=37/' \
        "$ANDROID_HOME/platforms/android-37/source.properties"
    fi
fi
if [ ! -f "$ANDROID_HOME/platforms/android-37/android.jar" ]; then
  echo "error: platforms/android-37 has no android.jar; what is installed:" >&2
  ls -la "$ANDROID_HOME/platforms" >&2
  exit 1
fi
fi
echo "platforms after: $(ls "$ANDROID_HOME/platforms" | tr '\n' ' ')"

# --- Rust Android target ------------------------------------------------------
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export PATH="$CARGO_HOME/bin:$PATH"
rustup target add aarch64-linux-android

# --- native library -----------------------------------------------------------
NDK="$ANDROID_HOME/ndk/$NDK_VERSION"
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
export ANDROID_NDK_HOME="$NDK"
export CC_aarch64_linux_android="$TOOLCHAIN/aarch64-linux-android24-clang"
export AR_aarch64_linux_android="$TOOLCHAIN/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$TOOLCHAIN/aarch64-linux-android24-clang"
# Skia is C++ and the loader only loads what DT_NEEDED names.
export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,--no-as-needed -C link-arg=-lc++_shared"

cargo build --release --target aarch64-linux-android --manifest-path "$ROOT/android/Cargo.toml"

JNI="$ROOT/android/app/src/main/jniLibs/arm64-v8a"
mkdir -p "$JNI"
cp "$ROOT/android/target/aarch64-linux-android/release/libunified_inbox_app.so" "$JNI/"
cp "$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so" "$JNI/"

# --- signing key ---------------------------------------------------------------
# Every APK he has installed is signed with the Android debug key that was generated on the build
# box, certificate SHA-256 35:4E:B1:2B:C9:A8:3B:9E:B1:13:27:40:99:E2:47:D3:ED:E9:D6:2C:12:AE:38:D3:15:B3:4D:CA:E8:C1:09:E1.
# A runner generates its own debug key otherwise, which signs an APK that cannot install over the
# one on his phone: Android refuses it and the only way forward is an uninstall, which takes his
# data. So the key comes from the CI variable and the job stops if it is missing.
if [ -z "${ANDROID_KEYSTORE_BASE64:-}" ]; then
  echo "ANDROID_KEYSTORE_BASE64 is not set: this build would be signed with a different key and could not install over the existing app." >&2
  exit 1
fi
mkdir -p "$HOME/.android"
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 -d > "$HOME/.android/debug.keystore"

# --- APK ----------------------------------------------------------------------
cd "$ROOT/android"
"$TC/gradle/bin/gradle" --no-daemon :app:assembleRelease \
  -Punifiedinbox.abis=arm64-v8a \
  -Punifiedinbox.compileSdk="$COMPILE_SDK"
cp app/build/outputs/apk/release/app-release.apk "$ROOT/unified-inbox-release-arm64.apk"
ls -l "$ROOT/unified-inbox-release-arm64.apk"

# --- the signer is the one his phone already trusts -----------------------------
# A build signed with the wrong key looks perfectly fine on a runner and refuses to install on the
# phone. This is the check that says the certificate is the one the installed app already has.
DIGEST="$("$ANDROID_HOME/build-tools/$BUILD_TOOLS/apksigner" verify --print-certs \
  "$ROOT/unified-inbox-release-arm64.apk" | sed -n 's/.*SHA-256 digest: //p' | head -1)"
echo "signer SHA-256: $DIGEST"
EXPECTED="354eb12bc9a83b9eb113274099e247d3ede9d62c12ae38d315b34dcae8c109e1"
if [ "$DIGEST" != "$EXPECTED" ]; then
  echo "signed with $DIGEST, not the key his installed app has ($EXPECTED); it would not install over it." >&2
  exit 1
fi
md5sum "$ROOT/unified-inbox-release-arm64.apk"
