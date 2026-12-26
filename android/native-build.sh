#!/usr/bin/env bash
# The native build, in one place.
#
# Both entry points call this file, so a local build and CI cannot drift apart again:
#   - Gradle:  ./gradlew :app:cargoNdkBuild   (the Exec task just runs this script)
#   - CI:      bash android/native-build.sh
#
# What it does, and why each part is here:
#   - pins the NDK by version instead of taking whatever the runner image happens to carry, and
#     stops with a clear message when that version is not installed. The version is r30 because the
#     undefined __hash_memory reference comes from skia-safe's prebuilt C++ archive, not from our
#     own code, and that archive was built with a newer libc++ than r27 ships;
#   - exports ANDROID_NDK_HOME so cargo-ndk compiles with exactly that NDK;
#   - links the C++ runtime by name (--no-as-needed -lc++_shared) because Skia is C++ and the
#     loader only loads a library that DT_NEEDED names. Without this the app installed and died at
#     launch with "cannot locate symbol __ZNSt6__ndk113__hash_memoryEPKvm";
#   - copies libc++_shared.so out of the same NDK, per ABI, so the runtime next to the library is
#     the one the compiler expected. Copying it from a different NDK is how the APK once shipped an
#     r27-beta1 runtime beside an r27d build, which has no __hash_memory at all;
#   - uses --platform 26 to match minSdk, because Skia's C++ calls strtof_l / strtod_l, which only
#     exist from API 26.

set -euo pipefail

NDK_VERSION="${NDK_VERSION:-30.0.16248370}"
ANDROID_HOME="${ANDROID_HOME:-/usr/local/lib/android/sdk}"

# GitHub's runner images export ANDROID_NDK_HOME pointing at the NDK they happen to ship
# (27.3.13750724 at the time of writing). That silently overrode the pin below: the build printed
# the pinned version while compiling with r27 and shipped r27's libc++_shared.so, which does not
# define __hash_memory. Only honour ANDROID_NDK_HOME when it is the pinned version.
if [ -n "${ANDROID_NDK_HOME:-}" ] && [ "$(basename "$ANDROID_NDK_HOME")" != "$NDK_VERSION" ]; then
  echo "native build: ignoring ANDROID_NDK_HOME=$ANDROID_NDK_HOME, the pin is $NDK_VERSION"
  unset ANDROID_NDK_HOME
fi

NDK="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/$NDK_VERSION}"
ABIS="${ABIS:-arm64-v8a armeabi-v7a x86_64 x86}"

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"   # .../android
repo="$(dirname "$here")"

# The toolchain directory is named for the machine it runs on: linux-x86_64 on CI and on Linux,
# darwin-x86_64 on a Mac. Hardcoding the Linux name made the script claim the NDK was missing on a
# macOS runner where it was installed and found, which is what stopped the arm64 build three times.
PREBUILT=""
for candidate in "$NDK"/toolchains/llvm/prebuilt/*; do
  if [ -x "$candidate/bin/clang" ]; then PREBUILT="$candidate"; break; fi
done

if [ -z "$PREBUILT" ]; then
  echo "error: NDK $NDK_VERSION has no usable toolchain at $NDK" >&2
  echo "       install it with: sdkmanager \"ndk;$NDK_VERSION\"" >&2
  echo "       or set ANDROID_NDK_HOME to the NDK you want to use" >&2
  exit 1
fi

export ANDROID_NDK_HOME="$NDK"
# Keep any RUSTFLAGS the caller set, and add the C++ runtime link.
#
# -z defs is deliberately NOT here. It was tried on ci/pin-ndk and it stops the build:
#   ld.lld: error: undefined symbol: std::__ndk1::__hash_memory(void const*, unsigned long)
# even though -lc++_shared is on the same link line, so lld does not resolve that reference from
# the runtime it finds. The same configuration without -z defs produced the run 26 library that
# launches on API 34 and API 36, so the flag cannot be a gate until the link names the exact
# libc++_shared.so that ships in the APK. The equivalent check runs after the build instead: the
# CI step compares every undefined C++ symbol in the app library against the runtime's exports.
export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,--no-as-needed -C link-arg=-lc++_shared"

echo "native build: NDK $NDK_VERSION at $NDK"
"$PREBUILT/bin/clang" --version | head -2

targets=()
for abi in $ABIS; do targets+=(-t "$abi"); done

# Release unless asked otherwise. The one caller that asks for debug is the sealed-proof leg: the
# create-account intent it drives is behind `debug_assertions`, so a release Rust library ships the
# stub that reads no intent, and the app then runs with its window up and never sees the request.
PROFILE="${PROFILE:-release}"
profile_args=()
if [ "$PROFILE" = "release" ]; then
  profile_args+=(--release)
elif [ "$PROFILE" != "debug" ]; then
  echo "error: PROFILE must be release or debug, got $PROFILE" >&2
  exit 1
fi

echo "native build: ABIs $ABIS, platform 26, profile $PROFILE"
cargo ndk "${targets[@]}" --platform 26 \
  -o "$here/app/src/main/jniLibs" \
  build "${profile_args[@]}" --manifest-path "$here/Cargo.toml"

# Ship the C++ runtime from the same NDK that just compiled the code.
for abi in $ABIS; do
  case "$abi" in
    arm64-v8a) triple=aarch64-linux-android ;;
    armeabi-v7a) triple=arm-linux-androideabi ;;
    x86_64) triple=x86_64-linux-android ;;
    x86) triple=i686-linux-android ;;
    *) echo "error: unknown ABI $abi" >&2; exit 1 ;;
  esac
  src="$PREBUILT/sysroot/usr/lib/$triple/libc++_shared.so"
  if [ ! -f "$src" ]; then
    echo "error: $src is missing from NDK $NDK_VERSION" >&2
    exit 1
  fi
  cp "$src" "$here/app/src/main/jniLibs/$abi/libc++_shared.so"
  echo "native build: $abi got libc++_shared.so ($(wc -c < "$src" | tr -d ' ') bytes)"
done

# ls rather than find -printf: the latter is GNU-only and a Mac has the BSD find.
ls -l "$here/app/src/main/jniLibs"/*/*.so 2>/dev/null | awk '{print $NF, $5, "bytes"}'

