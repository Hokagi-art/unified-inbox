#!/usr/bin/env bash
# Does the scanner's camera path reach a class the APK does not carry?
#
# The scanner library's published POM declares only zxing core, while its capture code calls
# androidx.core's ContextCompat and ActivityCompat. A debug build is used because the probe that
# opens the scanner from an intent is behind debug_assertions, and the emulator has no camera, which
# is fine: the missing class is reached before any camera is opened.
#
# This script records what happened rather than what should happen, so the same leg run before and
# after a fix gives the two answers in the same words.

set -euo pipefail

mkdir -p proof
exec > >(tee proof/probe.log) 2>&1

PACKAGE=dev.unifiedinbox.app
ACTIVITY="$PACKAGE/dev.unifiedinbox.app.MainActivity"
APK=$(ls apk/*.apk | head -1)

echo "step 1: installing the debug APK"
adb install -r "$APK" || { echo "verdict: NOT proven - the APK would not install" | tee proof/verdict.txt; exit 1; }

echo "step 2: what the device is"
adb shell getprop ro.build.version.sdk | tee proof/sdk.txt
adb shell getprop ro.product.cpu.abi | tee -a proof/sdk.txt
uname -m | tee -a proof/sdk.txt

# The camera permission is asked for at the moment of scanning, so without this the system dialog
# sits on top of the capture screen and both the screenshot and the next start land on the dialog
# instead of the app. Granting it here is what the person does with one tap on the phone.
adb shell pm grant "$PACKAGE" android.permission.CAMERA 2>&1 | tee proof/grant.txt || true
# The probe hands the decode a file path in shared storage, which a real picker does not need: the
# picker grants its own read on the item it returns. Without this the app cannot open the pushed
# file and the run would report "that image could not be read" for the wrong reason.
adb shell pm grant "$PACKAGE" android.permission.READ_MEDIA_IMAGES 2>&1 | tee -a proof/grant.txt || true
adb shell pm grant "$PACKAGE" android.permission.READ_EXTERNAL_STORAGE 2>&1 | tee -a proof/grant.txt || true

echo "step 2b: the picture route"
# A QR image is pushed to the device and handed to the app's own decode, which is the same code the
# photo picker's result goes through. The payload is a well formed pairing link with zeroed ids: the
# decode is what is being proven, and a claim for it would only fail at the relay.
adb push ci/probe-qr.png /sdcard/Download/probe-qr.png 2>&1 | tee proof/push.txt || true
adb shell ls -l /sdcard/Download/probe-qr.png 2>&1 | tee -a proof/push.txt || true

echo "step 3: starting the app with the scanner probe"
adb logcat -c || true
adb logcat > proof/logcat.txt 2>&1 &
sleep 2
adb shell am force-stop "$PACKAGE" || true
sleep 1
adb shell am start -W -S -n "$ACTIVITY" --es test_action open_scanner 2>&1 | tee proof/am-start.txt
# The capture screen opens about a second later and can close on its own when the camera has nothing
# to show, so the screenshot is taken early rather than at the end of the step.
sleep 4
adb exec-out screencap -p > proof/screen-capture.png || true
echo "capture screenshot bytes: $(wc -c < proof/screen-capture.png 2>/dev/null || echo 0)" | tee proof/screen-capture-bytes.txt
adb shell dumpsys activity activities 2>/dev/null | grep -E 'ResumedActivity|topResumedActivity' | head -3 | tee proof/capture-focus.txt || true
sleep 8

pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "pid: ${pid:-<none>}" | tee proof/pid.txt

echo "step 3c: the same app, started to decode the pushed picture"
adb shell am force-stop "$PACKAGE" || true
sleep 1
adb logcat -c || true
adb logcat > proof/logcat-photo.txt 2>&1 &
sleep 2
# The picture ships in the app's own assets (android/app/src/debug/assets), so it is a real PNG file
# on the device read through the same decode a picked photo takes, with no storage permission and
# nothing in shared storage to argue with.
adb shell am start -W -S -n "$ACTIVITY" --es test_action decode_asset --es asset_name probe-qr.png 2>&1 | tee proof/am-start-photo.txt
sleep 10
photo_pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "photo pid: ${photo_pid:-<none>}" | tee proof/photo-pid.txt
adb exec-out screencap -p > proof/screen-photo.png || true
grep -E 'probe: decode_asset|probe: decode_image|scanner:|join|pairing|NoClassDefFoundError|UnsatisfiedLink|FATAL|AndroidRuntime|qr photo' proof/logcat-photo.txt \
  | tail -40 | tee proof/photo-lines.txt || true
decoded=no
grep -q 'scanner: got a code' proof/logcat-photo.txt && decoded=yes
photo_alive=no
[ -n "${photo_pid:-}" ] && photo_alive=yes
echo "photo checks: decoded=$decoded alive_after_10s=$photo_alive" | tee proof/photo-checks.txt

echo "step 3b: what the capture screen looks like"
# The emulator runs a fake back camera, so the preview draws. The screenshot is the only honest way
# to see which way round it is; the orientation line says what the system thinks as well.
adb exec-out screencap -p > proof/screen-scanner.png || true
adb shell dumpsys window 2>/dev/null | grep -E 'mCurrentFocus|mFocusedApp' | head -3 | tee -a proof/orientation.txt || true
echo "scanner screenshot bytes: $(wc -c < proof/screen-scanner.png 2>/dev/null || echo 0)" | tee proof/screen-scanner-bytes.txt
adb shell dumpsys activity activities 2>/dev/null | grep -E 'mRequestedOrientation|ResumedActivity|topResumedActivity' | head -5 | tee proof/orientation.txt || true
adb shell dumpsys window displays 2>/dev/null | grep -E 'cur=|app=|mCurrentRotation|rotation' | head -5 | tee -a proof/orientation.txt || true

echo "step 4: the lines that decide it"
grep -E 'NoClassDefFoundError|ClassNotFoundException|ContextCompat|ActivityCompat|CAMERA|requestPermissions|permission|Probe|probe:|FATAL|UnifiedInbox' proof/logcat.txt \
  | tail -60 | tee proof/scanner-lines.txt || true

missing=no
grep -q 'NoClassDefFoundError' proof/logcat.txt && missing=yes
named=no
grep -qE 'ContextCompat|ActivityCompat' proof/logcat.txt && named=yes
permission=no
grep -qE 'CAMERA|requestPermissions|permission' proof/logcat.txt && permission=yes
alive=no
[ -n "${pid:-}" ] && alive=yes

echo "checks: installed=yes missing_class=$missing androidx_named=$named permission_path=$permission alive_after_12s=$alive" | tee proof/checks.txt

if [ "$missing" = yes ]; then
  verdict="verdict: the scanner path reached a class this APK does not carry - NoClassDefFoundError in logcat, androidx_named=$named. The camera path cannot work in this build."
elif [ "$permission" = yes ]; then
  verdict="verdict: the scanner path ran and asked for the camera permission with no missing class - missing_class=no androidx_named=$named alive_after_12s=$alive. The emulator has no camera, so what it proves is that the classes are there and the permission path is reachable, not that a code decodes."
else
  verdict="verdict: the scanner path did not run - no missing class and no permission request in logcat. alive_after_12s=$alive. See proof/logcat.txt for what the app did instead."
fi
echo "$verdict" | tee proof/verdict.txt
