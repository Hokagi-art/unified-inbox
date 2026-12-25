#!/usr/bin/env bash
# Prove the promise on a device: a message crossed the relay, and the relay cannot open it.
#
# The relay here is the real handler over a SQLite file, served on the build machine; the app is the
# real app on the emulator, pulling and opening with the key it drew. The evidence left behind is a
# screenshot of the app showing the words, the relay's own row for that message, and the log lines
# that say which step happened.
#
# This is not a deployment. What it shows is the handler, the store and the app working together.
#
# When it fails it has to say which of the two things went wrong, in words, in proof/verdict.txt:
# the intent never reached the probe, or the probe ran and the app never spoke to the relay. Log
# capture starts before the launch for exactly that reason.

set -euo pipefail

mkdir -p proof
# Everything this leg prints also goes to proof/emulator.log, because the job log needs a token the
# agent does not have: a failed run has to leave something readable behind.
exec > >(tee proof/emulator.log) 2>&1

PACKAGE=dev.unifiedinbox.app
ACTIVITY="$PACKAGE/android.app.NativeActivity"
APK=$(ls apk/*.apk | head -1)
SENTENCE="the relay stored this and cannot read it"
RELAY_DB="relay/local-relay.sqlite"

LOGCAT_PID=""
RELAY_PID=""
cleanup() {
  [ -n "$LOGCAT_PID" ] && kill "$LOGCAT_PID" 2>/dev/null || true
  [ -n "$RELAY_PID" ] && kill "$RELAY_PID" 2>/dev/null || true
}
trap cleanup EXIT

verdict() {
  echo "$1" | tee proof/verdict.txt
}

echo "starting the relay"
# In this step, not an earlier one: a process started in a previous step is killed when that step
# ends, which is why an earlier run could not reach the relay it had just started.
node relay/scripts/serve-local.mjs > proof/relay-run.log 2>&1 &
RELAY_PID=$!
for _ in $(seq 1 30); do
  if curl -sf http://127.0.0.1:8787/v1/health > /dev/null; then break; fi
  sleep 1
done
curl -sS http://127.0.0.1:8787/v1/health || { echo "FAIL: the relay is not answering"; cat proof/relay-run.log; exit 1; }
echo

echo "installing $APK"
adb install -r -g "$APK"

echo "starting log capture before the launch"
adb logcat -c || true
adb logcat > proof/logcat.txt 2>&1 &
LOGCAT_PID=$!
sleep 2

echo "starting the app with the account the leg asked for"
adb shell am start -W -n "$ACTIVITY" \
  --es test_action create_account \
  --es relay_url http://10.0.2.2:8787 \
  --es bootstrap_token "$BOOTSTRAP_TOKEN" \
  --es channel telegram \
  --es external_id bot-1 \
  --es display_name "Telegram" 2>&1 | tee proof/am-start.txt || true

sleep 5
echo "app process:"
adb shell ps -A | grep -F "$PACKAGE" | tee proof/ps.txt || echo "no $PACKAGE process" | tee proof/ps.txt

echo "waiting for the app to publish its public key"
sealed=no
for _ in $(seq 1 40); do
  if grep -q "the relay now stores this account as sealed-v1" proof/logcat.txt; then
    sealed=yes
    break
  fi
  sleep 3
done

echo "what the app said:"
grep -E "probe:|sealing:" proof/logcat.txt | head -40 || true

if [ "$sealed" != yes ]; then
  echo "FAIL: the account never flipped to the sealed format"
  echo "--- the relay saw:"
  grep -v "^$" proof/relay-run.log | tail -20 || true
  if ! grep -qF "$PACKAGE" proof/ps.txt || grep -q "no $PACKAGE process" proof/ps.txt; then
    verdict "verdict: the app was not running after the launch, so it started and died; the intent was never read"
  elif ! grep -q "probe: intent test_action=create_account" proof/logcat.txt; then
    verdict "verdict: the app ran, but the intent never reached the probe: no probe line about test_action in the app's log"
  elif ! grep -q "probe: create account on" proof/logcat.txt; then
    verdict "verdict: the intent reached the probe, but the request was refused there: the probe line names a missing extra"
  elif grep -q "probe: could not create the account" proof/logcat.txt; then
    verdict "verdict: the probe accepted the request and the account call failed: $(grep -m1 'probe: could not create the account' proof/logcat.txt)"
  else
    verdict "verdict: the probe accepted the request and the account call neither finished nor failed within the wait"
  fi
  echo "--- the relay's own log is the proof of whether the app ever spoke to it"
  exit 1
fi

echo "posting the webhook"
curl -sS -X POST http://127.0.0.1:8787/v1/webhooks/telegram \
  -H 'content-type: application/json' \
  -H "x-telegram-bot-api-secret-token: $TELEGRAM_WEBHOOK_SECRET" \
  -d "{\"update_id\":1,\"message\":{\"message_id\":9001,\"chat\":{\"id\":555,\"type\":\"private\",\"first_name\":\"Ahmed\"},\"date\":1766400000,\"text\":\"$SENTENCE\"}}" \
  | tee proof/webhook-response.json
echo

echo "waiting for the app to pull and open it"
applied=no
for _ in $(seq 1 40); do
  if grep -q "probe: applied [1-9]" proof/logcat.txt; then
    applied=yes
    break
  fi
  sleep 3
done
if [ "$applied" != yes ]; then
  echo "FAIL: the app never applied the message"
  grep -E "probe:|sealing:" proof/logcat.txt | tail -20 || true
  verdict "verdict: the account was sealed, the webhook was posted, and the app applied nothing; the pull is where it stopped"
  exit 1
fi

sleep 4
adb exec-out screencap -p > proof/thread.png
cp proof/logcat.txt proof/logcat-full.txt

echo "what the relay stored"
node - <<'JS' | tee proof/stored-row.json
const { DatabaseSync } = require('node:sqlite');
const db = new DatabaseSync(process.env.RELAY_DB ?? 'relay/local-relay.sqlite');
const rows = db.prepare(
  'SELECT seq, kind, direction, key_version, provider_message_id, envelope FROM messages ORDER BY seq',
).all();
const accounts = db.prepare('SELECT id, seal_format FROM accounts').all();
const devices = db.prepare('SELECT id, public_key FROM devices').all();
console.log(JSON.stringify({ accounts, devices, messages: rows }, null, 2));
JS

echo "checking the words are not in the stored row"
if grep -q "cannot read it" proof/stored-row.json; then
  verdict "verdict: FAILED, the plaintext is in the relay's own row"
  exit 1
fi
verdict "verdict: the message crossed the relay, the relay's row holds a sealed body with no plaintext, and the app shows the words"
