# Security model

This document states what the design protects, from whom, and what it does not protect. Read the
first section before quoting any other part of it.

## It is not end to end encrypted

A unified inbox that talks to Meta and TikTok cannot be end to end encrypted. Those platforms read
message content in order to deliver it. Three separate parties can read your messages:

1. **The provider.** WhatsApp, Messenger, Instagram and TikTok see the plaintext before the relay
   ever does. Nothing this project does changes that. Telegram user accounts over TDLib are the
   exception: TDLib talks to Telegram from the device, so the relay is not involved.
2. **The relay.** The Worker decrypts nothing it stores, but it holds the account key while it seals
   an inbound event, and it holds the master key that wraps every account key. Whoever operates the
   relay can read every message that passes through it, and could modify the code to keep a copy.
3. **The device.** Local storage is only as private as the phone. SQLCipher plus the Android keystore
   is the protection there.

If you need conversations that no server can read, use Signal. This project is about one inbox for
accounts that are already server-readable.

## What the crypto does buy you

Given the above, the encrypted store is still worth having:

- A stolen D1 export, a database backup, or a log of queries returns ciphertext. Without the master
  key, nothing in `messages` is readable.
- A stolen device without the keystore key cannot open the SQLCipher file, and even with it, message
  bodies are sealed a second time with the account key when a body cipher is configured.
- A leaked device token lets an attacker pull ciphertext for that account, but the key is sealed
  under the device token, so the same leak does hand over the key. That is the trade: the token is
  the credential, so treat it like one.
- Revocation rotates the account key, so a revoked device cannot read messages stored after it was
  cut off. It keeps what it already had.

## Key hierarchy

```
MASTER_KEY (Worker secret, 32 bytes)
  |
  +-- wraps each account key: HKDF-SHA256(master, salt = account id, info = master wrap)
        |
        +-- account key (32 bytes, one per account, versioned)
              |
              +-- HKDF(account key, no salt, "relay-message-v1")   -> seals stored events
              +-- HKDF(account key, salt = account id, "device-key-wrap") -> sealed for a device
              +-- HKDF(account key, salt = pairing id, "pairing-wrap")    -> sealed for a new device
              +-- HKDF(account key, no salt, "device-message-v1")  -> seals local message bodies
```

Each account key version is stored wrapped under the master key in `account_keys`. Old versions stay
until nothing is sealed under them.

## Envelope format

One format everywhere, JSON on the wire:

```json
{ "v": 1, "alg": "aes256_gcm", "key_version": 1, "nonce": "<b64url>", "ciphertext": "<b64url>" }
```

- subkey = `HKDF-SHA256(ikm = account key, salt = empty, info = context)`
- header = `[v, alg_id, key_version as 4 byte big endian]`, `alg_id` 1 = XChaCha20-Poly1305, 2 = AES-256-GCM
- associated data = `utf8(context) || 0x00 || header`
- nonce = 12 random bytes for AES-GCM, 24 for XChaCha20-Poly1305

Devices use XChaCha20-Poly1305 (24 byte nonce, safe with random nonces). The Worker uses AES-256-GCM
because Workers WebCrypto has no XChaCha20. A device opens either, because the envelope names its
algorithm, and the algorithm is covered by the associated data, so it cannot be swapped.

## What the relay can do that you might not expect

- It can read plaintext while handling a webhook. It does not write plaintext anywhere, but the
  process has it.
- It can drop messages. There is no signed stream and no client-visible Merkle log, so a malicious
  relay could withhold an event and no device would notice.
- It can inject messages. It holds the account key, so it can seal a forged event.
- It learns metadata: which accounts exist, which devices are linked, when each device last synced,
  and the size and timing of every message.

Closing those gaps needs a design where devices sign the stream and verify each other, which is a
milestone 3+ discussion, not something to claim now.

## Device storage

Two independent layers, neither on by default:

| Layer | What it hides | Cost |
| --- | --- | --- |
| SQLCipher (`--features sqlcipher`) | the whole file, including indexes and free pages | needs a C toolchain and a keystore-held key |
| Body cipher (`--features crypto`) | `messages.payload` and `outbox.payload` | the key must be available to the app while running |

With the body cipher on and SQLCipher off, metadata stays readable: peer ids, timestamps, direction,
message kind, thread ids. That is by design, because those columns are what the queries use.

## Secrets handling

- Provider tokens live on the device, not on the relay.
- Device tokens are stored on the relay as SHA-256 hashes only. The relay sees the token on each
  request because it needs it to derive the device key wrap, but it never stores the token.
- Pairing secrets are stored as hashes and expire in five minutes.
- No secret is ever written to a log line. `Debug` implementations on every config type redact
  tokens and secrets, and there is a test for each one.

## Reporting

If you find a problem with this model, open an issue that describes the attack, not the payload.
Do not include real tokens, phone numbers, or message contents.
