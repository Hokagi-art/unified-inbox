# Multi-device sync

The requirement is simple to state and easy to get wrong: every linked device must show every
message of the account, not only the messages that device happened to receive.

## The model

One account has one append-only stream. Each message that reaches the relay gets the next sequence
number for that account. Devices do not own a slice of the stream: each one keeps a cursor (the
highest sequence it has confirmed) and pulls everything after it.

```
account stream:   1    2    3    4    5    6
phone A cursor:            3
tablet cursor:        2
laptop cursor:                          6
```

On its next pull, A gets 4 to 6, the tablet gets 3 to 6, and the laptop gets nothing. Nothing is
routed per device, so a message that arrives while only one phone is online still reaches every
other device.

`core::sync` is the pure part of this: `fan_out` says what each active device is owed,
`devices_needing_key` says which devices are behind a rotation, and `authorize` refuses a revoked
device. The relay implements the same rules; the Rust tests and the Worker tests both cover the
"two devices, one message" case.

## Pairing a new device

1. A device that already has the account key calls `POST /v1/accounts/:id/pairing`.
2. The relay returns a pairing id, a single use secret, and an expiry, and stores only a hash of the
   secret.
3. The old device shows a QR code: `unified-inbox://pair?v=1&relay=...&account=...&pid=...&secret=...`
4. The new device claims it at `POST /v1/pairing/claim` with its label and platform.
5. The relay marks the ticket claimed (one UPDATE, so two devices cannot both win), creates the
   device row, and returns the account key sealed under a key derived from the pairing secret.
6. The new device starts with cursor 0 and pulls the whole retained history.

## Scanning the code instead of pasting the link

The joining device can scan the link the old device shows, or paste it. Both produce the same
string and both end in the same call, `relay::claim_pairing`: the scanner changes how the string is
obtained and nothing else.

- The app's activity is `dev.unifiedinbox.app.MainActivity`, which extends `NativeActivity` so a
  started-activity result has somewhere to arrive. It is the only Java in the app besides the
  Keystore bridge.
- Scanning uses `com.journeyapps:zxing-android-embedded`, which brings its own capture activity and
  asks for the camera permission at the moment of scanning, not at launch. A refusal returns a
  cancelled result, and the pasted-link field stays on screen: no screen requires the camera.
- The decoded string crosses into Rust in one place, `nativeScanResult`, and goes to the join path.
- The link is 188 characters, which is a version 10 QR code at error correction M. At the size the
  pairing screen draws it, a module is about 3.5dp, so it stays scannable. If scanning ever gets
  hard on a particular phone, shortening the payload is the lever, not drawing it larger.

The emulator has no camera, so the emulator proof passes a stubbed string through the activity's
Java method. That covers Java, the JNI bridge and the join path; it does not cover decoding a real
code, which only a phone can show.

The ticket lives five minutes by default and works once. The sealed key is bound to the pairing id
and the new device's label, so a relay that swaps one claim for another produces a ciphertext that
does not open.

## Key rotation on revocation

Revoking a device is not enough on its own: the revoked device already has the account key and the
messages it has read. What revocation can do is stop it from reading anything new.

1. The revoked device's row is marked revoked. Its bearer token stops working immediately, because
   every request hashes the token and checks the row.
2. The relay creates key version N+1 and makes it active. Old versions stay, because messages sealed
   with them are still in the stream and remaining devices may not have read them yet.
3. The relay returns the new key to the caller, sealed under the caller's own device token.
4. Other active devices learn about the new version on their next pull, when they meet a message
   with an unknown `key_version` and call `GET /v1/accounts/:id/keys`.
5. Old versions are retired once nothing is sealed under them and they are not active.

The honest limit: a revoked device keeps whatever it already downloaded. That is true of every
design where devices hold a local copy. The app should say so in the device list, and the relay's
UI copy should not promise otherwise.

## Cursors are opaque

The cursor is the Rust `SyncCursor`, base64url JSON: `{ version, account_id, seq, updated_at }`. The
relay only reads `seq`, so a future field does not need a relay deploy. A cursor that does not parse
falls back to the device's stored `last_seq` instead of failing the sync.

## Ordering

Sequence numbers are assigned inside the INSERT (`COALESCE(MAX(seq),0)+1` for that account), and D1
serializes writes per database, so two webhooks arriving together cannot take the same number.
Devices should still sort by `sent_at` for display: a provider can deliver an older message after a
newer one.
