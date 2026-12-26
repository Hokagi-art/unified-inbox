# Relay API

Base URL: your Worker, for example `https://unified-inbox-relay.<account>.workers.dev`. Every route
is under `/v1`. Errors are JSON: `{ "error": "<code>", "message": "<detail or null>" }`.

Device authenticated routes need `Authorization: Bearer <device token>`.

## Routes

| Method | Path | Auth | Purpose |
| --- | --- | --- | --- |
| GET | `/v1/health` | none | liveness |
| GET | `/v1/webhooks/:channel` | verify token | Meta handshake, echoes `hub.challenge` |
| POST | `/v1/webhooks/:channel` | signature | provider delivery |
| POST | `/v1/webhooks/:channel/:accountId` | signature | provider delivery for a channel whose payload does not name the account (Telegram) |
| POST | `/v1/accounts` | `x-bootstrap-token` | create an account and its first device |
| POST | `/v1/accounts/:id/pairing` | device | create a pairing ticket |
| POST | `/v1/accounts/:id/webhook` | device | register the account's webhook with the provider (Telegram) |
| POST | `/v1/pairing/claim` | pairing secret | claim a ticket, receive the account key |
| GET | `/v1/accounts/:id/messages?cursor=&limit=` | device | pull events after a cursor |
| POST | `/v1/accounts/:id/cursor` | device | acknowledge a sequence |
| GET | `/v1/accounts/:id/devices` | device | list linked devices |
| POST | `/v1/accounts/:id/devices/:deviceId/revoke` | device | revoke and rotate the key |
| GET | `/v1/accounts/:id/keys` | device | fetch the active key, sealed for the caller |

`channel` is one of `whatsapp`, `messenger`, `instagram`, `tiktok`, `telegram`.

## Webhooks

The Meta channels and TikTok deliver to `/v1/webhooks/<channel>`: the app is one per provider, so
the account is resolved from the payload. A Telegram update never says which bot it arrived at, so a
bot is delivered to `/v1/webhooks/telegram/<account id>` instead, and the account named in the path
is checked before anything is stored.

Registering that URL is what `POST /v1/accounts/:id/webhook` does. The device sends the bot token
once in `{"bot_token": "..."}`; the relay calls Telegram's `setWebhook` with the account's URL and
its own delivery secret, and stores no part of the bot token. The answer is `{"registered": true,
"url": "..."}` or `502 provider_refused` with Telegram's own description.

## Error codes

`missing_token`, `bad_token`, `unknown_device`, `device_revoked`, `wrong_account`,
`bad_signature`, `bad_secret_token`, `bad_verify_token`, `bad_bootstrap_token`, `bad_body`,
`bad_channel`, `account_exists`, `account_missing`, `unknown_pairing`, `pairing_expired`,
`pairing_already_claimed`, `bad_pairing_secret`, `pairing_unusable`, `cannot_revoke_self`,
`unknown_device`, `rate_limited`, `method_not_allowed`, `not_found`, `internal_error`,
`unknown_account`, `not_a_bot_channel`, `bot_token_required`, `provider_refused`.

## Rate limits

Every route a stranger can reach is limited by fixed window counters in D1, and the account scoped
ones are limited per account as well as per address. Over the limit the relay answers
`429` with a `Retry-After` header in seconds and the body `{"error":"rate_limited","message":null}`.
Nothing about the counters, the window or the internal state is in the response.

| Route | Per address | Per account |
| --- | --- | --- |
| `POST /v1/accounts` | 10 per hour | — |
| `POST /v1/pairing/claim` | 20 per 10 minutes | 10 per 10 minutes |
| `GET /v1/accounts/:id/keys` | 120 per minute | 60 per minute |
| `/v1/webhooks/<channel>` | 600 per minute | — |

The address is `cf-connecting-ip`, which Cloudflare sets and a client cannot forge. A device that
syncs once a minute stays far below the key limits; a client that sees `429` should wait the number
of seconds in `Retry-After` and retry once, not immediately.

A pairing ticket also has an attempt budget: five wrong secrets burn it (`pairing_unusable`), so
guessing the 256 bit secret is not a strategy and a leaked QR code cannot be ground down from many
addresses. A ticket that is burned, claimed or expired never comes back.

## Bootstrap

```http
POST /v1/accounts
x-bootstrap-token: <BOOTSTRAP_TOKEN>
content-type: application/json

{ "channel": "whatsapp", "external_id": "123456123456", "display_name": "Business line",
  "device": { "label": "Pixel 8", "platform": "android" } }
```

```json
{ "account": { "id": "…", "channel": "whatsapp", "external_id": "123456123456",
               "display_name": "Business line", "key_version": 1,
               "retention_hours": 72, "created_at": "…" },
  "device_id": "…", "device_token": "…", "key_version": 1,
  "sealed_key": { "v": 1, "alg": "aes256_gcm", "key_version": 1, "nonce": "…", "ciphertext": "…" } }
```

`sealed_key` opens with `HKDF-SHA256(ikm = device token, salt = account id,
info = "unified-inbox/device-key-wrap/v1")` and associated data `device-key:<account>:<device>`.

## Pairing

Create (device token):

```http
POST /v1/accounts/<account>/pairing
{ "ttl_seconds": 300 }
```

```json
{ "pairing_id": "…", "pairing_secret": "…", "expires_at": "2026-12-23T13:05:00.000Z" }
```

The client builds the QR payload: `unified-inbox://pair?v=1&relay=<url>&account=<id>&pid=<pairing_id>&secret=<secret>`.

