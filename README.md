# unified-inbox

[العربية](README.ar.md) | English

An open source unified inbox for messaging accounts you own. One Android app, a Rust core,
and a small Cloudflare Worker relay. Five channels from day one: WhatsApp Cloud API,
Facebook Messenger, Instagram, TikTok Business Messaging, and Telegram.

The project is MIT licensed and built so a new channel is a new crate plus one registration
line. Nothing in `core` knows about Meta, TikTok, or Telegram.

**Status: milestone 2.** Milestone 1 (core, channel adapters, crypto, storage, relay, docs) is
compiled and tested on a real toolchain: the Rust workspace tests pass, `clippy -D warnings` is
clean, and the relay passes 77 tests after `npm run build`. Milestone 2, the Android app, is written
in Rust with Slint and **builds in GitLab CI**: the pipeline produces a release APK as an artifact.
It has not been installed on a device or an emulator yet. See
[Verification status](#verification-status).

The app runs on **Android 7.0 (API 24) and newer**: `minSdk 24` and `targetSdk 37` in
`android/app/build.gradle.kts`.

The target is Android 17 (API 37), but the platform only ships from the SDK's canary channel as
`platforms;android-37.0`, and the Android Gradle Plugin cannot resolve the decimal version it
declares. CI therefore compiles against the stable `android-36` platform with
`-Punifiedinbox.compileSdk=36` and keeps the target at 37. The whole story is in
[docs/android-build.md](docs/android-build.md).

## Read this first: it is not end to end encrypted

A unified inbox that talks to Meta and TikTok cannot be end to end encrypted. This project
does not pretend otherwise:

- WhatsApp Cloud API, Messenger, Instagram, and TikTok deliver message content to the relay
  in plaintext inside TLS, because that is how their webhooks work. Meta and TikTok can read
  every message before the relay ever sees it.
- The relay encrypts message bodies before writing them to storage, but it holds the account
  key in memory while doing that. Whoever controls the relay can read the messages.
- Telegram user accounts over TDLib are the exception in spirit: TDLib talks to Telegram
  directly from the device, and the relay never receives those messages unless you route
  them there.

`docs/security-model.md` states the full set of limits, including what an attacker with the
relay's master secret can do.

## Channels

| Channel | API | Accounts | Notes |
| --- | --- | --- | --- |
| WhatsApp | Cloud API (Graph) | Per phone number ID | 24 hour customer service window; templates outside it |
| Messenger | Graph API, Page conversations | Per Page | Needs `pages_messaging` and app review |
| Instagram | Graph API, professional account | Per IG user ID | Needs an Instagram professional account linked to a Page |
| TikTok | Business Messaging API | Per business account | Access is request only; outbound is capped (10 messages per 48 hours per conversation) |
| Telegram | Bot API and TDLib | Bot: per bot. User: unlimited | The only channel where multiple personal accounts are genuinely unlimited |

Channel limits are real and documented per channel in `docs/channels/`.

## Architecture

```
 Android app (Rust + Slint UI)
   |
   |  rust core: domain, inbox, channel adapters, crypto, storage
   v
 device SQLite (SQLCipher ready)
   ^                    |
   |  encrypted pull    |  outbound send goes device -> provider directly
   |                    v
 Cloudflare Worker relay  <---  webhooks  ---  Meta / TikTok / Telegram
   |
   +-- D1: accounts, devices, pairing, encrypted message rows with TTL
```

- **Outbound** messages leave the device and go straight to the provider with the account's
  own token. Provider tokens never reach the relay.
- **Inbound** webhooks land on the relay, get normalized, sealed with the account key, and
  stored with a bounded TTL. Devices pull with a sync cursor and keep the full local copy.
- **Pairing**: the first device creates the account key. A new device scans a QR code that
  carries a single use pairing secret, claims it, and receives the account key sealed under
  that secret.
- **Revocation** rotates the account key. The revoked device keeps what it already has
  locally (it has the old key) and receives nothing new.

## Repository layout

```
core/                 domain types, Channel trait, inbox model, sync cursor, quota
crypto/               XChaCha20-Poly1305 envelopes, HKDF key derivation, key rotation
storage/              SQLite schema, migrations, repositories, encrypted-at-rest plan
channels/whatsapp/    Graph API client, webhook structs, signature verification
channels/messenger/   Graph API Page conversations
channels/instagram/   Graph API professional account messaging
channels/tiktok/      Business Messaging API (endpoint must be confirmed, see docs)
channels/telegram/    Bot API adapter and TDLib bindings for user accounts
relay-client/         typed client for the relay (pairing, sync, key rotation)
relay/                Cloudflare Worker: webhooks, pairing, encrypted store, TTL cleanup
docs/                 architecture, security model, per channel runbooks, roadmap
android/              the Android app: a Slint UI over the same crates (own Cargo project)
```

## Quick start

Rust workspace:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Android app (needs the Android SDK, NDK 27, JDK 17 and cargo-ndk; none of it is exercised here):

```sh
cargo check --manifest-path android/Cargo.toml      # desktop check, also compiles the .slint files
cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs \
  build --release --manifest-path android/Cargo.toml
cd android && gradle :app:assembleDebug
```

Relay:

```sh
cd relay
npm install
npm run build        # tsc
npm test             # node --test against real SQLite
cp .dev.vars.example .dev.vars   # fill in your own secrets, never commit it
npx wrangler d1 migrations apply unified-inbox --local
npx wrangler dev
```

`docs/local-development.md` covers the local relay loop, including how to post a signed
webhook without a Meta app.

## Building it

One Android app (Rust, Slint), a Rust core with one crate per channel, a small relay that runs on
Cloudflare Workers, and an agent node that turns incoming messages into drafts with a local model.
The relay is the only piece that sees provider webhooks; the account key it holds is what seals
message bodies before they are stored.

**CI is GitLab** (`.gitlab-ci.yml`), five jobs: `rust` (fmt, clippy with `-D warnings`, workspace
tests), `design-tokens`, `worker` (relay build and its Node test suite), `windows-runner` (cross-
builds `agent-runner.exe` with mingw and a static CRT, so nobody has to install Rust on Windows),
and `android-apk` (the release APK, via `ci/gitlab-build-apk.sh`). A green pipeline on
`fix/data-correctness` produces both binaries as artifacts.

The Android build has one divergence worth knowing before you touch it: the app **targets API 37**
but CI **compiles against API 36**, because the canary platform declares its level as `37.0` and the
Android Gradle Plugin cannot resolve that. The build reads `-Punifiedinbox.compileSdk` for both
values. Also: Gradle packages a prebuilt library from `android/app/src/main/jniLibs/` and does not
compile the Rust crate, so a stale copy there produces a successful build of the wrong app. Both
traps, the exact toolchain, and how to verify a package are in
[docs/android-build.md](docs/android-build.md).

Setting up the assistant on a Windows machine, in Egyptian Arabic, step by step:
[docs/setup-guide-ar.md](docs/setup-guide-ar.md). It uses the sample knowledge base at
`kb-sample.csv` (three products, for a first run) and the `agent-runner.exe` from the CI artifacts.

**Credentials never go in this repository.** Provider tokens live in the app's sealed vault on the
device; the relay's secrets (`MASTER_KEY`, `BOOTSTRAP_TOKEN`, the Meta and Telegram values) live in
`.dev.vars` locally and in the deployment's secret store, never in a committed file. `.dev.vars` and
`agent.env` are gitignored. If you are about to paste a token into a file that git tracks, stop.

## Verification status

Honest accounting of what has actually been run:

| Part | State |
| --- | --- |
| `relay/` TypeScript | Typechecked with `tsc`, unit tested with `node --test` against a real SQLite database through a small D1 shim |
| `relay/migrations/0001_init.sql` | Applied to SQLite and exercised by the tests |
| Rust workspace | Compiled and tested on rustc 1.100.1: 148 tests pass, `cargo fmt --check` and `clippy --all-targets -D warnings` clean |
| Android app | **Builds in CI.** The GitLab job compiles the Rust library for arm64 with the NDK's own clang, packages it with Gradle and R8, and publishes the APK as a job artifact. It has **not** been installed or launched on a device or emulator |
| Real provider calls | None. No Meta, TikTok, or Telegram credentials were used, and no live endpoint was called |

## Publishing to Google Play

Two facts that shape the timeline, recorded so nobody is surprised later:

- **Privacy policy URL.** The Play listing requires a public URL for a privacy policy. The text is
  ready in `docs/privacy-policy.md` (English and Arabic) and has to be hosted somewhere public before
  the listing can go up.
- **12 testers for 14 days.** A new personal Play developer account has to run a closed test with at
  least 12 testers who stay opted in for 14 consecutive days before it can promote a build to
  production. That is two weeks of calendar time after the first upload, not work that can be
  compressed.

## License

AGPL-3.0, see [LICENSE](LICENSE). Running a modified version as a network service means offering its source to the people using it, which is the point of the licence rather than a side effect.
