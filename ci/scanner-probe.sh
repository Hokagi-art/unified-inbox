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

echo "step 3d: the photo picker's round trip"
# The phone this is for destroyed the activity while the picker was in front, and the Slint backend
# ended the app on that destroy: the user came back to a cold start and the picked photo went to a
# dead instance. "Don't keep activities" reproduces exactly that on an emulator - the activity is
# destroyed the moment the picker covers it - so this step turns it on and walks the round trip.
adb shell settings put global always_finish_activities 1 2>&1 | tee proof/finish-activities.txt || true
adb shell rm -f /sdcard/Download/zajel-boot-log.txt 2>&1 | tee -a proof/finish-activities.txt || true
adb shell am force-stop "$PACKAGE" || true
sleep 1
adb logcat -c || true
adb logcat > proof/logcat-picker.txt 2>&1 &
sleep 2
adb shell am start -W -S -n "$ACTIVITY" --es test_action open_photo_picker 2>&1 | tee proof/am-start-picker.txt
sleep 6
picker_pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "picker pid: ${picker_pid:-<none>}" | tee proof/picker-pid.txt
adb exec-out screencap -p > proof/screen-picker.png || true
adb shell dumpsys activity activities 2>/dev/null | grep -E 'ResumedActivity|topResumedActivity' | head -3 | tee proof/picker-focus.txt || true
picker_open=no
grep -qiE 'documentsui|photopicker' proof/picker-focus.txt && picker_open=yes
# Backing out of the picker is the same round trip as picking and cancelling: the app has to be the
# same process, on the same session, with the result delivered to it.
adb shell input keyevent KEYCODE_BACK || true
sleep 6
after_pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "pid after the picker: ${after_pid:-<none>}" | tee -a proof/picker-pid.txt
adb exec-out screencap -p > proof/screen-picker-back.png || true
adb shell dumpsys activity activities 2>/dev/null | grep -E 'ResumedActivity|topResumedActivity' | head -3 | tee proof/picker-focus-back.txt || true
adb shell cat /sdcard/Download/zajel-boot-log.txt > proof/boot-log-picker.txt 2>/dev/null || true
grep -E 'life:|photo:|render:|probe: opening' proof/boot-log-picker.txt | tail -40 | tee proof/picker-lines.txt || true
same_process=no
[ -n "${picker_pid:-}" ] && [ "${picker_pid:-x}" = "${after_pid:-y}" ] && same_process=yes
resumed=no
grep -q 'life: onResume' proof/picker-lines.txt && resumed=yes
destroyed=no
grep -q 'life: onDestroy' proof/picker-lines.txt && destroyed=yes
loop_ended=no
grep -q 'render: the event loop returned' proof/boot-log-picker.txt && loop_ended=yes
result_fired=no
grep -q 'photo: result fired' proof/boot-log-picker.txt && result_fired=yes
echo "picker checks: opened=$picker_open same_process=$same_process destroyed=$destroyed resumed_after=$resumed loop_ended=$loop_ended result_fired=$result_fired" | tee proof/picker-checks.txt
adb shell settings put global always_finish_activities 0 2>&1 | tee -a proof/finish-activities.txt || true

echo "step 3e: the activity destroyed behind the app, and the session coming back"
# The picker run above keeps the activity alive on this image, so it cannot show what the phone did.
# This step forces the destroy directly: with "don't keep activities" on, going home finishes the
# activity while the process lives, and coming back makes a new one. The app has to be the same
# process, drawing again, with the loop never having returned.
# The picker step puts the setting back to 0 when it is done, so it has to be set here again: the
# first attempt at this step read it as 0 and destroyed nothing.
adb shell settings put global always_finish_activities 1 2>&1 | tee proof/destroy-setting.txt || true
echo "always_finish_activities=$(adb shell settings get global always_finish_activities | tr -d '\r')" | tee -a proof/destroy-setting.txt
adb shell rm -f /sdcard/Download/zajel-boot-log.txt 2>&1 | tee -a proof/destroy-setting.txt || true
adb shell am force-stop "$PACKAGE" || true
sleep 1
adb shell am start -W -n "$ACTIVITY" 2>&1 | tee proof/am-start-destroy.txt
sleep 6
destroy_pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "pid before home: ${destroy_pid:-<none>}" | tee proof/destroy-pid.txt
adb shell input keyevent KEYCODE_HOME || true
sleep 8
adb shell dumpsys activity activities 2>/dev/null | grep -E 'topResumedActivity|ResumedActivity' | head -3 | tee proof/destroy-focus.txt || true
adb shell am start -W -n "$ACTIVITY" 2>&1 | tee -a proof/am-start-destroy.txt
sleep 8
# If this image ignored the setting, the activity is still alive. Clearing the task and creating the
# activity again destroys the old instance in the same process, which is the same recreate the phone
# performed, so the destroy path gets exercised either way.
adb shell cat /sdcard/Download/zajel-boot-log.txt 2>/dev/null | grep -q 'life: onDestroy' || {
  echo "no destroy after home, so the task is cleared instead" | tee -a proof/am-start-destroy.txt
  adb shell am start -W -n "$ACTIVITY" --activity-clear-task 2>&1 | tee -a proof/am-start-destroy.txt || true
  sleep 8
}
back_pid=$(adb shell pidof "$PACKAGE" | tr -d '\r' || true)
echo "pid after coming back: ${back_pid:-<none>}" | tee -a proof/destroy-pid.txt
adb exec-out screencap -p > proof/screen-after-destroy.png || true
adb shell cat /sdcard/Download/zajel-boot-log.txt > proof/boot-log-destroy.txt 2>/dev/null || true
grep -E 'life:|render: InitWindow|render: the event loop|render: the activity was destroyed|render: the first frame' proof/boot-log-destroy.txt | tail -30 | tee proof/destroy-lines.txt || true
destroyed_now=no
grep -q 'life: onDestroy' proof/boot-log-destroy.txt && destroyed_now=yes
survived=no
grep -q 'the activity was destroyed, the loop stays up' proof/boot-log-destroy.txt && survived=yes
drew_again=no
awk '/the activity was destroyed, the loop stays up/{seen=1} seen && /render: the first frame was drawn/{print; exit}' proof/boot-log-destroy.txt | grep -q 'first frame was drawn' && drew_again=yes
same_pid=no
[ -n "${destroy_pid:-}" ] && [ "${destroy_pid:-x}" = "${back_pid:-y}" ] && same_pid=yes
loop_returned=no
grep -q 'render: the event loop returned' proof/boot-log-destroy.txt && loop_returned=yes
echo "destroy checks: setting=$(adb shell settings get global always_finish_activities | tr -d '\r') destroyed=$destroyed_now loop_stayed_up=$survived drew_again=$drew_again same_process=$same_pid loop_ended=$loop_returned" | tee proof/destroy-checks.txt
adb shell settings put global always_finish_activities 0 2>&1 | tee -a proof/destroy-setting.txt || true

