# SECURITY.md

A security review of the milestone 2 tree: dependency audit, secret scan, and a read of the
security-critical code (webhook authentication, relay authorization, key handling, storage, the
Android shell). It ends with what was **not** tested.

**No penetration test of a running relay has happened.** Nothing in this document comes from
attacking a deployed Worker, a real D1 database, or a real provider. Everything below was produced
by reading the code and by running the tests and scanners listed in
[What was actually run](#what-was-actually-run).

The project is **not end to end encrypted**. `docs/security-model.md` is accurate about that and
this review did not find anything that contradicts it.

## Findings

Severity is about this code as it stands, not about the severity label a scanner would print.

| id | severity | what an attacker could do | status | fix |
| --- | --- | --- | --- | --- |
| R-1 | Low | With a Worker secret unset (`META_APP_SECRET`, `TIKTOK_APP_SECRET`), every webhook delivery dies inside signature verification and returns **500 with the exception text** ("Zero-length key is not supported") to the caller. Not an authentication bypass: verification fails closed. It is a self-inflicted outage on a misconfigured deployment, plus internal detail in the response. | Fixed | `secretConfigured()` guard in `relay/src/signature.ts`: an unset or blank secret rejects before any crypto runs. Test: `relay/test/security.test.mjs` ("an unset META_APP_SECRET…", fails on the previous code with a 500). |
| R-2 | Low | Any internal error used to be returned to the caller as `message` in the 500 body, naming tables, bindings or secret formats. | Fixed | `relay/src/index.ts` logs the message and returns `{error:'internal_error', message:null}`. Test: "an internal failure returns a generic body, not the exception message" (fails on the previous code). |
| R-3 | Low | The pairing secret's hash was compared with `!==`, not constant time. Guessing is infeasible (32 random bytes, 5 minute TTL, single use), so this is about not contradicting the constant-time rule the rest of the file follows, and about a future shorter secret. | Fixed | `tokensMatch()` in `relay/src/routes/pairing.ts`. Test also pins that a wrong secret does not consume the ticket. |
| R-4 | Medium | **Envelope base64 mismatch.** The Worker writes `nonce`/`ciphertext` as base64url; the Rust `b64` deserializer only accepted standard base64. Any envelope whose encoding contained `-` or `_` failed to parse on the device, and `sync_account` skips such a message with `skipping a message this device cannot open`. A device silently loses messages that the relay considers delivered, and the cursor still advances. | Fixed | `crypto/src/b64.rs` accepts both alphabets. Test: `standard_and_url_safe_base64_both_parse`. |
| R-5 | Low | A channel binding with an **empty** secret accepted an empty header (`constant_time_eq_str("", "")` is true). Requires a misconfigured binding, but a blank field should never authenticate. | Fixed | `verify_secret_token` rejects an empty expected secret. Test: `an_unconfigured_secret_accepts_nothing`. |
| R-6 | Low | No rate limiting on `/v1/accounts`, `/v1/pairing/claim` or `/v1/keys`. Brute force is not realistic against 256-bit secrets, but an unauthenticated caller can make the relay do D1 writes (account creation, pairing tickets) at will. | Open | Needs Cloudflare rate limiting rules or a Durable Object counter. Documented, not implemented: it is a deployment configuration, not a code path. |
| R-7 | Low | `appendMessage` computes `MAX(seq)+1` inside the INSERT. Two concurrent webhook deliveries for one account can pick the same `seq`; the primary key conflict is not covered by the `ON CONFLICT (account_id, dedupe_key)` clause, so the second delivery throws a 500 and that event is lost (the provider retries). | Open | Retry the statement once on a constraint failure, or assign `seq` from a per-account counter row. Availability only; no integrity or disclosure impact. |
| A-1 | Medium | **Android: secrets in `Debug` output.** `Credentials` (access token, app secret, verify token) and `SessionRecord` (device token) derive `Debug`. Any `{:?}` on a session, in a panic message or a log line, prints working credentials. `docs/security-model.md` claims the opposite ("Debug implementations on every config type redact tokens and secrets"). | Open, not fixed | Replace the derives with hand written `Debug` impls that print `"<redacted>"`, the way `AccountKey` and `PairingSecret` already do, and add the same kind of test. Not applied here because the `android` crate cannot be compiled in this environment (no Android SDK/NDK, Slint needs fontconfig), and shipping an uncompiled edit to the app crate was judged worse than reporting it. |
| A-2 | Medium | **Android: the vault key sits next to the vault.** `vault.key` is written in the app's data directory with the default file mode and is not wrapped by the Android keystore (the module says so). Anyone who can read the app's private directory reads the vault: the sealing protects against a file copied *without* the directory, not against a rooted phone or an ADB backup. `allowBackup="false"` limits the second case. | Open, by design for now | Wrap `vault.key` with a keystore-held key (the documented next step), and write both files with mode 0600 until then. |
| D-1 | Medium (dependency) | `RUSTSEC-2026-0459`, `libsqlite3-sys` 0.28.0 (bundled SQLite < 3.54.0): crafted database + `-wal` pair with a different page size makes queries return uninitialised page-cache memory. **Reachability: local only.** The device database is created and written by the app in its private directory, so an attacker needs write access to that directory already, and the advisory needs the victim to open the crafted pair. Not reachable from the relay or from any provider payload. | Accepted risk | Upgrade path is `rusqlite` 0.41 / `libsqlite3-sys` 0.39, which needs Rust 1.89 (this workspace pins `rust-version = "1.79"`) and touches every `rusqlite` call site. Worth doing as its own change, not inside an audit. |
| D-2 | Info | `RUSTSEC-2026-0543`: `chrono` 0.4.46 is unmaintained. No vulnerability, no fixed release. | Accepted risk | Either keep it (widely used, no advisory against it) or plan a move to `time`. |
| D-3 | Low | `npm audit`: **0 vulnerabilities**. The Worker has no runtime dependencies; `typescript` and `@cloudflare/workers-types` are dev only, so nothing here ships inside the Worker bundle. | OK | Keep it that way; a runtime dependency would need review. |
| C-1 | Low | CI: `npm install` instead of `npm ci` meant the lockfile was not authoritative, so a newly published transitive version could enter a build. | Fixed | `.github/workflows/ci.yml` uses `npm ci`. |
| C-2 | Low | CI: actions are pinned to tags (`@v4`, `@v3`), not commit SHAs, and `cargo install cargo-ndk --locked` takes whatever version is current. A compromised action tag or a bad release runs in the workflow that holds the APK signing secrets. | Open | Pin every `uses:` to a SHA (Dependabot can maintain them) and pin `cargo-ndk` to an explicit version. `permissions: contents: read` and the gated Android job are already right. |
| S-1 | OK | Secret scan found no live credential, key or keystore: only placeholders in `relay/.dev.vars.example`, test fixtures with obviously fake tokens, and the documented `openssl rand` instructions. `.gitignore` covers `.dev.vars`, `*.jks`, `*.keystore`, `*.db`. | OK | Keep `.dev.vars.example` placeholder only; never commit a real `.dev.vars`. |

## What the code does right

Checked, not assumed:

- **Webhook authenticity.** Signatures are verified over the raw bytes (`readBody` keeps the
  buffer and the parsed value together; nothing is re-serialised before verification). Meta's
  `sha256=` hex HMAC and TikTok's `t=…,s=…` base64 HMAC are both compared in constant time, and
  TikTok's timestamp is bounded to ±300 s. Telegram uses the secret-token header, which is what
  Telegram offers. A forged payload gets `401` and nothing is written: `authenticateDelivery` runs
  before any parse or store.
- **Replay.** A captured Meta or Telegram delivery can be replayed, but `dedupe_key` is
  `UNIQUE (account_id, dedupe_key)` keyed on the provider message id, so a repeat is counted as a
  duplicate and not stored twice. TikTok replays are additionally stopped by the timestamp bound.
- **Rate limits and pairing attempts.** `POST /v1/accounts`, `POST /v1/pairing/claim`,
  `GET /v1/accounts/:id/keys` and the webhook routes are limited by fixed window counters in D1
  (`relay/src/ratelimit.ts`), per address through `cf-connecting-ip` and, on the account scoped
  routes, per account as well. Over the limit is `429 rate_limited` with `Retry-After` and no
  internal detail. A pairing ticket additionally burns after five wrong secrets, so the ticket
  secret cannot be guessed and a leaked ticket cannot be ground from many addresses. Tests:
  `relay/test/ratelimit.test.mjs`.
- **No phone + OTP login.** The app has no phone number and one time code login: devices pair with a
  single use ticket whose secret is 256 random bits, carried in the QR code, with a five minute
  expiry. If a phone + OTP flow is ever added, it has to follow the same rules the pairing flow
  already does: at most 5 attempts per code, a 60 second expiry, single use, and a correct entry
  invalidates the code so it cannot be replayed.
- **Relay authorization.** Every account-scoped route calls `authenticate` and then compares
  `auth.account.id` with the account id in the path, so a device token for account A cannot read
  account B's messages, devices or keys. Device tokens are stored as SHA-256 hashes; revocation is
  checked on every request, so a revoked device is cut off on its next call, not at token expiry.
  Pairing claims are single use via `UPDATE … WHERE claimed_at IS NULL`, and the claim is what
  decides the race.
- **Key handling.** The account key is 32 random bytes per account version, wrapped under the
  master key with HKDF salt = account id and AAD = `master-key:<account>:<version>`. Every wrap
  binds the recipient: the device wrap binds account id + device id, the pairing wrap binds the
  pairing id + device label, so a relay that swaps one for another produces ciphertext that does
  not open. Revocation revokes the device row *and* rotates the key, so a revoked device cannot
  read anything sealed after the rotation (it keeps what it already had, which the docs say). Old
  versions retire only once no stored message uses them.
- **No secrets in relay logs.** The only log lines are the cleanup summary and the error message;
  neither includes a token, key or plaintext body. (The Android side is the exception, A-1.)
- **Storage.** Every relay statement is parameterised (`?1`, `?2`…); the only string-built SQL is
  the `MESSAGE_SELECT` prefix in `storage/src/store.rs`, which interpolates a constant. The one
  `format!` into `execute_batch` (the SQLCipher `PRAGMA key`) is guarded by a 64-hex-character
  check. Message bodies are sealed before they reach D1; what is stored in clear is the metadata
  the docs list (peer ids, timestamps, direction, sizes).
- **Android shell.** One `NativeActivity`, `hasCode="false"`, `allowBackup="false"`, no exported
  services or receivers, no cleartext traffic configuration (so the platform default of
  HTTPS-only applies), and no intent extras are read. The exported launcher activity is the only
  component and has to be exported to be launchable.

## What could not be tested without a deployment

- **Nothing ran against a live Worker, D1 or a provider.** The relay tests run the real handler
  against an in-memory SQLite that mimics D1 (`relay/test/d1.mjs`). D1's own concurrency,
  statement size limits and `ON CONFLICT` behaviour under load are untested, which is exactly the
  area R-7 lives in.
- **No live pen test.** No port scan, no request flooding, no forged delivery against a real
  endpoint, no attempt to reach another account's data over the network. All authorization claims
  above come from reading the routes and from the unit tests.
- **Cloudflare-specific behaviour** (rate limiting, WAF, Workers request size caps, log retention)
  is configuration this repository does not contain. R-6 cannot be closed in code alone.
- **The Android app was not built or run.** No SDK, NDK or Gradle here, and the desktop check
  needs fontconfig. A-1 and A-2 come from reading `android/src`; nothing on a device was observed.
  The vault's file modes and keystore wrapping are unverified on real Android.
- **No fuzzing** of the provider parsers, the envelope parser or the QR payload parser. They are
  written defensively (`Result`, no `unwrap` on provider data) but that is not the same as fuzzed.
- **Real provider payload shapes** were only exercised through the fixtures in
  `channels/*/tests/fixtures`. TikTok's signature scheme in particular is flagged in the code
  itself as "confirm against current documentation before shipping".
- **Telegram has no body signature** by design (the secret token is a URL-path header), so a
  captured, still-valid Telegram POST can be replayed; dedupe catches it, but the relay cannot
  prove the sender.

## What was actually run

Commands and their real results, in this environment (Rust 1.100.1, Node 22.24.0, one core):

```
cargo-audit 0.23.0 (prebuilt binary, advisory-db fetched from github.com/RustSec/advisory-db)
$ cargo audit --file Cargo.lock
    Loaded 1689 security advisories
    Scanning Cargo.lock for vulnerabilities (200 crate dependencies)
    error: 1 vulnerability found!
    warning: 1 allowed warning found
    - libsqlite3-sys 0.28.0  RUSTSEC-2026-0459  6.8 (medium)  -> D-1
    - chrono 0.4.46          RUSTSEC-2026-0543  unmaintained  -> D-2

$ npm ci && npm audit            # relay/
    added 2 packages, and audited 3 packages in 3s
    found 0 vulnerabilities                                      -> D-3

$ npm test                       # relay/, tsc + node --test
    # tests 37   # pass 37   # fail 0        (31 before this review)

$ cargo test --workspace
    13 + 17 + 11 + 15 + 19 + 34 + 23 + 10 + 11 = 153 passed, 0 failed
    (150 before this review: +2 in crypto/src/b64.rs, +1 in core/src/webhook.rs)

$ cargo fmt --all                # clean after formatting the new code
```

Regression tests were checked against the pre-fix code, not just against the fix: restoring the
old `relay/src/signature.ts` and `relay/src/index.ts` makes
`an unset META_APP_SECRET does not accept the literal "undefined" as a signature` and
`an internal failure returns a generic body, not the exception message` fail
(`# pass 35 # fail 2`), and they pass with the fix in place. The other new relay tests pin
behaviour that was already correct (empty-header comparisons, single-use pairing), so they are
guards against regression rather than proof of a past bug.

`cargo-deny` could not run in this environment: the prebuilt binary failed with
`failed to run cargo: Permission denied (os error 13)` while resolving the manifest, so there is
**no** license, ban or source check in this report. Only `cargo-audit`'s advisory scan was run.

## Residual risk, stated plainly

Whoever operates the relay can read every message that passes through it, forge one, or withhold
one, because it holds the account key while it seals. That is in `docs/security-model.md` and this
review confirms it rather than softening it. Provider tokens stay on devices, but the providers
themselves (Meta, TikTok) read message content before it ever reaches the relay. If the goal is
conversations no server can read, this design is the wrong tool and no amount of hardening here
changes that.
