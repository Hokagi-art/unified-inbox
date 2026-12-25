#!/usr/bin/env bash
# Install the built APK on the emulator, launch it, and prove it is still running with a window up.
#
# This is the first time the app is executed anywhere: it was never run on a device when it was
# written, so the point of this script is to turn "it built" into "it started and drew something",
# and to leave the evidence (screenshot, logcat) behind when it did not.

set -euo pipefail

PACKAGE=dev.unifiedinbox.app
# The app's own activity: it extends NativeActivity so a scan result has somewhere to
# arrive. Launching the framework class by name fails with "Activity class does not exist".
ACTIVITY="$PACKAGE/dev.unifiedinbox.app.MainActivity"
APK=$(ls apk/*.apk | head -1)

echo "installing $APK"
adb install -r -g "$APK"

echo "launching $ACTIVITY"
adb logcat -c || true
adb shell am start -W -n "$ACTIVITY"

# Slint draws on the first frame after the Rust side starts; give it room on a slow emulator.
sleep 15

echo "process:"
adb shell pidof "$PACKAGE" || true

if ! adb shell pidof "$PACKAGE" | tr -d '\r' | grep -q .; then
  echo "FAIL: the app is not running after launch"
  adb logcat -d -t 500
  exit 1
fi

echo "resumed activity:"
adb shell dumpsys activity activities | grep -E 'mResumedActivity|topResumedActivity' || true

if ! adb shell dumpsys activity activities | grep -q "$PACKAGE"; then
  echo "FAIL: the app has no resumed activity, so it started and died or never showed a window"
  adb logcat -d -t 500
  exit 1
fi

if adb logcat -d -b crash | grep -q "$PACKAGE"; then
  echo "FAIL: a crash was recorded for $PACKAGE"
  adb logcat -d -b crash
  exit 1
fi

mkdir -p smoke
adb exec-out screencap -p > "smoke/screen-$(date +%s).png"
adb logcat -d > smoke/logcat.txt
echo "PASS: $PACKAGE is running with an activity resumed"
