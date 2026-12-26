# unified-inbox

[العربية](README.ar.md) | English

An open source unified inbox for messaging accounts you own. One Android app, a Rust core,
and a small Cloudflare Worker relay. Five channels from day one: WhatsApp Cloud API,
Facebook Messenger, Instagram, TikTok Business Messaging, and Telegram.

The project is AGPL-3.0 licensed and built so a new channel is a new crate plus one registration
line. Nothing in `core` knows about Meta, TikTok, or Telegram.

**Status: milestone 2.** Milestone 1 (core, channel adapters, crypto, storage, relay, docs) is
compiled and tested on a real toolchain: the Rust workspace tests pass, `clippy -D warnings` is
clean, and the relay passes its Node test suite after `npm run build`. Milestone 2, the Android app,
is written in Rust with Slint, **builds locally**, and is **installed and running on a real Android
phone**: it has been used for hours on the device, its vault key is sealed by the Android Keystore,
and the activity teardown that used to abort the process is fixed. It has never run on an emulator,
and no CI has built it since the code moved to GitHub. See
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
- The relay encrypts message bodies before writing them to storage. While an account is still in
  the older symmetric format it holds the message key and can open what it stores. Once every
  active device has published a public key the account flips to the sealed format, and from then on
  the relay seals each body to the account's public key and cannot open it. Either way the relay
  holds the plaintext in memory while it processes the provider's webhook, so the gain is at rest:
  a database dump, a backup, or an operator reading the store. Message bodies are still not end to
  end encrypted between people, because the sender is the provider.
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

**What runs where.** CI is on GitHub and it runs on every push to `main`.
`.github/workflows/ci.yml` runs the Rust workspace with rustfmt, clippy and the tests, the Cloudflare
worker's typecheck and tests, the design tokens, and a security scan. It does not compile the Android
app: its Android APK job is gated on `ENABLE_ANDROID_BUILD` and the four signing secrets, which are
not set here, so it skips on every push and says so in its name.

The Android app is compiled and booted by `.github/workflows/emulator.yml`. Its build job makes one
APK per ABI (arm64-v8a, armeabi-v7a, x86_64, x86), and then one leg per API level from 24 to 36 boots
a fresh emulator, installs the x86_64 APK, launches the app, drives a swipe on the folder strip,
opens a conversation, presses back, and keeps its screenshots, logcat and a one-line verdict on the
`ci/emulator-evidence` branch. That workflow is the only place in CI where the app crate is compiled,
and it needs no secrets: the emulator installs a debug-signed APK, whose signature only has to match
itself.

`.gitlab-ci.yml` is the pipeline from when the code lived on GitLab, with a `windows-runner` job that
has no GitHub equivalent. It is kept in the tree for reference and is not run.

The same steps run locally, and this is the sequence that produced the APK on the phone:

```sh
bash android/native-build.sh                    # the Rust library, for the ABIs you asked for
cd android && gradle :app:assembleDebug \
  -Punifiedinbox.compileSdk=36 -Punifiedinbox.abis=arm64-v8a
```

which is exactly what produced the APK running on the phone today.

The Android build has one divergence worth knowing before you touch it: the app **targets API 37**
but CI **compiles against API 36**, because the canary platform declares its level as `37.0` and the
Android Gradle Plugin cannot resolve that. The build reads `-Punifiedinbox.compileSdk` for both
values. Also: Gradle packages a prebuilt library from `android/app/src/main/jniLibs/` and does not
compile the Rust crate, so a stale copy there produces a successful build of the wrong app. Both
traps, the exact toolchain, and how to verify a package are in
[docs/android-build.md](docs/android-build.md).

Setting up the assistant on a Windows machine, in Egyptian Arabic, step by step:
[docs/setup-guide-ar.md](docs/setup-guide-ar.md). It uses the sample knowledge base at
`kb-sample.csv` (three products, for a first run) and a prebuilt `agent-runner.exe`. **The prebuilt
runner is not published yet.** The only job that builds it is `windows-runner` in `.gitlab-ci.yml`,
and GitLab is not run any more, so build it yourself with
`cargo build --release --target x86_64-pc-windows-gnu --bin agent-runner`, or run the agent node from
source.

**The app has no screen reader support on Android.** Slint's Android backend publishes nothing to
Android's accessibility services: the tree a screen reader reads is empty, so TalkBack announces
nothing and no control can be reached by name. It affects every screen rather than one control, and
labelling the interface does not change it, because the labels have no bridge to cross. The cause is
in Slint's Android backend, not in this app's UI code.

Upstream is working on it: `slint-ui/slint#14976`, "android: Accessibility support through
AccessKit", is open and in review, part of a seven-part series whose first part is already merged.
There is no date for a release, and this app does not vendor the patch.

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
| Rust workspace | Compiled and tested on rustc 1.100.1: `cargo test --workspace` runs 227 tests, all passing, and `cargo fmt --check` and `clippy --all-targets -D warnings` are clean |
| Android app | **Built locally and installed on a real Android phone.** The library is compiled for arm64 with the NDK's own clang and packaged with Gradle. On the device: the vault key is sealed by the Android Keystore, the sample accounts stay out of the sync path, the state restore and the Android back gesture both work, and the abort that used to kill the process on every start is fixed. The back-and-restore fix is installed and being tested rather than confirmed. **No emulator coverage at all**, and no CI has built it since the move to GitHub |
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

AGPL-3.0, see [LICENSE](LICENSE), which is the canonical licence text, unmodified.
Copyright (C) 2026 The unified-inbox authors.

Running a modified version as a network service means offering its source to the people using it, which is the point of the licence rather than a side effect.