Claim (no token, the secret is the credential):

```http
POST /v1/pairing/claim
{ "pairing_id": "…", "pairing_secret": "…",
  "device": { "label": "Pixel 8", "platform": "android" } }
```

```json
{ "device_id": "…", "device_token": "…", "key_version": 1, "sealed_key": { … } }
```

`sealed_key` opens with `HKDF-SHA256(ikm = pairing secret, salt = pairing id,
info = "unified-inbox/pairing-wrap/v1")` and associated data `pairing:<pairing id>:<device label>`.

### Pairing an account that is stored sealed

For an account on `sealed-v1` the relay must not mint the pairing secret: a secret it knows would
let it wrap the account's key pair itself, and that pair is the only thing making a stored message
unreadable to it. The device that holds the pair draws the secret and sends only its hash, plus the
material the new device needs, already wrapped:

```http
POST /v1/accounts/<account>/pairing
{ "secret_hash": "<64 hex characters>",
  "key_blob": "<base64url, the wrapped key material, at most 4096 bytes>" }
```

```json
{ "pairing_id": "…", "client_minted": true, "expires_at": "…" }
```

`secret_hash` is `SHA-256("unified-inbox/secret-hash/v1" + secret)` in hex, which is the same hash
the relay computes for its own tickets, so the claim path is unchanged. `key_blob` is opaque to the
relay and is handed back byte for byte. A client-minted ticket carries no short code, because the
code path derives its secret from six characters the relay knows.

**A client-minted ticket lives at most ten minutes, and dies on its first successful claim.** The
ticket id is not a secret: it travels in the QR next to the secret, and the relay refuses a duplicate
id rather than treating it as anything private. The lifetime is a security parameter, not a comfort
setting, because the QR carries the account.

**The secret must be 32 random bytes drawn on the device.** The relay stores that blob, and anything
stored can be copied and attacked offline at leisure; the ticket's expiry does nothing about a copy
that is already out. So the wrapping key is derived from those 32 bytes and never from anything a
person types or reads out. A short or transcribable secret here would make the offline attack on a
copied blob the whole vulnerability.

**The blob dies with the ticket.** It is cleared when the ticket is claimed, deleted with the ticket
when it expires, and cleared when the account's seal format is reset. If a claim succeeds and the
response is lost, the new device has nothing and the pair has to start again: a re-pair, not a
retry. The device row created by that claim can be revoked from another device's device list.

Claiming returns `key_blob` instead of `sealed_key`; the new device opens it with the secret from the
QR. Requesting a relay-minted ticket for a sealed account answers `400 client_secret_required`.

## Sync

```http
GET /v1/accounts/<account>/messages?cursor=<opaque>&limit=100
```

```json
{ "messages": [ { "seq": 1, "received_at": "…", "key_version": 1, "envelope": { … } } ],
  "next_seq": 1, "has_more": false }
```

```http
POST /v1/accounts/<account>/cursor
{ "seq": 1, "key_version": 1 }
```

## Devices and keys

```http
GET /v1/accounts/<account>/devices
{ "devices": [ { "device_id": "…", "label": "Pixel 8", "platform": "android",
                 "last_seq": 3, "last_seen_at": "…", "revoked": false, "key_version": 1 } ] }

POST /v1/accounts/<account>/devices/<device>/revoke
{ "key_version": 2, "sealed_key": { … } }

GET /v1/accounts/<account>/keys
{ "key_version": 2, "sealed_key": { … } }
```

Both sealed keys open with `HKDF-SHA256(ikm = the caller's device token, salt = account id,
info = "unified-inbox/device-key-wrap/v1")`.

## The event JSON contract

The relay seals one of three shapes, exactly as `unified_core::channel::WebhookEvent` serializes:

```json
{ "kind": "message",  "event": { "id": "…", "provider_id": "…", "account": { "channel": "whatsapp",
  "account_id": "…", "external_id": "…" }, "conversation_id": "…", "peer_id": "…",
  "peer_name": null, "direction": "inbound", "kind": "text", "text": "hello",
  "attachments": [], "sent_at": "2026-12-23T10:00:00.000Z", "status": null, "raw": { } } }

{ "kind": "status",   "event": { "account": { … }, "provider_message_id": "…",
  "status": "delivered", "at": "…", "error": null } }

{ "kind": "reaction", "event": { "account": { … }, "conversation_id": "…",
  "provider_message_id": "…", "emoji": "👍", "removed": false, "at": "…" } }
```

Rules both sides follow:

- field names are the Rust names, `snake_case`;
- `Option` fields are present with `null`, never omitted;
- timestamps are RFC 3339;
- enums use the `snake_case` variant names (`inbound`, `text`, `delivered`, …);
- attachments always carry all six fields, with `null` where the provider had nothing.

The Worker test asserts this shape for a WhatsApp text message, and the Rust `Message` type derives
the same serde representation. Changing one without the other breaks devices, so both have a test.

## Interop status

The envelope byte layout is implemented twice: `crypto/src/envelope.rs` and `relay/src/envelope.ts`.
Both have tests for their own output, and the TypeScript side has a test that pins the header bytes
and the associated data. **A cross-language vector has not been produced yet**, because the Rust
crate could not be compiled in the environment where this milestone was written. The first task for
whoever builds it is to add one: seal a fixed payload with a fixed key and nonce in Rust, then open
the same bytes in TypeScript and the reverse. Until that passes, treat envelope interop as unproven.
