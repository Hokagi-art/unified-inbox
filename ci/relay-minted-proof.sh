#!/usr/bin/env bash
# The relay-minted claim, on a device.
#
# The account is created by the relay itself, from the PC side, with the bootstrap token, and the
# relay mints the pairing secret: no app is involved in the first device at all. That is the shape a
# person gets when the first device is a terminal, which is what the phone leg will be. The app then
# claims the ticket through the scanner route, the same way it would scan a real code.
#
# What this leg does NOT prove: sealing. The account is unsealed, so the relay holds what it needs to
# read the message; plaintext_absent is reported and is expected to be no.

set -euo pipefail

mkdir -p proof
exec > >(tee proof/emulator.log) 2>&1

PACKAGE=dev.unifiedinbox.app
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

echo "step 4: the relay creates the account, with no app involved"
# This is the relay-minted path: the account is unsealed, the relay holds the account key material,
# and it mints the pairing secret itself. It is the path a person takes when the first device is a
# terminal rather than the app, which is what the phone leg will be.
CREATE=$(curl -sS -X POST http://127.0.0.1:8787/v1/accounts \
  -H 'content-type: application/json' \
  -H "x-bootstrap-token: $BOOTSTRAP_TOKEN" \
  -d '{"channel":"telegram","external_id":"bot-1","display_name":"Phone test","device":{"label":"pc","platform":"windows"}}')
echo "$CREATE" | tee proof/account-create.json
ACCOUNT=$(echo "$CREATE" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).account.id)}catch{console.log('')}})")
DEVICE_TOKEN=$(echo "$CREATE" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).device_token)}catch{console.log('')}})")
if [ -z "$ACCOUNT" ] || [ -z "$DEVICE_TOKEN" ]; then
  verdict "verdict: NOT proven - step 4: the relay created no account; see proof/account-create.json"
  exit 1
fi
echo "account: $ACCOUNT"

echo "step 5: the relay stores a message while the phone does not exist"
curl -sS -X POST http://127.0.0.1:8787/v1/webhooks/telegram \
  -H 'content-type: application/json' \
  -H "x-telegram-bot-api-secret-token: $TELEGRAM_WEBHOOK_SECRET" \
  -d "{\"update_id\":1,\"message\":{\"message_id\":9301,\"chat\":{\"id\":555,\"type\":\"private\",\"first_name\":\"Ahmed\"},\"date\":1766400000,\"text\":\"$SENTENCE\"}}" \
  | tee proof/webhook-response.json
echo

echo "step 6: the relay mints the ticket"
TICKET=$(curl -sS -X POST "http://127.0.0.1:8787/v1/accounts/$ACCOUNT/pairing" \
  -H 'content-type: application/json' \
  -H "authorization: Bearer $DEVICE_TOKEN" \
  -d '{"ttl_seconds":300}')
echo "$TICKET" | tee proof/pairing-ticket.json
PID=$(echo "$TICKET" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).pairing_id)}catch{console.log('')}})")
SECRET=$(echo "$TICKET" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).pairing_secret)}catch{console.log('')}})")
if [ -z "$PID" ] || [ -z "$SECRET" ]; then
  verdict "verdict: NOT proven - step 6: the relay minted no ticket; see proof/pairing-ticket.json"
  exit 1
fi
LINK="unified-inbox://pair?v=1&relay=http://10.0.2.2:8787&account=$ACCOUNT&pid=$PID&secret=$SECRET"
echo "link: ${#LINK} characters"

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
# Reported, not required, on this leg: the account is relay-minted and therefore unsealed, so the
# relay holds what it needs to read. A no here is the expected answer and says nothing about the
# sealed path, which the two-device leg proves.
plaintext_absent=no
if grep -q "cannot read it" proof/stored-row.json 2>/dev/null; then plaintext_absent=no; else plaintext_absent=yes; fi
a_no_code=na

# A second device row on the account: the PC's row from step 4, and the app's row from the claim.
# Counted by distinct id, not by label.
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

echo "checks: plaintext_absent=$plaintext_absent(not required on this leg) a_no_code=$a_no_code(no app device A) b_joined=$b_joined b_opened=$b_opened b_showed=$b_showed b_scan_route=$b_scan_route"
if [ "$b_joined" = yes ] && [ "$b_opened" = yes ] && [ "$b_showed" = yes ] && [ "$b_scan_route" = yes ]; then
  verdict "verdict: proven (relay-minted claim, stubbed scan) - the relay created the account and minted the ticket with no app involved, the app claimed it through the scan route (Java method, JNI, scan handler), has a device row, pulled the message stored before it existed, and reports showing it. plaintext_absent=$plaintext_absent, and that is expected: this account is unsealed, so this leg says nothing about sealing. The camera and the decoding of a real code are NOT covered: the emulator has no camera."
  exit 0
fi
verdict "verdict: NOT proven - b_joined=$b_joined b_opened=$b_opened b_showed=$b_showed b_scan_route=$b_scan_route"
exit 1
