#!/usr/bin/env bash
# Prove the promise on a device: a message crossed the relay, and the relay cannot open it.
#
# The relay here is the real handler over a SQLite file, served on the build machine; the app is the
# real app on the emulator, pulling and opening with the key it drew. The evidence left behind is a
# screenshot of the app showing the words, the relay's own row for that message, and the log lines
# that say which step happened.
#
# This is not a deployment. What it shows is the handler, the store and the app working together.

set -euo pipefail

PACKAGE=dev.unifiedinbox.app
ACTIVITY="$PACKAGE/android.app.NativeActivity"
APK=$(ls apk/*.apk | head -1)
SENTENCE="the relay stored this and cannot read it"
RELAY_DB="relay/local-relay.sqlite"

mkdir -p proof
echo "installing $APK"
adb install -r -g "$APK"

echo "starting the app with the account the leg asked for"
adb logcat -c || true
adb shell am start -W -n "$ACTIVITY" \
  --es test_action create_account \
  --es relay_url http://10.0.2.2:8787 \
  --es bootstrap_token "$BOOTSTRAP_TOKEN" \
  --es channel telegram \
  --es external_id bot-1 \
  --es display_name "Telegram" || true

echo "waiting for the app to publish its public key"
sealed=no
for _ in $(seq 1 40); do
  if adb logcat -d | grep -q "the relay now stores this account as sealed-v1"; then
    sealed=yes
    break
  fi
  sleep 3
done
adb logcat -d | grep -E "sealing:|probe:" | tail -30 || true
if [ "$sealed" != yes ]; then
  echo "FAIL: the account never flipped to the sealed format"
  adb logcat -d -t 400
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
  if adb logcat -d | grep -q "probe: applied [1-9]"; then
    applied=yes
    break
  fi
  sleep 3
done
if [ "$applied" != yes ]; then
  echo "FAIL: the app never applied the message"
  adb logcat -d -t 400
  exit 1
fi

sleep 4
adb exec-out screencap -p > proof/thread.png
adb logcat -d > proof/logcat.txt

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
  echo "FAIL: the plaintext is in the relay's own row"
  exit 1
fi
echo "OK: the row holds a sealed body and no plaintext"
