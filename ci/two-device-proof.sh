#!/usr/bin/env bash
# Two devices, one account, on one emulator, and a verdict computed from named checks.
#
# The second device is a second device identity on the same emulator, not a second phone: the app's
# data is cleared between the two, so it pairs with a new device row and a new token, and it has
# never seen the message that is already stored. If that is not enough for a reader, say so: it is
# the honest cheap version of two phones, and the thing it cannot prove is that two physical devices
# behave the same, which nothing here would prove anyway.
#
# Every wait is bounded and says what it was waiting for. Every failure names its step.

set -euo pipefail

mkdir -p proof
exec > >(tee proof/emulator.log) 2>&1

PACKAGE=dev.unifiedinbox.app
# The app's own activity: it extends NativeActivity so a scan result has somewhere to
# arrive. Launching the framework class by name fails with "Activity class does not exist".
ACTIVITY="$PACKAGE/dev.unifiedinbox.app.MainActivity"
APK=$(ls apk/*.apk | head -1)
SENTENCE="the relay stored this and cannot read it"

LOGCAT_PID=""
RELAY_PID=""
cleanup() {
  [ -n "$LOGCAT_PID" ] && kill "$LOGCAT_PID" 2>/dev/null || true
  [ -n "$RELAY_PID" ] && kill "$RELAY_PID" 2>/dev/null || true
}
trap cleanup EXIT

verdict() { echo "$1" | tee proof/verdict.txt; }

# Wait for a line in the log, or say what was being waited for and give up.
wait_for() {
  local pattern="$1" what="$2" tries="${3:-40}"
  for _ in $(seq 1 "$tries"); do
    if grep -qE "$pattern" proof/logcat.txt 2>/dev/null; then return 0; fi
    sleep 3
  done
  echo "TIMEOUT: waited ${tries}x3s for $what (pattern: $pattern)"
  return 1
}

launch() {
  adb shell am force-stop "$PACKAGE" || true
  sleep 2
  adb logcat -c || true
  adb shell am start -W -n "$ACTIVITY" "$@" 2>&1 | tee -a proof/am-start.txt
  sleep 3
}

echo "step 1: starting the relay"
node relay/scripts/serve-local.mjs > proof/relay-run.log 2>&1 &
RELAY_PID=$!
for _ in $(seq 1 30); do
  if curl -sf http://127.0.0.1:8787/v1/health > /dev/null; then break; fi
  sleep 1
done
curl -sS http://127.0.0.1:8787/v1/health || { echo "FAIL step 1: the relay is not answering"; cat proof/relay-run.log; exit 1; }
echo

echo "step 2: installing the APK"
adb install -r -g "$APK"

echo "step 3: log capture, before any launch"
adb logcat -c || true
adb logcat > proof/logcat.txt 2>&1 &
LOGCAT_PID=$!
sleep 2

echo "step 4: device A creates the account"
launch --es test_action create_account \
  --es relay_url http://10.0.2.2:8787 \
  --es bootstrap_token "$BOOTSTRAP_TOKEN" \
  --es channel telegram \
  --es external_id bot-1 \
  --es display_name "Telegram"
wait_for "the relay now stores this account as sealed-v1" "device A to publish its key" || {
  verdict "verdict: NOT proven - step 4: device A never flipped the account; see proof/logcat.txt"
  exit 1
}
grep -E "probe:|sealing:" proof/logcat.txt | head -20 || true

echo "step 5: the relay stores a message while device B does not exist"
curl -sS -X POST http://127.0.0.1:8787/v1/webhooks/telegram \
  -H 'content-type: application/json' \
  -H "x-telegram-bot-api-secret-token: $TELEGRAM_WEBHOOK_SECRET" \
  -d "{\"update_id\":1,\"message\":{\"message_id\":9301,\"chat\":{\"id\":555,\"type\":\"private\",\"first_name\":\"Ahmed\"},\"date\":1766400000,\"text\":\"$SENTENCE\"}}" \
  | tee proof/webhook-response.json
echo

echo "step 6: device A mints a ticket and shows the pairing screen"
launch --es test_action open_pairing
wait_for "probe: pairing ticket code_len=" "device A to mint a ticket" || {
  verdict "verdict: NOT proven - step 6: device A minted no ticket; see proof/logcat.txt"
  exit 1
}
adb exec-out screencap -p > proof/device-a-pairing.png
TICKET_LINE=$(grep -m1 "probe: pairing ticket" proof/logcat.txt)
echo "ticket: $TICKET_LINE"
CODE_LEN=$(echo "$TICKET_LINE" | sed -n 's/.*code_len=\([0-9]*\).*/\1/p')
LINK=$(echo "$TICKET_LINE" | sed -n 's/.*link=\(unified-inbox:[^ ]*\).*/\1/p')
if [ -z "$LINK" ]; then
  verdict "verdict: NOT proven - step 6: the ticket carried no pairing link"
  exit 1
fi

dump_rows() {
  node - <<'JS' | tee proof/stored-row.json
const { DatabaseSync } = require('node:sqlite');
const db = new DatabaseSync(process.env.RELAY_DB ?? 'relay/local-relay.sqlite');
const accounts = db.prepare('SELECT id, seal_format FROM accounts').all();
const devices = db.prepare('SELECT id, label, public_key IS NOT NULL AS has_key FROM devices').all();
const pairings = db.prepare('SELECT id, key_blob IS NULL AS blob_cleared, claimed_at IS NOT NULL AS claimed FROM pairings').all();
const messages = db.prepare('SELECT seq, key_version, envelope FROM messages').all();
console.log(JSON.stringify({ accounts, devices, pairings, messages }, null, 2));
JS
}

echo "step 7: the second device identity starts from nothing"
adb shell pm clear "$PACKAGE"
sleep 2

echo "step 8: device B joins with the link, pulls, and opens"
# Through the scanner's route, not a Rust shortcut: the leg passes the string a camera would have
# decoded to the activity's own Java method, so the intent covers Java, JNI and the handler. The
# emulator has no camera, so decoding a real code is NOT covered here and is not claimed.
# Not through launch(): the link carries `&`, and `adb shell` hands the rest of the line to the
# device's own shell, which reads those as job separators and cuts the payload at the first one.
# That is what "pairing payload has no relay" meant in the run before this one.
adb shell am force-stop "$PACKAGE" || true
sleep 2
adb logcat -c || true
adb shell "am start -W -n $ACTIVITY --es test_action scan_stub --es pairing_link '$LINK'" \
  2>&1 | tee -a proof/am-start.txt
sleep 3
# Which activity is actually on top: the app has to be running as the class that receives a scan.
adb shell dumpsys activity activities 2>/dev/null | grep -m3 -E "mResumedActivity|topResumedActivity" \
  | tee -a proof/am-start.txt || true
echo "link sent to device B: ${#LINK} characters"
wait_for "scan: showing thread .*text=" "device B to open and show the message" || {
  dump_rows > /dev/null
  verdict "verdict: NOT proven - step 8: device B joined but showed nothing; see proof/logcat.txt"
  exit 1
}
sleep 3
adb exec-out screencap -p > proof/device-b-thread.png
grep -E "probe:|scanner:|scan:|sealing:" proof/logcat.txt | tail -20 || true

echo "step 9: what the relay holds"
dump_rows

echo "step 10: the checks, each named"
plaintext_absent=no
if grep -q "cannot read it" proof/stored-row.json 2>/dev/null; then plaintext_absent=no; else plaintext_absent=yes; fi

a_no_code=no
if [ "${CODE_LEN:-1}" = "0" ]; then a_no_code=yes; fi

# A second device row on the account. Not by label: the app labels its own device from
# UNIFIED_INBOX_DEVICE_LABEL or "Android", and a check that greps for a label the app never sends
# reports no for a fact it did not test. Two distinct device ids is the fact that matters.
b_joined=no
device_rows=$(node -e "
const d = require('fs').readFileSync('proof/stored-row.json', 'utf8');
try {
  const rows = JSON.parse(d).devices ?? [];
  const ids = new Set(rows.map((row) => row.id));
  console.log(ids.size);
} catch { console.log(0); }
" 2>/dev/null || echo 0)
if [ "${device_rows:-0}" -ge 2 ]; then b_joined=yes; fi
echo "device rows on the account: ${device_rows:-0}"

b_showed=no
if grep -q "scan: showing thread .*text=$SENTENCE" proof/logcat.txt 2>/dev/null; then b_showed=yes; fi

b_opened=no
if grep -q "scan: applied [1-9]" proof/logcat.txt 2>/dev/null; then b_opened=yes; fi

# The scan route itself: the string entered through the activity's Java method and came back over
# JNI, and the join that followed was the scan handler's. A run that skipped Java would show none
# of these lines. This says nothing about decoding a real code from a camera.
b_scan_route=no
if grep -q "scanner: stubbed scan handed to the activity" proof/logcat.txt 2>/dev/null \
  && grep -q "scanner: got a code," proof/logcat.txt 2>/dev/null \
  && grep -q "scan: " proof/logcat.txt 2>/dev/null; then b_scan_route=yes; fi

echo "checks: plaintext_absent=$plaintext_absent a_no_code=$a_no_code b_joined=$b_joined b_opened=$b_opened b_showed=$b_showed b_scan_route=$b_scan_route"
if [ "$plaintext_absent" = yes ] && [ "$a_no_code" = yes ] && [ "$b_joined" = yes ] && [ "$b_opened" = yes ] && [ "$b_showed" = yes ] && [ "$b_scan_route" = yes ]; then
  verdict "verdict: proven (stubbed scan) - the relay's row holds no plaintext, device A's ticket carried no code, device B joined through the scan route (Java method, JNI, scan handler), has a device row, pulled the message stored before it existed, and reports showing it. The camera and the decoding of a real code are NOT covered: the emulator has no camera."
  exit 0
fi
verdict "verdict: NOT proven - plaintext_absent=$plaintext_absent a_no_code=$a_no_code b_joined=$b_joined b_opened=$b_opened b_showed=$b_showed b_scan_route=$b_scan_route"
exit 1
