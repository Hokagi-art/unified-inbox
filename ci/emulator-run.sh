#!/usr/bin/env bash
# Boot one emulator leg, run the app on it, and leave evidence behind whether it worked or not.
#
# This replaces handing the whole thing to the emulator-runner action, because that action hid the
# emulator's own output: a failed boot came back as "adb: device 'emulator-5554' not found" with no
# sign of why. Here the emulator is started by this script with its stdout and stderr in
# smoke/emulator.log, every check prints what it saw, and the result is written to smoke/result.json
# even when the boot never completes.
#
# Environment (all optional, set by the workflow):
#   LEG          name of the leg, written into the result        (default: leg)
#   API          Android API level of the system image            (default: 34)
#   IMAGE_KIND   google_apis or default                           (default: google_apis)
#   FONT_SCALE   value for system font_scale after boot           (default: 1.0)
#   WM_SIZE      "WxH" to force with `wm size` after boot         (default: unset)
#   WM_DENSITY   dpi to force with `wm density` after boot        (default: unset)
#   BOOT_TIMEOUT seconds to wait for sys.boot_completed           (default: 1200)

set -uo pipefail

LEG="${LEG:-leg}"
API="${API:-34}"
IMAGE_KIND="${IMAGE_KIND:-google_apis}"
FONT_SCALE="${FONT_SCALE:-1.0}"
WM_SIZE="${WM_SIZE:-}"
WM_DENSITY="${WM_DENSITY:-}"
BOOT_TIMEOUT="${BOOT_TIMEOUT:-1200}"

PACKAGE=dev.unifiedinbox.app
# The app's own activity: it extends NativeActivity so a scan result has somewhere to
# arrive. Launching the framework class by name fails with "Activity class does not exist".
ACTIVITY="$PACKAGE/dev.unifiedinbox.app.MainActivity"
AVD_NAME="leg-$LEG"

ANDROID_HOME="${ANDROID_HOME:-/usr/local/lib/android/sdk}"
export ANDROID_HOME ANDROID_SDK_ROOT="$ANDROID_HOME"
export PATH="$ANDROID_HOME/cmdline-tools/latest/bin:$ANDROID_HOME/platform-tools:$ANDROID_HOME/emulator:$PATH"

# Where the AVD lives, named explicitly rather than discovered. Run 51687643060 lost all thirteen
# legs at boot because `avdmanager create avd` reported success and wrote the AVD somewhere the
# emulator does not look, so `emulator -avd leg-api24` answered "Unknown AVD name". Both tools now
# read the same directory, and the create step says where the AVD landed.
export ANDROID_AVD_HOME="${ANDROID_AVD_HOME:-$HOME/.android/avd}"
mkdir -p "$ANDROID_AVD_HOME"

mkdir -p smoke
# Everything below lands in smoke/run.log as well as the job log, so the branch carries the story.
exec > >(tee smoke/run.log) 2>&1

RESULT="FAIL"
STAGE="start"
BOOTED=false
INSTALLED=false
LAUNCHED=false
ALIVE=false
CRASH=false
RESUMED=false
NOTE=""

finish() {
  local code=$?
  python3 - "$LEG" "$API" "$RESULT" "$STAGE" "$BOOTED" "$INSTALLED" "$LAUNCHED" "$ALIVE" "$CRASH" "$NOTE" <<'PY' || true
import json, sys, pathlib
leg, api, result, stage, booted, installed, launched, alive, crash, note = sys.argv[1:11]
def b(v): return v == "true"
out = {
    "leg": leg,
    "api": int(api),
    "result": result,
    "failed_at_stage": None if result == "PASS" else stage,
    "booted": b(booted),
    "installed": b(installed),
    "launched": b(launched),
    "alive_after_launch": b(alive),
    "crash_recorded": b(crash),
    "note": note,
}
pathlib.Path("smoke/result.json").write_text(json.dumps(out, indent=2) + "\n")
print("RESULT " + json.dumps(out))
PY
  echo "== $LEG finished: $RESULT (stage $STAGE) exit $code"
  exit $code
}
trap finish EXIT

