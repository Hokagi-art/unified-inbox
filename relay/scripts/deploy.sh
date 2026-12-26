#!/usr/bin/env bash
# Deploy the relay with nothing but an API token.
#
# The whole run is unattended: every command either takes its input from the environment or has a
# flag that turns its prompt off. What it needs from the caller is CLOUDFLARE_API_TOKEN with Workers
# Scripts:Edit and D1:Edit, and the secrets it is asked to set.
#
# The repo is left as it is. The D1 id is real per account, so it goes into a generated
# `wrangler.deploy.toml` (gitignored) instead of being pasted into the committed wrangler.toml, and
# the deploy uses that file.
#
#   CLOUDFLARE_API_TOKEN=... BOOTSTRAP_TOKEN=... MASTER_KEY=... bash scripts/deploy.sh
#
# Secrets it sets only when they are present in the environment, so the minimum deploy for a phone
# test sets two and a full provider deploy sets six:
#   BOOTSTRAP_TOKEN          (needed to create an account at all)
#   MASTER_KEY               (needed to wrap the account key; without it bootstrap fails)
#   TELEGRAM_WEBHOOK_SECRET  (only for real Telegram deliveries)
#   META_APP_SECRET          (only for Messenger and Instagram)
#   META_VERIFY_TOKEN        (only for the Meta webhook handshake)
#   TIKTOK_APP_SECRET        (only for TikTok)

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$here"

API=https://api.cloudflare.com/client/v4
DATABASE_NAME=unified-inbox
CONFIG=wrangler.deploy.toml

die() { echo "deploy: $*" >&2; exit 1; }
say() { echo "deploy: $*"; }

[ -n "${CLOUDFLARE_API_TOKEN:-}" ] || die "CLOUDFLARE_API_TOKEN is not set"
# The sealing and QR modules are built here, so a PATH without cargo fails halfway through with
# "cargo: Permission denied", which reads like a broken script rather than a missing toolchain.
command -v cargo > /dev/null || die "cargo is not on PATH; the wasm modules are built from the Rust crates"
command -v node > /dev/null || die "node is not on PATH"
command -v npm > /dev/null || die "npm is not on PATH"

api() {
  local method="$1" path="$2" body="${3:-}"
  if [ -n "$body" ]; then
    curl -sS -X "$method" "$API$path" \
      -H "authorization: Bearer $CLOUDFLARE_API_TOKEN" \
      -H 'content-type: application/json' \
      --data "$body"
  else
    curl -sS -X "$method" "$API$path" -H "authorization: Bearer $CLOUDFLARE_API_TOKEN"
  fi
}

say "checking the token"
verify=$(api GET /user/tokens/verify)
[ "$(echo "$verify" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).success)}catch{console.log('false')}})")" = "true" ] \
  || die "the token was not accepted: $(echo "$verify" | head -c 300)"

account="${CLOUDFLARE_ACCOUNT_ID:-}"
if [ -z "$account" ]; then
  accounts=$(api GET /accounts)
  account=$(echo "$accounts" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{const j=JSON.parse(d);console.log(j.result?.[0]?.id ?? '')}catch{console.log('')}})")
fi
[ -n "$account" ] || die "no account id: set CLOUDFLARE_ACCOUNT_ID"
say "account: $account"

say "finding or creating the D1 database $DATABASE_NAME"
existing=$(api GET "/accounts/$account/d1/database")
database=$(echo "$existing" | DATABASE_NAME="$DATABASE_NAME" node -e "
let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{
  try {
    const rows = JSON.parse(d).result ?? [];
    const hit = rows.find((row) => row.name === process.env.DATABASE_NAME);
    console.log(hit ? hit.uuid : '');
  } catch { console.log(''); }
});")
if [ -z "$database" ]; then
  created=$(api POST "/accounts/$account/d1/database" "{\"name\":\"$DATABASE_NAME\"}")
  database=$(echo "$created" | node -e "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{try{console.log(JSON.parse(d).result?.uuid ?? '')}catch{console.log('')}})")
  [ -n "$database" ] || die "the database was not created: $(echo "$created" | head -c 300)"
  say "created $database"
else
  say "using the existing database $database"
fi

say "writing $CONFIG"
sed "s/REPLACE_WITH_YOUR_D1_DATABASE_ID/$database/" wrangler.toml > "$CONFIG"
grep -q "$database" "$CONFIG" || die "the database id did not reach $CONFIG"

say "installing and building"
npm ci --silent
npm run --silent build:wasm
npm run --silent build

say "applying migrations before the first deploy, so the Worker never serves a request against an empty schema"
npx --yes wrangler@4 d1 migrations apply "$DATABASE_NAME" --remote --force --config "$CONFIG"

say "deploying"
npx --yes wrangler@4 deploy --config "$CONFIG" | tee /tmp/wrangler-deploy.log

url=$(grep -oE 'https://[a-zA-Z0-9._-]+\.workers\.dev' /tmp/wrangler-deploy.log | head -1)
[ -n "$url" ] || die "the deploy printed no workers.dev address; read /tmp/wrangler-deploy.log"
say "relay: $url"

# Secrets go on after the first deploy because a secret belongs to a script that exists. Setting one
# is immediate: the next request sees it, no second deploy.
set_secret() {
  local name="$1" value="$2"
  printf '%s' "$value" | npx --yes wrangler@4 secret put "$name" --config "$CONFIG" > /dev/null
  say "secret set: $name"
}

[ -n "${BOOTSTRAP_TOKEN:-}" ] && set_secret BOOTSTRAP_TOKEN "$BOOTSTRAP_TOKEN"
[ -n "${MASTER_KEY:-}" ] && set_secret MASTER_KEY "$MASTER_KEY"
[ -n "${TELEGRAM_WEBHOOK_SECRET:-}" ] && set_secret TELEGRAM_WEBHOOK_SECRET "$TELEGRAM_WEBHOOK_SECRET"
[ -n "${META_APP_SECRET:-}" ] && set_secret META_APP_SECRET "$META_APP_SECRET"
[ -n "${META_VERIFY_TOKEN:-}" ] && set_secret META_VERIFY_TOKEN "$META_VERIFY_TOKEN"
[ -n "${TIKTOK_APP_SECRET:-}" ] && set_secret TIKTOK_APP_SECRET "$TIKTOK_APP_SECRET"

say "health"
curl -sS "$url/v1/health" && echo

say "done: $url"
say "for the phone test, an account is created with the bootstrap token and a ticket is minted with"
say "the device token it returns; the QR comes from POST $url/v1/accounts/<id>/pairing?format=svg"
