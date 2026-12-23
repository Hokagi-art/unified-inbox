# Verification status

What was actually run, and what was not. This file exists so nobody has to guess.

## Environment

The milestone was written in a Linux container with Node 22.24, npm 10.9 and a TypeScript compiler.
It had **no Rust toolchain, no Android SDK and no `wrangler` login**. So:

| Part | Status |
| --- | --- |
| `relay/` TypeScript | **Typechecked** with `tsc -p tsconfig.json` (TypeScript 5.9.3), zero errors |
| `relay/` behaviour | **Tested** with `node --test` against real SQLite through a D1 shim: 30 tests, 30 passing |
| `relay/migrations/0001_init.sql` | **Applied** by every test run; the schema is exercised by real queries |
| `design/` themes | **Validated** by `node design/validate-themes.mjs`: 5 themes, 90 contrast pairs, 0 failures |
| Rust workspace | **Not compiled.** No `cargo` was available. Syntax was written carefully and reviewed, but the first `cargo check` will find something |
| Rust unit tests | Written, **never executed** |
| Android app | Not written; milestone 2 |
| Live provider calls | None. No Meta, TikTok or Telegram credentials were used |
| Envelope interop between Rust and TypeScript | **Unproven.** Each side tests itself; no cross-language vector has been produced |
| `wrangler dev` / `wrangler deploy` | **Not run.** The Worker is exercised through its `fetch` handler directly |

## Commands that were run

```sh
cd relay && npm install && npm run build
cd relay && node --test --experimental-sqlite test/*.test.mjs
node design/validate-themes.mjs --verbose
```

## Bugs the tests caught

Both were real, and both would have shipped:

1. **TikTok signature verification was broken twice.** The header parser split on `=` with a limit,
   which truncated base64 padding, and the comparison lowercased both sides, which destroys a
   case-sensitive base64 signature. Fixed by splitting on the first `=` and comparing constant time
   without case folding.
2. **Webhook dedupe did not dedupe.** The INSERT correctly ignored a duplicate, but the function
   returned the existing sequence number, so a provider retry was counted as a new message. Fixed by
   returning 0 when `meta.changes` is 0.

## What to do first in the next environment

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The very first command should be `cargo fmt --all`: the Rust sources were written without a
toolchain, so they are consistent by hand but not necessarily rustfmt-clean, and the CI job runs
`cargo fmt --all -- --check`. Run the formatter once and commit the result before the first push.

Then add the interop test described in `docs/relay-api.md`: seal a fixed payload with a fixed key in
Rust, open it in TypeScript, and the reverse. Until that passes, treat the two envelope
implementations as compatible by inspection only.

## Second pass: a real toolchain run (2026-12-23, Cairo)

The first pass was written without a toolchain. This pass compiled and ran everything on
rustc 1.100.1 / cargo 1.100.1 (stable) and Node v22.24.0.

What was run, in order:

| Command | Result |
|---|---|
| `cargo check --workspace` | failed first (see fixes), then clean |
| `cargo fmt --all` | applied; `cargo fmt --all --check` now clean |
| `cargo test --workspace` | **148 passed, 0 failed** |
| `cargo clippy --workspace --all-targets -- -D warnings` | **clean** |
| `cd relay && npm run build && npm test` | **30 passed, 0 failed** |
| `node design/validate-themes.mjs` | 5 themes, 90 contrast pairs, 0 failures |

Fixes this pass needed, all committed:

1. `rust-toolchain.toml` pinned 1.83.0, which cannot parse a transitive dependency that
   requires edition 2024 (`zeroize_derive`). Moved the pin to `stable`.
2. `core/src/inbox.rs` referenced a `MessageKind::Sticker` variant that does not exist.
   Previews now detect a sticker through `attachments[].kind` instead of inventing a kind.
3. `core` did not re-export `SyncCursor`, which `relay-client` imported from the crate root.
4. `relay-client` tests implemented `HttpTransport` with `#[async_trait]` but the crate had no
   `async-trait` dev-dependency.
