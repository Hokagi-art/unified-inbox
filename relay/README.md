# relay

The Cloudflare Worker that receives provider webhooks, seals what they carry with the account key,
stores it with a TTL, and hands it to paired devices.

```sh
npm install
cp .dev.vars.example .dev.vars    # fill in your own secrets
npm run build                     # tsc
npm test                          # node --test, real SQLite, 30 tests
npm run db:local                  # apply migrations to the local D1
npm run dev                       # wrangler dev
```

Layout:

```
src/index.ts            router and the scheduled cleanup entry point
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
