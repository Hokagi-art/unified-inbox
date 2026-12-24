# Key recovery

How a person gets their account back on a new phone without an email address, a
phone number, or a support desk. This is the design the owner approved; it is not
implemented yet. It lands after the first real channel works end to end and before
notifications.

## The flaw in the first design, and the fix

The first plan wrapped the *account* key with the recovery phrase. That breaks on
the first rotation: the phrase wraps version 1, a device revocation rotates to
version 2, and the blob still holds version 1. A later restore opens version 1 and
cannot read anything written since, which is exactly the situation recovery exists
for.

So the keys are split:

```
master key            never rotates; the recovery phrase wraps this and only this
message key vN        HKDF(master, "message-v" + N)
```

Rotation increments `N` and derives a new message key from the master. The
recovery blob stays valid for the life of the account, and a device that rotates
never needs the phrase. Everything else in this document sits on that split, so
the split is the first code change.

## The phrase

- BIP39, 12 words, English wordlist, with its checksum. Twelve words is 128 bits, which cannot
  be brute-forced, and every extra word doubles the chance of writing one down wrong. A single mistyped word
  fails the checksum instead of silently deriving a different key. NFKD
  normalization before hashing, so a composed and a decomposed form of the same
  word derive the same key.
- Shown once, at account creation and after every restore. Never stored on the
  device, never sent to the relay, never written to a log.
- The screen shows the 12 words left to right even inside an Arabic interface:
  a word list is data, not prose, and reversing it makes it unreadable.
- No copy button. Copying puts the phrase in the system clipboard, where any app
  can read it and where it can outlive the screen.
- `FLAG_SECURE` on the phrase screen, so it cannot be screenshotted or recorded.
- The words are zeroized in memory after display.
- An eight-character account fingerprint is shown beside the phrase, because the
  phrase alone does not say which account it belongs to. The fingerprint is
  derived from the master key, so it can be checked later without the phrase.

## From phrase to wrapping key

Fixed parameters, written down so an implementation cannot quietly weaken them:

| step | value |
| --- | --- |
| KDF | Argon2id |
| memory | 64 MiB |
| iterations | 3 |
| parallelism | 4 |
| salt | 16 random bytes, stored in the blob |
| context derivation | `wrap_key = HKDF(recovery_key, "recovery-wrap-v1:" + account_id)` |

The Argon2id parameters and the salt are stored *inside* the blob, so a future
change of parameters can still open blobs written today. The blob's AAD binds the
wrapped master key to the account id, so a relay cannot swap one account's blob
for another's and have it open.

## The blob

```
version        1
account_id     bound as AAD
argon2 params  m, t, p, salt
nonce          24 bytes, XChaCha20-Poly1305
ciphertext     master key, encrypted under wrap_key
fingerprint    the eight characters shown with the phrase
```

The blob is the only recovery material the relay holds. It is useless without the
phrase.

## Restore on a new device

1. The person types the 12 words.
2. The client fetches the blob for the account, derives `wrap_key`, and opens the
   master key. The checksum catches a typo before this step.
3. Proof of possession: the relay sends a single-use nonce; the client answers
   with `HMAC(master, nonce)`. The nonce expires and is rate limited, so knowing
   an account id is not enough to mint a device token.
4. A new device key is created. The message key version is incremented, so the new
   device derives a fresh message key from the master.
5. Every other device is revoked.
6. A new phrase is generated and shown once, and the client uploads the new blob.

### What revocation does and does not do

Revocation stops the old device from reading messages written *after* the
rotation. It does not erase what the old device already has: every message,
folder and contact already stored there stays readable on that device. Anyone who
has the old phone and its unlocked storage still has the old conversation
history. The restore screen says this in those words rather than promising a
remote wipe, and this document does too.

## The warning the app raises by itself

When the account is on a single device and no recovery phrase has been saved, the
app says so, and keeps saying so. That is the exact state in which losing the
phone loses everything, and it is the state a new install starts in. The warning
is raised by the app, not left to the person to remember.

## Backup file, a second and independent path

One file, encrypted with a password the person chooses, carrying the local
database and the account keys. It restores on a fresh database with the same
conversations and folders. There is no plaintext fallback and no "export anyway"
switch.

The two paths are independent on purpose:

| path | needs the relay | needs the phrase | needs a password |
| --- | --- | --- | --- |
| recovery phrase | yes | yes | no |
| backup file | no | no | yes |

## Test matrix

| # | test | expected |
| --- | --- | --- |
| 1 | phrase round trip, correct words | master key recovered, fingerprint matches |
| 2 | one word mistyped | checksum fails, no key derived, clear message |
| 3 | words in a different order | checksum fails |
| 4 | composed vs decomposed Arabic-adjacent input | same key (NFKD) |
| 5 | restore, then rotate, then restore again from the same blob | both restores open the same master |
| 6 | blob with a foreign account_id in the AAD | open fails |
| 7 | blob from another account swapped in | open fails |
| 8 | proof of possession with a wrong master | rejected |
| 9 | nonce reused | rejected |
| 10 | nonce expired | rejected |
| 11 | repeated proof attempts | rate limited |
| 12 | restore on a new device | old devices revoked, new phrase issued, new blob uploaded |
| 13 | message written before rotation, read after | readable on the rotating device |
| 14 | message written after rotation, read on a revoked device | not readable |
| 15 | export, then restore into an empty database | same conversations, same folders, same unread counts |
| 16 | export with a wrong password | fails, no partial import |
| 17 | single device, no saved phrase | warning shown, and shown again on next open |
| 18 | phrase screen | not screenshottable, words not in the clipboard, memory zeroized |

## Sequencing

1. master/message-key split (everything else sits on it)
2. phrase generation, display and the fingerprint
3. blob format, upload, fetch, restore
4. proof of possession on the relay
5. backup file and restore
6. the single-device warning

## Out of scope, on purpose

No email recovery. No phone-number recovery. No recovery through a support desk,
because that is a person who can be talked into resetting an account. The phrase
and the backup file are the only two ways back in.
