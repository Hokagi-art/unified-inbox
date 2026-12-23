# Local development

## Relay

```sh
cd relay
npm install
cp .dev.vars.example .dev.vars    # fill in your own values, never commit it
npm run build                     # tsc
npm test                          # node --test against real SQLite
npx wrangler d1 migrations apply unified-inbox --local
npx wrangler dev
```

`npm test` runs the Worker against an in-memory SQLite database through a small D1 shim
(`test/d1.mjs`), so the real migrations and the real SQL run without Cloudflare. Node 22 is required,
because the shim uses `node:sqlite`.

`.dev.vars` needs `MASTER_KEY` (32 bytes, base64url), `BOOTSTRAP_TOKEN`, `META_APP_SECRET`,
`META_VERIFY_TOKEN`, `TELEGRAM_WEBHOOK_SECRET` and `TIKTOK_APP_SECRET`.

## Creating an account locally

```sh
curl -s http://localhost:8787/v1/accounts \
  -H "x-bootstrap-token: $BOOTSTRAP_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"channel":"telegram","external_id":"bot-1","display_name":"Test bot",
       "device":{"label":"Laptop","platform":"desktop"}}'
```

Keep `device_token` and `sealed_key` from the response. The sealed key opens with the device token,
which is what the Rust client does in `relay-client`.

## Posting a signed webhook by hand

Meta will not reach localhost, so sign the body yourself:

```sh
BODY='{"object":"whatsapp_business_account","entry":[{"id":"waba-1","changes":[{"field":"messages","value":{"messaging_product":"whatsapp","metadata":{"display_phone_number":"201000000000","phone_number_id":"pn-1"},"contacts":[{"profile":{"name":"Ahmed"},"wa_id":"201000000000"}],"messages":[{"from":"201000000000","id":"wamid.local.1","timestamp":"1766400000","type":"text","text":{"body":"hello"}}]}}]}]}'
SIG=$(printf '%s' "$BODY" | openssl dgst -sha256 -hmac "$META_APP_SECRET" | sed 's/^.* //')
curl -s http://localhost:8787/v1/webhooks/whatsapp \
  -H "x-hub-signature-256: sha256=$SIG" \
  -H 'content-type: application/json' \
  --data "$BODY"
```

A correct setup answers `{"accepted":1,"duplicates":0,"unresolved":0}`. Posting the same body again
answers `duplicates:1`, which is the dedupe path.

## Rust

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Optional features, off by default:

```sh
cargo test -p unified-storage --features sqlcipher
cargo build -p unified-channel-telegram --features tdlib
```

## Design tokens

```sh
node design/validate-themes.mjs            # summary
node design/validate-themes.mjs --verbose  # every contrast pair
```

## Gotchas

- **Changing `MASTER_KEY` makes every stored message unreadable.** Account keys are wrapped under it.
  Rotating it means re-wrapping every key, which this build does not implement.
- **Changing an envelope context string** (`relay-message-v1`, the pairing and device wrap infos)
  invalidates everything sealed with the old one. They are part of the on-disk format.
- **`wrangler dev` and D1**: `--local` uses a SQLite file under `.wrangler/`, which is gitignored. A
  fresh clone needs `npm run db:local` once.
- **The relay refuses plain HTTP** for its own URL in the Rust client, except `http://localhost`.
