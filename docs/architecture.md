# Architecture

## What the app is

One Android app that shows the messaging accounts you already own in one inbox: WhatsApp Cloud
API, Facebook Messenger, Instagram, TikTok Business Messaging, and Telegram. A Rust core holds the
domain model, the channel adapters, the crypto and the local database. A small Cloudflare Worker
receives provider webhooks and stores what they carry, encrypted, until every linked device has
pulled it.

## Why a relay at all

WhatsApp, Messenger, Instagram and TikTok push messages to an HTTPS endpoint that must be reachable
all the time. A phone is not that endpoint: it sleeps, it loses signal, it changes network. So the
relay is the always-on receiver, and the phone pulls from it.

The relay is deliberately dumb. It does not send messages, it does not hold provider tokens, and it
does not keep messages forever.

```
                 provider webhooks
                        |
                        v
  +---------------------+----------------------+
  |  Cloudflare Worker relay                   |
  |  verify -> normalize -> seal -> store (D1) |
  |  pairing, device list, key rotation        |
  +---------------------+----------------------+
                        ^
             pull (encrypted)  |  ack cursor
                        |
  +---------------------+----------------------+
  |  Android app                               |
  |  Slint UI  ->  Rust core (same process)    |
  |  channels, inbox, crypto, SQLite           |
  +---------------------+----------------------+
                        |
                        |  outbound: device -> provider, with the account's own token
                        v
                 WhatsApp / Meta / TikTok / Telegram
```

## Crates

| Crate | Responsibility | Depends on |
| --- | --- | --- |
| `core` | domain types, `Channel` trait, inbox model, sync cursor, quota, theme selection | nothing internal |
| `crypto` | account key, XChaCha20-Poly1305 and AES-GCM envelopes, HKDF, device key rotation, pairing wrap | `core` |
| `storage` | SQLite schema, migrations, repositories, at-rest plan | `core`, optionally `crypto` |
| `channels/whatsapp` | Graph API send, webhook parse, signature check | `core` |
| `channels/messenger` | Page conversations | `core` |
| `channels/instagram` | professional account messaging | `core` |
| `channels/tiktok` | Business Messaging | `core` |
| `channels/telegram` | Bot API, plus TDLib for user accounts | `core` |
| `relay-client` | typed client for the relay API | `core`, `crypto` |
| `relay/` (TypeScript) | the Worker itself | Cloudflare runtime |

The dependency rule is one-way: `core` knows nothing about any provider, and a channel crate never
imports another channel crate. That is what makes "add a channel without touching the core" true
rather than aspirational.

## The Channel trait

```rust
#[async_trait]
pub trait Channel: Send + Sync + fmt::Debug {
    fn id(&self) -> ChannelId;
    fn capabilities(&self) -> ChannelCapabilities;
    fn verify_webhook(&self, request: &WebhookRequest) -> Result<WebhookOutcome>;
    async fn send(&self, request: SendRequest) -> Result<SendReceipt>;
    async fn mark_read(&self, account: &AccountRef, id: &str) -> Result<()> { /* unsupported */ }
}
```

`WebhookRequest` is a plain struct with method, path, lowercase headers, query and raw bytes, so an
adapter can be tested with a fixture and no HTTP server. `WebhookOutcome` is one of `Challenge`
(reply with this text), `Events` (normalized events) or `Ignored` (with a reason for the log).

Outbound HTTP goes through `HttpTransport`, a two method trait. Tests use a fake that records calls;
the app uses `ReqwestTransport`. No adapter opens a socket itself.

## Message flow, inbound

1. Provider posts to `https://<relay>/v1/webhooks/<channel>`.
2. The relay verifies the signature over the raw bytes, before parsing anything.
3. The channel parser turns the payload into `ParsedEvent`s, each naming the provider's account id.
4. The relay resolves the account row, unwraps the account key, and seals the normalized event with
   the relay message context.
5. The event is appended to the account's stream with a per-account sequence number. The dedupe key
   makes a provider retry a no-op.
6. Each device pulls with its own cursor, opens the envelope with the account key, and writes the
   message to its local SQLite.

## Message flow, outbound

The device sends straight to the provider with the account's own token. The relay is not in the
path, which keeps provider tokens off the server and keeps sends working when the relay is down. The
cost is that the relay cannot rate limit or retry for you, so `core::quota` and the outbox in
`storage` do that on the device.

Messenger and Instagram echo the Page's or account's own messages back over the webhook. Those
echoes become outbound messages, which is how a second device learns what the first one sent without
a separate sync channel.

## Local storage

One SQLite file per device: `accounts`, `threads`, `messages`, `attachments`, `cursors`, `outbox`,
`meta`. The schema ships as forward-only migrations tracked in `PRAGMA user_version`. Message
payloads are stored as JSON, or as a sealed envelope when a body cipher is configured. SQLCipher is
the layer that actually encrypts the file; see `docs/security-model.md`.

## Threads

A thread id is derived from the account and the peer (`ThreadId::for_account_peer`), so the relay
and every device compute the same id without a lookup table, and a thread keeps its identity across
syncs.

## The Android client

The client is Rust, not Kotlin: `android/` is its own crate (excluded from the root workspace) that
depends on `core`, `storage`, `crypto`, `relay-client` and the five channel adapters, and draws with
Slint. That removes the FFI bridge a Kotlin UI would need: the screens call the same types the tests
call, and there is no serialization boundary to get wrong.

```
android/ui/app.slint   the six screens; no logic, only bindings and callbacks
android/src/app.rs     callbacks -> crate calls -> property pushes, on the UI thread only
android/src/state.rs   the only module that touches unified-storage; builds the row models
android/src/relay.rs   sync, pairing, device list, revocation (the only network the UI waits on)
android/src/outbound.rs  send from the device, through the same adapters the relay uses
android/src/vault.rs   sealed secret store: account key, device token, provider credentials
```

Three consequences worth stating plainly:

- **Sending does not go through the relay.** The device builds the provider request itself with the
  account's own token, so the relay never holds a provider token and a relay outage does not stop
  the outbox. The cost is that retries and rate limits live on the device.
- **Pairing carries the account key, not credentials.** A device that joins by QR can read
  immediately; it needs its own provider token before it can send. The accounts screen has that
  path and says so.
- **The UI thread never blocks.** Every network call runs on one Tokio runtime and comes back
  through `slint::invoke_from_event_loop`; the state mutex is never held across an `await`.

## What is deliberately missing

- No server side search: the relay cannot read what it stores, in the sense that it has no index.
- No push notifications yet: devices poll. Web push and FCM are milestone 3.
- No message editing or deletion beyond what a provider reports.
- No group management for WhatsApp or Messenger; the adapters treat a group as a thread.