5. `channels/telegram` tests called `.to_vec()` on a `&str`.
6. Three `debug_hides_secrets` tests (instagram, messenger, telegram) asserted the rendered
   `Debug` string does not contain `tok`/`sec`/`ver`, which it always does through the *field
   names* (`access_token`, `app_secret`, `verify_token`). They now assert on the values and on
   the `<redacted>` markers, which is what the tests meant. The redaction itself was correct.
7. `channels/tiktok` broken-content test never reached the content parser because its payload
   carried no `user_openid`, so the account lookup returned an unknown event first.
8. `channels/whatsapp` and `core::quota` test helpers built wall-clock hours ≥ 24, which is
   invalid and panicked; they now offset from midnight.
9. `channels/whatsapp` status/reaction test asserted a specific event order, which the parser
   does not promise; it now looks each event up.
10. `core::quota::window_slides` expected the wrong count after a second send (boundary case).
11. Clippy: unused import, elidable lifetime, redundant closure, field-assignment-outside-init,
    two dead-code items, and unused workspace dependencies.
12. `relay/package.json` `test` script now builds first, because the tests import `dist/`.

Still not verified: `wrangler dev`/`deploy` against real Cloudflare, the cross-language envelope
interop vector, and any live provider call. The Android app does not exist yet.

## Third pass: milestone 2, the Android app (2026-12-23, Cairo)

Same environment as the second pass: **no Android SDK, no NDK, no Gradle, no Rust toolchain**. The
Android app was therefore written and reviewed, not built. Nothing in `android/` has been compiled.

What was run in this pass:

| Command | Result |
|---|---|
| `cd relay && npm run build` | clean |
| `node --test --experimental-sqlite test/*.test.mjs` | **31 passed, 0 failed** |
| `node design/validate-themes.mjs` | 5 themes, 90 contrast pairs, 0 failures |

The relay test count moved from 30 to 31 because pairing now returns the joined account and
bootstrap accepts `Authorization: Bearer`; both have a test.

### What changed in shared code (Rust side, uncompiled)

These are the highest risk items for the next toolchain pass, because they touch crates that
already had 148 green tests:

1. `core::WebhookEvent` now derives `Serialize`/`Deserialize` and is adjacently tagged
   (`{ "kind": "...", "event": {...} }`) so it matches what the Worker stores. If the tag shape is
   wrong, sync fails at the first message; `relay-client` has a test asserting the wire shape.
2. `relay-client`: `StoredMessage::open` now returns a `WebhookEvent` instead of a `Message`,
   `PairingResult` gained `account`, `BootstrapResult` and `PairedAccount` are new, and
   `RelayClient::bootstrap_account` was added.
3. The relay seals the account key for a pairing claim with the **decoded** pairing secret. Before
   this pass it used the base64url text, which no Rust client could have opened; the relay test
   unwraps with the same decoded bytes now.

### Not verified at all

- `cargo check --workspace` after those Rust changes.
- `cargo check --manifest-path android/Cargo.toml` (Slint, the app modules, the Slint markup).
- `cargo fmt`/`clippy` on `android/`: it is excluded from the workspace, so the CI `rust` job does
  not cover it.
- `cargo ndk` and Gradle: no APK, no emulator, no device run.
- Every Slint construct in `ui/app.slint` and `ui/theme.slint`. The markup was written to avoid the
  usual traps (sizes as minimums inside layouts, no int-to-string in a `Text`, no geometry bindings
  in layouts, `<=>` for form fields), but "written to avoid" is not "compiled".

### Commands for the next pass, in order

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo check --manifest-path android/Cargo.toml          # desktop Slint build, fastest signal
cargo fmt --manifest-path android/Cargo.toml -- --check

cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs \
  build --release --manifest-path android/Cargo.toml
cd android && gradle :app:assembleDebug
```

The desktop check in the middle is the one that matters most: it type-checks the app crate and
compiles both `.slint` files, which is where a first-build failure is most likely.