fail() {
  STAGE="$1"
  NOTE="$2"
  RESULT="FAIL"
  echo "FAIL at $STAGE: $NOTE"
  diagnostics
  exit 1
}

diagnostics() {
  echo "== diagnostics =="
  echo "-- kernel: $(uname -a)"
  echo "-- cpus: $(nproc)"
  free -m || true
  df -h / /tmp "$HOME" 2>/dev/null | sed -n '1,6p'
  echo "-- /dev/kvm:"
  ls -l /dev/kvm 2>&1 || echo "   /dev/kvm is absent"
  echo "-- emulator accel check:"
  emulator -accel-check 2>&1 || echo "   accel-check failed"
  echo "-- adb devices:"
  adb devices -l 2>&1 || true
  echo "-- avd:"
  ls -l "$HOME/.android/avd" 2>&1 || true
  echo "-- emulator.log tail:"
  tail -60 smoke/emulator.log 2>/dev/null || echo "   (no emulator.log)"
}

# ---------------------------------------------------------------------------------------------
# 1. A system image for this API level, and an AVD to boot it.

STAGE="system-image"
INSTALLED_IMAGE=""
IMAGE_OUTPUT=""
for kind in "$IMAGE_KIND" default; do
  package="system-images;android-$API;$kind;x86_64"
  # The output is kept, not discarded: a leg that failed here once hid its own reason in
  # /dev/null and cost a whole round trip. If the install fails, the last lines say why.
  if IMAGE_OUTPUT=$(sdkmanager --install "$package" 2>&1); then
    INSTALLED_IMAGE="$package"
    break
  fi
  echo "$package is not available:"
  echo "$IMAGE_OUTPUT" | tail -5
done
if [ -z "$INSTALLED_IMAGE" ]; then
  echo "== installed packages:"
  sdkmanager --list_installed 2>&1 | tail -20 || true
  fail "system-image" "no x86_64 system image for API $API"
fi
echo "using $INSTALLED_IMAGE"

STAGE="avd-create"
AVD_OUTPUT=$(echo no | avdmanager create avd --force --name "$AVD_NAME" --package "$INSTALLED_IMAGE" \
  --device "pixel_5" --path "$ANDROID_AVD_HOME/$AVD_NAME.avd" 2>&1) || {
  echo "$AVD_OUTPUT" | tail -10
  echo "== device profiles available:"
  avdmanager list device 2>&1 | grep -E '^id:' | head -10 || true
  fail "avd-create" "avdmanager could not create $AVD_NAME"
}
echo "== avd directory: $ANDROID_AVD_HOME"
ls -l "$ANDROID_AVD_HOME" || true
if [ ! -f "$ANDROID_AVD_HOME/$AVD_NAME.ini" ]; then
  # avdmanager accepted the command but the ini is not where the emulator will look. Say where it
  # went, and put it where the emulator looks, instead of failing at boot with "Unknown AVD name".
  echo "the ini is not in $ANDROID_AVD_HOME; looking for it"
  FOUND_INI=$(find /home /root /usr/local/lib/android -name "$AVD_NAME.ini" -maxdepth 6 2>/dev/null | head -1)
  if [ -n "$FOUND_INI" ]; then
    echo "found $FOUND_INI"
    FOUND_DIR=$(dirname "$FOUND_INI")
    if [ "$FOUND_DIR" != "$ANDROID_AVD_HOME" ]; then
      mv "$FOUND_DIR/$AVD_NAME.ini" "$ANDROID_AVD_HOME/" 2>/dev/null || cp "$FOUND_INI" "$ANDROID_AVD_HOME/"
      if [ -d "$FOUND_DIR/$AVD_NAME.avd" ] && [ ! -d "$ANDROID_AVD_HOME/$AVD_NAME.avd" ]; then
        mv "$FOUND_DIR/$AVD_NAME.avd" "$ANDROID_AVD_HOME/"
      fi
    fi
  fi
