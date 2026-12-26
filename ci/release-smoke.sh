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

echo "step 1b: which image this actually is"
# The workflow asks for an API level; this says what the device answered, so the evidence can never
# be read as a different image than the one that ran.
adb shell getprop ro.build.version.sdk | tee proof/sdk.txt
adb shell getprop ro.build.version.release | tee -a proof/sdk.txt
adb shell getprop ro.product.cpu.abi | tee -a proof/sdk.txt
adb shell getprop ro.product.cpu.abilist | tee -a proof/sdk.txt
adb shell getprop ro.build.fingerprint | tee -a proof/sdk.txt
# What the machine running the emulator is, so an arm64 run cannot be read as an x86 one.
uname -m | tee -a proof/sdk.txt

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
# A process can be alive with nothing drawn. A screenshot of a blank screen compresses to a few
# kilobytes; a drawn one does not, so the size is a cheap check that something was rendered.
shot_bytes=$(wc -c < proof/screen.png 2>/dev/null || echo 0)
echo "screenshot bytes: $shot_bytes" | tee proof/screen-bytes.txt

echo "step 3b: the boot log the person can open"
# Written to the app's external files directory, which a file manager can reach without root. If
# this is empty on a device where the app closes, the file itself is broken; if it has lines, the
# last one is where the app stopped.
adb shell cat /storage/emulated/0/Android/data/dev.unifiedinbox.app/files/boot-log.txt \
  | tee proof/boot-log.txt || true
boot_lines=$(grep -c "" proof/boot-log.txt 2>/dev/null || echo 0)
echo "boot log lines: $boot_lines" | tee proof/boot-log-lines.txt

echo "step 3c: the copy in the public Downloads folder, which a file manager can open"
# This is the copy the person opens. On Android 11 and later a file manager cannot browse
# Android/data, so the path above is unreachable on a HyperOS phone; Downloads is a normal folder
# that MediaStore indexes. Read it by its public path, the way a file manager shows it, and ask
# MediaStore for the row as well, so the evidence covers both the file and its index entry.
adb shell ls -l /storage/emulated/0/Download/ | tee proof/downloads-dir.txt || true
adb shell cat /storage/emulated/0/Download/zajel-boot-log.txt | tee proof/downloads-log.txt || true
downloads_lines=$(grep -c "" proof/downloads-log.txt 2>/dev/null || echo 0)
echo "downloads log lines: $downloads_lines" | tee proof/downloads-lines.txt
adb shell content query --uri content://media/external/downloads \
  --projection _display_name:relative_path:_size 2>&1 | tee proof/downloads-mediastore.txt || true
same=no
if [ "$downloads_lines" -gt 0 ] && diff -q proof/boot-log.txt proof/downloads-log.txt > /dev/null 2>&1; then
  same=yes
fi
echo "downloads copy identical to the external-files copy: $same" | tee proof/downloads-same.txt

echo "step 4: what the device said"
grep -E "FATAL|AndroidRuntime|Unable to load|UnsatisfiedLink|has died|Force finishing|ANativeActivity|RustStdoutStderr" proof/logcat.txt | tail -40 || true

alive=no
[ -n "${pid:-}" ] && alive=yes
fatal=no
grep -qE "FATAL EXCEPTION|Unable to load native library|UnsatisfiedLinkError|has died" proof/logcat.txt && fatal=yes

drew=no
[ "${shot_bytes:-0}" -gt 15000 ] && drew=yes

bootlog=no
[ "${boot_lines:-0}" -gt 0 ] && bootlog=yes

downloads=no
[ "${downloads_lines:-0}" -gt 0 ] && downloads=yes

echo "checks: installed=yes started=yes alive_after_15s=$alive no_fatal_or_load_error=$([ "$fatal" = no ] && echo yes || echo no) drew_something=$drew boot_log_written=$bootlog downloads_copy_written=$downloads downloads_copy_same=$same"
if [ "$alive" = yes ] && [ "$fatal" = no ] && [ "$drew" = yes ]; then
  verdict "verdict: proven (release build starts and draws) - the release APK installed, launched as dev.unifiedinbox.app/.MainActivity, was still alive 15 seconds later with no fatal exception and no library load failure, and the screen it captured is a drawn screen rather than a blank one. The boot log was written to the app's external files directory ($boot_lines lines) and a copy was read back from the public Downloads folder at /storage/emulated/0/Download/zajel-boot-log.txt ($downloads_lines lines, identical=$same). It does not prove the pairing screen specifically, and it says nothing about the camera."
  exit 0
fi
verdict "verdict: NOT proven - alive_after_15s=$alive no_fatal_or_load_error=$([ "$fatal" = no ] && echo yes || echo no) drew_something=$drew; see proof/logcat.txt"
exit 1