# Where the undefined C++ symbol actually comes from. Skia is C++ and ships as a prebuilt archive; if
# that archive is what references a libc++ symbol, then the NDK above has to be one whose libc++
# provides it. Print the evidence instead of arguing about it later.
echo "native build: which C++ archive references __hash_memory"
found=0
# This block is evidence, not a gate, so nothing in it may fail the build. A Mac's ar cannot read a
# GNU-format archive and exits non-zero, and a Mac has no readelf at all: the first of those stopped
# the arm64 build after the Rust library had already linked, which reads as an app failure and is
# not one. Use the NDK's own llvm-ar and llvm-readelf when they are there, and let every step fail
# quietly.
AR_TOOL=ar
READELF_TOOL=readelf
if [ -x "$PREBUILT/bin/llvm-ar" ]; then AR_TOOL="$PREBUILT/bin/llvm-ar"; fi
if [ -x "$PREBUILT/bin/llvm-readelf" ]; then READELF_TOOL="$PREBUILT/bin/llvm-readelf"; fi
for a in $(find "$repo/target" "$here/target" -name 'libskia*.a' 2>/dev/null | head -5); do
  found=1
  hits=$(nm -A "$a" 2>/dev/null | grep -c 'U _ZNSt6__ndk113__hash_memoryEPKvm' || true)
  echo "  $a: $hits undefined reference(s) to __hash_memory"
  member=$("$AR_TOOL" t "$a" 2>/dev/null | head -1 || true)
  if [ -n "$member" ]; then
    tmp=$(mktemp -d)
    ( cd "$tmp" && "$AR_TOOL" x "$a" "$member" 2>/dev/null; "$READELF_TOOL" -p .comment "$member" 2>/dev/null | sed -n '2,3p' ) || true
    rm -rf "$tmp"
  fi
done
if [ "$found" -eq 0 ]; then echo "  (no libskia*.a found under $repo/target or $here/target)"; fi
# The gate that -z defs was meant to be, done after the link instead of during it: every C++ symbol
# the app library leaves undefined has to be exported by the libc++_shared.so that sits next to it
# in the APK. This is the check that would have caught the APK that installed and died on
# __hash_memory, and it does not depend on which runtime the linker happened to find.
status=0
for abi in $ABIS; do
  lib="$here/app/src/main/jniLibs/$abi/libunified_inbox_app.so"
  rt="$here/app/src/main/jniLibs/$abi/libc++_shared.so"
  [ -f "$lib" ] || { echo "error: $lib is missing" >&2; exit 1; }
  [ -f "$rt" ] || { echo "error: $rt is missing" >&2; exit 1; }
  checked=0
  missing=0
  while IFS= read -r sym; do
    [ -n "$sym" ] || continue
    checked=$((checked + 1))
    if ! nm -D --defined-only "$rt" 2>/dev/null | awk '{print $NF}' | grep -qx "$sym"; then
      echo "error: $abi: $sym is undefined in the app library and the shipped runtime does not export it" >&2
      missing=$((missing + 1))
      status=1
    fi
  done <<EOF
$(nm -D --undefined-only "$lib" 2>/dev/null | awk '{print $NF}' | grep '^_ZNSt6__ndk1' || true)
EOF
  echo "native build: $abi symbol gate: $checked C++ symbols undefined in the app library, $missing missing from the runtime"
done
if [ "$status" -ne 0 ]; then
  echo "error: the app library references C++ symbols the shipped runtime does not define" >&2
  exit 1
fi

echo "native build: done"

