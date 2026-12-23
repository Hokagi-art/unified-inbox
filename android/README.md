# The Android app (milestone 2)

A Slint UI over the existing Rust crates. The app owns no channel logic, no crypto and no SQL: it
reads what the user tapped, calls `unified-core`, `unified-storage`, `unified-relay-client` and the
channel adapters, and pushes the result back into Slint properties. The relay is only used for
sync, pairing and the device list; sending goes from the device straight to the provider.

**Status: written, not built.** There is no Android SDK, NDK, Gradle or Rust toolchain in the
environment this was written in, so nothing in this directory has been compiled, and no APK exists.
`docs/verification.md` lists exactly what to run on a machine that has the toolchain.

## What it does

| Screen | What the user can do |
| --- | --- |
| Inbox | Every thread across every linked account, unread badges, per-channel chips, pull to refresh |
| Thread | The conversation, send a text, see failed sends, mark read |
| Accounts | Create an account on the relay with the bootstrap token, join one by QR, attach a provider token to an account this device paired into |
| Pair a device | Show a pairing QR (account key sealed under a single use secret), or paste one and join |
| Settings | Light / dark / system, five preset themes, the at-rest storage line |
| Devices | Every device on the account, revoke one, and the key rotation that follows |

## Layout

```
android/
  Cargo.toml              its own crate, outside the root workspace (excluded there on purpose)
  build.rs                slint-build: compiles ui/*.slint
  ui/theme.slint          the Theme global (every colour, radius and size) plus TokenButton and ChannelChip
  ui/app.slint            the six screens; Rust owns all state
  src/lib.rs              module wiring, slint::include_modules!, android_main
  src/app.rs              every callback, every property push, the background sync loop
  src/state.rs            the one place that talks to unified-storage; row models for the UI
  src/relay.rs            sync, pairing, device list, revocation
  src/outbound.rs         send from this device through the channel adapters
  src/vault.rs            sealed secret store: account key, device token, provider credentials
  src/theme.rs            design/tokens.json + design/themes/*.json -> the Slint global
  src/qr.rs               pairing payload -> Slint image
  src/format.rs           time, initials, previews, byte sizes
  src/runtime.rs          one Tokio runtime for background work
  settings.gradle.kts     Gradle settings
  build.gradle.kts        plugin versions
  app/build.gradle.kts    the application module; also a cargoNdkBuild task
  app/src/main/AndroidManifest.xml   NativeActivity, no Java or Kotlin code
```

## Building it locally

Prerequisites: Rust stable with the Android targets, `cargo-ndk`, the Android SDK with NDK 27 and
platform 35, JDK 17, Gradle 8.7 (or generate the wrapper with `gradle wrapper`).

```bash
# 1. the Rust side, for the ABIs the app ships
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
  -o android/app/src/main/jniLibs \
  build --release --manifest-path android/Cargo.toml

# 2. the APK
cd android && gradle :app:assembleDebug
```

`gradle :app:cargoNdkBuild` runs step 1 from inside Gradle.

For UI work on a desktop, the same crate builds as a normal binary and needs no emulator:

```bash
cargo run --manifest-path android/Cargo.toml --bin unified-inbox-app -- /tmp/unified-inbox-data
```

That desktop build needs the usual Slint Linux dependencies (a C++ toolchain and fontconfig). It is
the fastest way to see the screens; it has not been run here either.

## Two design decisions worth knowing

**Provider tokens never reach the relay.** The QR code carries the account key, sealed under a
single use pairing secret. It does not carry the provider token, because the relay must not be able
to send as the user. A device that joined by QR can read immediately and must have its own provider
token pasted in before it can send; the accounts screen offers that path and says so.

**Credentials live in the vault, not the database.** `vault.json` is sealed with a 32 byte key in
`vault.key`, and the SQLite database only ever holds message content. Wrapping that key with the
Android keystore is the one piece of platform code still missing; until then the key is a file in
app-private storage, which is protected by the OS sandbox and by full-disk encryption but not by the
keystore. This is written down in `docs/security-model.md` as an open item, not as a claim.

## Not done yet

- Keystore wrapping for `vault.key` (needs a JNI call or a small Kotlin shim).
- Push notifications: sync is on demand (the refresh button) plus a sync when the app resumes.
- Media messages: the adapters can parse attachments, the UI shows text only.
- Anything involving the app actually running: no build, no emulator, no device test yet.
