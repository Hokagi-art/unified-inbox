#!/usr/bin/env bash
# Install the built APK, launch it, let it settle, then capture what is actually on the screen.
#
# Two kinds of evidence, because a screenshot alone can be a black frame and a text dump alone does
# not show layout: the PNG, and the uiautomator dump of the view tree. Both are printed here so the
# run log carries them, and both are saved for the artifacts branch.

set -euo pipefail

PACKAGE=dev.unifiedinbox.app
# The app's own activity: it extends NativeActivity so a scan result has somewhere to
# arrive. Launching the framework class by name fails with "Activity class does not exist".
ACTIVITY="$PACKAGE/dev.unifiedinbox.app.MainActivity"

# Create the evidence directory first: if anything below fails, the always() step that publishes
# it still has somewhere to look.
mkdir -p smoke

APK=$(ls apk/*.apk 2>/dev/null | head -1)
if [ -z "$APK" ]; then
  echo "FAIL: no APK in apk/, so there is nothing to install"
  exit 1
fi

echo "== installing $APK"
adb install -r -g "$APK"

echo "== launching $ACTIVITY"
adb logcat -c || true
adb shell am start -W -n "$ACTIVITY" || echo "am start returned non-zero"

# Slint draws the first frame after the Rust side starts. Give the emulator room, then let the
# screen settle so the capture is of a finished frame and not of the startup flash.
sleep 25

echo "== process"
adb shell pidof "$PACKAGE" || true
echo "== focused window"
adb shell dumpsys window 2>/dev/null | grep -E 'mCurrentFocus|mFocusedApp' || true

echo "== screen capture"
adb exec-out screencap -p > smoke/screen.png
echo "captured smoke/screen.png: $(stat -c %s smoke/screen.png) bytes"
# A png of a solid colour is small; say what it looks like in words too.
adb exec-out screencap -p > smoke/screen2.png
cmp -s smoke/screen.png smoke/screen2.png && echo "two captures in a row are identical (a stable frame)" || echo "two captures differ (animation or redraw)"

echo "== view tree"
adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || echo "uiautomator dump failed"
adb pull /sdcard/ui.xml smoke/ui.xml >/dev/null 2>&1 || true
if [ -f smoke/ui.xml ]; then
  echo "ui.xml: $(stat -c %s smoke/ui.xml) bytes"
  # Print the text and bounds of every node so the log shows what is on screen.
  python3 - <<'PY' || true
import re, pathlib
p = pathlib.Path('smoke/ui.xml')
if p.exists():
    xml = p.read_text(errors='replace')
    nodes = re.findall(r'<node[^>]*>', xml)
    print(f"{len(nodes)} nodes in the view tree")
    for n in nodes[:40]:
        text = re.search(r'text="([^"]*)"', n)
        cls = re.search(r'class="([^"]*)"', n)
        bounds = re.search(r'bounds="([^"]*)"', n)
        t = (text.group(1) if text else '')
        if t or (cls and 'Text' in cls.group(1)):
            print(f"  {cls.group(1) if cls else '?'} text={t!r} bounds={bounds.group(1) if bounds else '?'}")
PY
fi

echo "== logcat tail"
adb logcat -d | grep -iE 'unifiedinbox|AndroidRuntime|FATAL|libc |slint|GLES|EGL' | tail -40 || true

if ! adb shell pidof "$PACKAGE" | tr -d '\r' | grep -q .; then
  echo "FAIL: the app is not running any more"
  exit 1
fi
echo "PASS: the app is running and the screen was captured"