fi
if [ ! -f "$ANDROID_AVD_HOME/$AVD_NAME.ini" ]; then
  echo "== avdmanager list avd:"
  avdmanager list avd 2>&1 | head -20 || true
  fail "avd-create" "the AVD $AVD_NAME was created somewhere the emulator does not look"
fi
sed -i "s|^path=.*|path=$ANDROID_AVD_HOME/$AVD_NAME.avd|" "$ANDROID_AVD_HOME/$AVD_NAME.ini" 2>/dev/null || true
echo "== $AVD_NAME.ini:"
cat "$ANDROID_AVD_HOME/$AVD_NAME.ini" || true

# ---------------------------------------------------------------------------------------------
# 2. Boot it. The emulator runs in the background with its own log, and the wait loop says how far
#    it got every 30 seconds so a timeout is diagnosable from the log alone.

STAGE="boot"
echo "== starting emulator for $INSTALLED_IMAGE"
emulator -avd "$AVD_NAME" \
  -no-window -no-audio -no-boot-anim -no-snapshot -no-metrics -wipe-data \
  -gpu swiftshader_indirect -memory 2048 -partition-size 2048 \
  > smoke/emulator.log 2>&1 &
EMULATOR_PID=$!
echo "emulator pid $EMULATOR_PID"

deadline=$(( $(date +%s) + BOOT_TIMEOUT ))
booted_at=""
while [ "$(date +%s)" -lt "$deadline" ]; do
  if ! kill -0 "$EMULATOR_PID" 2>/dev/null; then
    NOTE="the emulator process exited before boot completed"
    fail "boot" "$NOTE"
  fi
  state=$(adb get-state 2>/dev/null || true)
  completed=$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r' || true)
  if [ "$state" = "device" ] && [ "$completed" = "1" ]; then
    booted_at=$(( $(date +%s) - (deadline - BOOT_TIMEOUT) ))
    BOOTED=true
    break
  fi
  echo "  waiting: adb state='${state:-none}' sys.boot_completed='${completed:-none}' elapsed $(( $(date +%s) - (deadline - BOOT_TIMEOUT) ))s"
  sleep 30
done
[ "$BOOTED" = true ] || fail "boot" "sys.boot_completed never became 1 within ${BOOT_TIMEOUT}s"
echo "booted in ${booted_at}s"
adb shell input keyevent 82 >/dev/null 2>&1 || true   # dismiss the lock screen

# ---------------------------------------------------------------------------------------------
# 3. Make the leg what it says it is: animations off, and the screen or font it is testing.

STAGE="configure"
for s in window_animation_scale transition_animation_scale animator_duration_scale; do
  adb shell settings put global "$s" 0 >/dev/null 2>&1 || true
done
if [ -n "$WM_SIZE" ]; then
  adb shell wm size "$WM_SIZE" || fail "configure" "wm size $WM_SIZE was refused"
fi
if [ -n "$WM_DENSITY" ]; then
  adb shell wm density "$WM_DENSITY" || fail "configure" "wm density $WM_DENSITY was refused"
fi
adb shell settings put system font_scale "$FONT_SCALE" || fail "configure" "font_scale was refused"
sleep 2
echo "== screen: $(adb shell wm size | tr -d '\r') / $(adb shell wm density | tr -d '\r')"
echo "== font_scale: $(adb shell settings get system font_scale | tr -d '\r')"
echo "== android: $(adb shell getprop ro.build.version.release | tr -d '\r') (API $(adb shell getprop ro.build.version.sdk | tr -d '\r'))"

# ---------------------------------------------------------------------------------------------
# 4. Install, launch, and prove the app is running with a window.

