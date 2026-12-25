# relay

The Cloudflare Worker that receives provider webhooks, seals what they carry with the account key,
stores it with a TTL, and hands it to paired devices.

```sh
npm install
cp .dev.vars.example .dev.vars    # fill in your own secrets
npm run build:wasm                # the sealing module and the QR module, from the Rust crates
                                  # (needs the wasm32 target)
npm run build                     # tsc
npm test                          # node --test, real SQLite, 98 tests
npm run db:local                  # apply migrations to the local D1
npm run dev                       # wrangler dev
```

`npm run build:wasm` writes `src/sealing_module.wasm` and `src/qr_module.wasm`, neither of which is
committed. The QR module is built from the same crate the app draws its pairing screen with, so a
pairing code the relay renders and one the app renders cannot disagree; `test/qr_route.test.mjs`
compares them module for module against a fixture the app's own code path produced. The sealing
module, which is not committed: the Worker entry
imports it, and it is built from the same crate the app uses so the two cannot drift. Without it the
Worker still runs, but an account that has flipped to the sealed format refuses to store messages
rather than falling back to a format its devices cannot open.

Layout:

```
src/index.ts            router and the scheduled cleanup entry point
src/worker.ts           the Worker entry: loads the sealing module and registers the sealer
src/routes/             webhooks, pairing, messages, devices, accounts, health
src/channels/           one parser per provider
src/store.ts            every SQL statement
src/keys.ts             account key wrap, unwrap, rotation
src/envelope.ts         the sealed envelope format (shared contract with the Rust crate)
src/crypto.ts           WebCrypto helpers
src/signature.ts        Meta, Telegram and TikTok webhook authentication
migrations/             D1 schema
test/                   node:test suites plus a D1 shim over node:sqlite
```

Secrets are Worker secrets, never variables in `wrangler.toml`: `MASTER_KEY`, `BOOTSTRAP_TOKEN`,
`META_APP_SECRET`, `META_VERIFY_TOKEN`, `TELEGRAM_WEBHOOK_SECRET`, `TIKTOK_APP_SECRET`.

See `../docs/relay-api.md` for the routes and the event JSON contract, and
`../docs/security-model.md` for what this design does and does not protect.
