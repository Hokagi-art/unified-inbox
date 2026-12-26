#!/usr/bin/env bash
# Does a release build actually start?
#
# Every proof so far ran the x86_64 debug APK on an emulator. A release build differs in ways a
# debug build hides: debuggable=false, the probe compiled out, Rust built with optimisations and
# symbols stripped. This leg installs the release APK, launches it, and reads what the device says
# instead of guessing. It proves only that it starts and stays up; the camera and a real scan are
# not in scope.

set -euo pipefail

mkdir -p proof
exec > >(tee proof/emulator.log) 2>&1

PACKAGE=dev.unifiedinbox.app
ACTIVITY="$PACKAGE/dev.unifiedinbox.app.MainActivity"
APK=$(ls apk/*.apk | head -1)

verdict() { echo "$1" | tee proof/verdict.txt; }

echo "step 1: installing the release APK"
adb install -r "$APK" || { verdict "verdict: NOT proven - the release APK would not install"; exit 1; }

echo "step 2: launching it as a phone would"
adb logcat -c || true
adb logcat > proof/logcat.txt 2>&1 &
LOGCAT_PID=$!
sleep 2
adb shell am start -W -n "$ACTIVITY" 2>&1 | tee proof/am-start.txt

echo "step 3: is the process still there 15 seconds later"
sleep 15
pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "pid: ${pid:-<none>}" | tee proof/pid.txt
adb exec-out screencap -p > proof/screen.png || true

echo "step 4: what the device said"
grep -E "FATAL|AndroidRuntime|Unable to load|UnsatisfiedLink|has died|Force finishing|ANativeActivity|RustStdoutStderr" proof/logcat.txt | tail -40 || true

alive=no
[ -n "${pid:-}" ] && alive=yes
fatal=no
grep -qE "FATAL EXCEPTION|Unable to load native library|UnsatisfiedLinkError|has died" proof/logcat.txt && fatal=yes

echo "checks: installed=yes started=yes alive_after_15s=$alive no_fatal_or_load_error=$([ "$fatal" = no ] && echo yes || echo no)"
if [ "$alive" = yes ] && [ "$fatal" = no ]; then
  verdict "verdict: proven (release build starts) - the release APK installed, launched as dev.unifiedinbox.app/.MainActivity, and the process was still alive 15 seconds later with no fatal exception and no library load failure. It does not prove the pairing screen renders or that the camera works."
  exit 0
fi
verdict "verdict: NOT proven - alive_after_15s=$alive no_fatal_or_load_error=$([ "$fatal" = no ] && echo yes || echo no); see proof/logcat.txt"
exit 1