STAGE="install"
APK=$(ls apk/*.apk 2>/dev/null | head -1)
[ -n "$APK" ] || fail "install" "no APK in apk/"
echo "== installing $APK ($(stat -c %s "$APK") bytes)"
timeout 300 adb install -r -g "$APK" || fail "install" "adb install returned non-zero or took longer than five minutes"
INSTALLED=true

STAGE="launch"
adb logcat -c >/dev/null 2>&1 || true
echo "== launching $ACTIVITY"
adb shell am start -W -n "$ACTIVITY" || echo "am start returned non-zero"
# Slint draws its first frame once the Rust side is up; give a cold emulator room for that.
sleep 25
LAUNCHED=true

STAGE="alive"
pid=$(adb shell pidof "$PACKAGE" 2>/dev/null | tr -d '\r' || true)
echo "== pid: ${pid:-none}"
if [ -n "$pid" ]; then ALIVE=true; fi
echo "== resumed:"
RESUMED_LINE=$(adb shell dumpsys activity activities 2>/dev/null | grep -E 'mResumedActivity|topResumedActivity' || true)
echo "${RESUMED_LINE:-(nothing resumed)}"
if echo "$RESUMED_LINE" | grep -q "$PACKAGE"; then RESUMED=true; fi
if adb logcat -d -b crash 2>/dev/null | grep -q "$PACKAGE"; then CRASH=true; fi
echo "== crash buffer: $( [ "$CRASH" = true ] && echo 'has a crash for the package' || echo 'clean' )"

STAGE="capture"
adb exec-out screencap -p > "smoke/screen.png" 2>/dev/null || true
adb exec-out screencap -p > "smoke/screen2.png" 2>/dev/null || true
echo "== screen.png $(stat -c %s smoke/screen.png 2>/dev/null || echo 0) bytes"
if cmp -s smoke/screen.png smoke/screen2.png; then
  echo "== two captures in a row are identical (stable frame)"
else
  echo "== two captures differ (animation or redraw)"
fi
adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || true
adb pull /sdcard/ui.xml smoke/ui.xml >/dev/null 2>&1 || true
[ -f smoke/ui.xml ] && echo "== ui.xml $(stat -c %s smoke/ui.xml) bytes"
adb logcat -d > smoke/logcat.txt 2>/dev/null || true
echo "== logcat lines: $(wc -l < smoke/logcat.txt 2>/dev/null || echo 0)"
adb logcat -d 2>/dev/null | grep -iE 'unifiedinbox|AndroidRuntime|FATAL|slint|GLES|EGL' | tail -40 || true

# --- the two things that keep breaking --------------------------------------
# A boot and a screenshot prove the app draws. These probes drive the parts that have actually
# failed: the folder strip moving off its axis, and back leaving the app instead of the thread.
# They are evidence, not assertions: the screenshots are what a person reads afterwards, and the
# one hard check is that the app is still alive at the end.
STAGE="probe-strip"
sizes=$(adb shell wm size 2>/dev/null | sed -n 's/.*: \([0-9]*\)x\([0-9]*\).*/\1 \2/p' | head -1)
W=$(echo "$sizes" | cut -d' ' -f1)
H=$(echo "$sizes" | cut -d' ' -f2)
if [ -z "$W" ] || [ -z "$H" ]; then W=1080; H=1920; fi
echo "== screen ${W}x${H}"
ROW_Y=$(( H * 30 / 100 ))
adb exec-out screencap -p > smoke/strip-before.png 2>/dev/null || true
adb shell input swipe $(( W * 75 / 100 )) "$ROW_Y" $(( W * 25 / 100 )) "$ROW_Y" 300 >/dev/null 2>&1 || true
sleep 1
adb exec-out screencap -p > smoke/strip-after-horizontal.png 2>/dev/null || true
adb shell input swipe $(( W / 2 )) $(( ROW_Y - 100 )) $(( W / 2 )) $(( ROW_Y + 100 )) 300 >/dev/null 2>&1 || true
sleep 1
adb exec-out screencap -p > smoke/strip-after-vertical.png 2>/dev/null || true

STAGE="probe-back"
THREAD_Y=$(( H * 42 / 100 ))
adb shell input tap $(( W / 2 )) "$THREAD_Y" >/dev/null 2>&1 || true
sleep 3
adb exec-out screencap -p > smoke/thread.png 2>/dev/null || true
adb shell input keyevent KEYCODE_BACK >/dev/null 2>&1 || true
sleep 3
adb exec-out screencap -p > smoke/after-back.png 2>/dev/null || true
pid_after=$(adb shell pidof "$PACKAGE" 2>/dev/null | tr -d '\r' || true)
echo "== after back: pid ${pid_after:-none}"
if [ -z "$pid_after" ]; then ALIVE=false; fi
adb logcat -d > smoke/logcat-after-probes.txt 2>/dev/null || true
grep -E 'back: |restore: ' smoke/logcat-after-probes.txt | tail -10 || true

if [ "$ALIVE" != true ]; then
  fail "alive" "the app is not running after launch"
fi
if [ "$CRASH" = true ]; then
  fail "alive" "a crash was recorded for $PACKAGE"
fi
# The question this stage asks is whether the app came up and stayed up, not whether its
# activity survived the back press. On API 24 to 30 back finishes the activity, so the package is
# absent from `dumpsys activity activities` afterwards while the process is still alive; requiring
# it there failed nine legs whose own log said "== after back: pid 4195" and "crash buffer: clean".
# Resume is therefore checked where it means something, right after launch.
if [ "$RESUMED" != true ]; then
  fail "alive" "the app never resumed after launch"
fi

# The picker has no accessibility node to tap: Slint's Android backend publishes none at all. So the
# app opens it on request, from a marker file in its own data directory that only a debug build
# reads. This proves the strip and the emoji glyphs on a device without guessing a pixel.
STAGE="probe-react"
# The leg cannot tap the reaction control: Slint's Android backend publishes no accessibility nodes.
# It also could not write a marker into the app's data directory, because run-as refused in every
# run on 25 December 2026. So the app is asked through the intent that starts it, which needs no
# permission and no debuggable package, and a debug build reads it.
#
# The probe runs on one level only, and every command is bounded: a screenshot is not worth a leg
# that hangs.
PROBE_API=33
if [ "$API" != "$PROBE_API" ]; then
  echo "== picker probe runs on api$PROBE_API only, skipping on api$API"
elif [ ! -f probe/unified-inbox-x86_64-debug.apk ]; then
  echo "== no debug APK was built, so the picker probe cannot run"
else
  echo "== installing the debug APK for the picker probe"
  adb uninstall "$PACKAGE" >/dev/null 2>&1 || true
  if timeout 180 adb install -r probe/unified-inbox-x86_64-debug.apk 2>&1 | tail -2; then
    timeout 30 adb logcat -c >/dev/null 2>&1 || true
    timeout 30 adb shell am force-stop "$PACKAGE" >/dev/null 2>&1 || true
    echo "== starting with --es test_action open_picker"
    timeout 60 adb shell am start -n "$ACTIVITY" --es test_action open_picker 2>&1 | tail -2 || true
    sleep 6
    adb exec-out screencap -p > smoke/react-open.png 2>/dev/null || true
    if [ -s smoke/react-open.png ]; then
      echo "== react-open.png $(wc -c < smoke/react-open.png) bytes"
    else
      echo "== react-open.png was not captured"
    fi
    # What the app says it received, so a failure names which way it failed.
    adb logcat -d 2>/dev/null | grep -F 'probe:' | tail -5 || echo "== the app logged nothing about the intent"
  else
    echo "== the debug APK did not install"
  fi
fi

STAGE="done"
RESULT="PASS"
NOTE="app running, screen captured, strip and back probes run"
exit 0