echo "step 3f: the pairing screen in Arabic, and its own show-code button"
# The status strip was English, clipped at the edge, and the two buttons under the Arabic heading
# were English too. This step asks for the Arabic interface on an English emulator (force_rtl is a
# debug-only extra), taps the screen's own show-code button the way a person taps it, and records
# what the strip says afterwards.
adb shell settings put global always_finish_activities 0 >/dev/null 2>&1 || true
adb shell am force-stop "$PACKAGE" || true
sleep 1
adb shell rm -f /sdcard/Download/zajel-boot-log.txt 2>&1 | tee proof/pairing-ar.txt || true
adb shell am start -W -S -n "$ACTIVITY" --es test_action open_pairing_screen --es force_rtl 1 2>&1 | tee -a proof/pairing-ar.txt
sleep 7
adb exec-out screencap -p > proof/screen-pairing-ar.png || true
adb shell uiautomator dump /sdcard/ui-pairing.xml >/dev/null 2>&1 || true
adb shell cat /sdcard/ui-pairing.xml > proof/ui-pairing.xml 2>/dev/null || true
# The dump is kept as evidence that Slint is one native window with no text nodes to find.
python3 - <<'PY2' > proof/pairing-tap.txt 2>&1 || true
xml = open('proof/ui-pairing.xml', encoding='utf-8', errors='replace').read()
texts = [t for t in xml.split('text="')[1:]]
named = [t.split('"', 1)[0] for t in texts if t.split('"', 1)[0]]
print(f'ui dump text nodes: {len(named)}')
for label in ('امسح كود', 'اقرا كود من صورة', 'اعرض كود الاقتران'):
    print(f'label in dump: {label} -> ' + ('yes' if label in xml else 'no'))
print('tap: 160 141 (by layout, see proof/screen-pairing-ar.png)')
PY2
# Slint draws its own surface, so uiautomator sees one empty window and no text: the button has to
# be tapped where it is drawn. On the 320x640 emulator the green show-code button sits at y=141 in
# the layout above, and the screenshot in proof/screen-pairing-ar.png is what says so.
tap="160 141"
if [ -n "${tap:-}" ]; then
  adb shell input tap $tap || true
  sleep 8
else
  echo "no show-code button to tap" | tee -a proof/pairing-tap.txt
fi
adb exec-out screencap -p > proof/screen-pairing-after-tap.png || true
adb shell cat /sdcard/Download/zajel-boot-log.txt > proof/boot-log-pairing.txt 2>/dev/null || true
grep -E 'probe:|pairing|join' proof/boot-log-pairing.txt | tail -20 | tee proof/pairing-lines.txt || true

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
picker_verdict=$(grep 'picker checks:' proof/picker-checks.txt || echo 'picker checks: <not run>')
echo "photo picker: $picker_verdict" | tee -a proof/verdict.txt
destroy_verdict=$(grep 'destroy checks:' proof/destroy-checks.txt || echo 'destroy checks: <not run>')
echo "activity destroy: $destroy_verdict" | tee -a proof/verdict.txt
pairing_verdict=$(grep -E 'label present|tap:' proof/pairing-tap.txt | tr '\n' ' ')
echo "pairing screen: $pairing_verdict" | tee -a proof/verdict.txt
