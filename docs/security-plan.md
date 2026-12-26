# Security plan

The plan this repository is being built against. The hosted version, which is the same text with
the same order and the same limits, is at
https://files.instinct.com/z8wzng6k27ud-what-changes-when-the-relay-cannot and the PDF is
delivered to the owner. Checked against the code on 26 December 2026. Part of it is built and part
of it is not: the sealing cutover in section 1 exists in the relay, the recovery phrase does not, and
device loss is still account loss.

## Where it stands today

| | |
| --- | --- |
| Who can read messages | The relay, until the account is sealed. An account still in the symmetric format is readable to the relay; once every active device has published a public key it flips to the sealed format and the relay stores ciphertext it cannot open. Rows stored during the symmetric period stay readable until they expire. |
| On the phone | The database is plaintext, protected only by the device storage encryption. |
| How long the relay keeps a message | 72 hours. |
| What the provider sees | Everything. Meta hands us the plaintext of every message. |
| If the phone is lost | The conversations are lost with it. The recovery phrase is designed and not built. |

## 1. The relay stores what it cannot read

Each account gets a key pair. The private half never leaves a device; the public half goes to the
relay with the account. The relay seals an inbound message to that public key before it stores it,
and it cannot open what it sealed. The envelope keeps the account, the key version and the message
id outside the ciphertext, so the relay can still route and de-duplicate without opening anything.

**What the relay still sees.** It receives plaintext from the provider's webhook and holds it while
it processes the request. It seals before it stores. The gain is at rest: a database dump, a
backup, an operator reading the store, a subpoena for the store. It is not a gain at delivery time.

What it can still do, and you should assume it does:

- Receive plaintext from the provider and process it during the request.
- See who talks to whom, when, and how often. Metadata stays visible.
- See message sizes and account and device identifiers.
- Drop, delay or reorder a message. It routes them; it can lose them.
- Serve a device a stale public key. The device pins the key it learned at pairing, so a changed key is not silent: the app warns the person and refuses to sync until they confirm the change or remove the account.

**Pairing changes shape.** The new device makes its own key pair and publishes the public half under
a single-use pairing ticket. The old device seals the account key to it, and the relay passes the
sealed blob along. The pairing secret proves the ticket was meant for that device. A revoked device
cannot re-pair itself: a pairing is approved by an active device. A device pins the public key it
learned at pairing and accepts a changed one only with a rotation event signed by the current
master; anything else stops the sync, warns the person, and waits for them to confirm the new key
or remove the account.

**Revoking is not replacing.** Message keys are derived from the master, so a device that holds the
master can derive every later version. Incrementing a version cuts nobody off.

| | Revoke a device | Replace the master key |
| --- | --- | --- |
| Stops delivery to that device | Immediately | Immediately |
| Stops it reading new messages | No: it can derive every later version from the master it holds | Yes, it only has the old master |
| Un-reads what it already has | No | No |
| Who can start it | Any signed-in device | Any device holding the master; it takes effect after a cooling period |
| What the screen warns | "This phone stops receiving. What is already on it stays on it." | "Every device has 24 hours to cancel this. What is already on a lost phone stays on it." |

Revoke is instant because instant delivery-stop is the point when a phone is stolen. Replace is the
operation an attacker wants, because whoever replaces the master owns the account, so it goes
pending for 24 hours and any device that was active in that window can cancel it, including one
that was just revoked. The cost: a genuine emergency leaves the old device able to read new
messages for up to a day. The delay is what stops a thief becoming the owner.

**What a revoked device can still do.** Revocation stops delivery. It does not remove every
ability, because one is needed to undo a mistake. The relay checks the operation type before it
applies the revocation and lets a revoked device call exactly two things: cancel a pending master
replacement, and read the audit log. Everything else is refused. The list is named, not a category:
a category would absorb whatever endpoint is added next.

**The objection.** A thief holding a stolen device can object to every replacement forever, because
the device still holds the master. The relay records the objection and shows it on the other devices
as "a device you revoked blocked this change".

**The objection limit is a ratio, not a number.** The relay accepts at most one objection per account
for each half of the cooling period, so the limit is always at least twice the cooling period. The
ratio exists because of a race: with the limit equal to the cooling period, a thief who objects as a
replacement starts can object again at the moment the retry commits, the two land in the same second,
and the faster one wins. Writing it as a ratio is what stops that race coming back if the cooling
period is ever changed. It counts per account, not per device: a thief with two devices does not get
two objections.

The fight is visible, but the rate limit is a mitigation, not a bound: a device that keeps objecting
holds the master in place, and the way out is getting the device back or starting over.

**The person hears about it on the second objection, not the third.** The first is the per-device
notice that already exists; the second raises a banner saying the account may be compromised and
naming the two options. With the limit at twice the cooling period, waiting for a third would be days
of silence.

**Atomicity.** Preparing and wrapping the new master to each device are idempotent and retryable.
One commit point updates the account's master version and public key together. Notification happens
after the commit and retries on the next sync. A failure before the commit point leaves the
previous state.

**"Active in that window"** means the device opened the app or completed a sync during the cooling
period.

**Force-replace with the recovery phrase: starts only after the phrase exists.** The phrase does a
second job, and it is the only way out of an objection fight that no device can block. The same 128
bits derive two different keys under two different derivations: one unwraps the recovery blob, the
other signs a master replacement. They are domain-separated, so a key derived for one job cannot be
used for the other. A replacement signed with that key cannot be cancelled by any device, including a
revoked one; it takes effect immediately or after a very short cooling period, and it invalidates any
pending replacement. It works because of the only asymmetry in the design: the thief holds the
master, and the owner holds the master and the phrase.

The cost sits in the same section, because it is part of the same decision. The phrase becomes total
authority: whoever reads it takes the account, no device can object, and it cannot be undone from a
device. Recovery material becomes ownership, and the phrase warning has to say that in the words
people actually use.

**The reset: the only escape that exists today.** Because the phrase does not exist yet, the reset is
the one real escape. It keeps the account id and abandons the server-side state: a new master is
created, the remaining devices re-pair, and the old master opens nothing afterwards. The cost is
plain: server-side history goes, and what is already on the remaining devices stays. A person who
resets gets their account back, not their messages.

**The recovery phrase: design only, not built.** Today, device loss is account loss. The approved
design is a 12-word BIP39 phrase, which through Argon2id derives a key that wraps the master key.
The blob on the relay carries a version, the Argon2id parameters and a random salt, a nonce, and the
ciphertext of the master key; the account id is associated data, not a field inside the ciphertext,
so a blob cannot be swapped between accounts and still open. The fingerprint rides alongside. A
restore brings back only what the relay still holds inside the retention window. Replacing the
master does not help if the phrase itself leaked, because the new blob is wrapped by the same
phrase: changing the phrase is a separate operation.

**Cutover.**

1. The relay accepts both envelope formats and records which one each account uses.
2. Devices update in waves; each publishes a public key on update.
3. An account flips only when every active device has published one.
4. A deadline forces the flip. After it, an un-updated device fails its sync with an explicit
   "update required" rather than quietly returning nothing.
5. Old rows expire on the retention window. Where a device still holds plaintext it can re-seal
   them, and during the cutover the relay can too, because that is the last moment it can read them.

**The audit log.** Nothing records a pairing, a revocation or a master replacement today, and
nobody is told when one happens. It is its own item: a local log sealed with the account key so the
relay can neither read nor forge it, entries travelling between devices the way drafts do, and a
notification when another device pairs, is revoked, or replaces the master.

## 2. The phone's database, and the app lock

The database is opened plaintext today. SQLCipher is built into the storage crate behind a feature
and is not switched on. The plan: generate a 32 byte database key on first run, seal it under the
vault key, open with the encrypted path, migrate an existing database once, then delete the
plaintext file and its write-ahead log. The migration gets a test that fails loudly rather than
leaving half a database behind.

The recovery phrase is never stored on the phone. What sits there is a non-exportable keystore key
that wraps the master key, and using it requires the device credential, a fingerprint or a passkey.

| | |
| --- | --- |
| StrongBox present | The wrapping key lives in StrongBox. The screen says so. |
| TEE only | Hardware-backed but not isolated. The screen says which one you got. |
| No usable keystore | A software key in the vault behind a PIN, with a visible warning naming the fallback. |
| What authentication gates | Unwrapping the master key when the app starts, not each message. |
| In memory | For the life of the process. Background work uses it; notifications carry ids, never plaintext. |
| Scope | One master per installation. Each channel account has its own key pair wrapped by it; replacing the master re-wraps all of them. |
| Wrong biometric or PIN | Biometrics fall back to the PIN. Five wrong PINs lock the app for a minute, five more for five minutes, and the count resets on a successful unlock. |

**What the person must be told.** Until the phrase is built, the accounts screen says it in four
words: "No recovery set. Lost device means lost account." Once the phrase exists, that line is
replaced by the phrase warning, on the screen where the phrase is first shown and once more in
settings.

**What the biometric gate costs.** The master lives only for the life of the process. Android kills
background processes, and once it does the master is gone, so no background sync and no
notification can run until the person opens the app again: there is no way to hold that key without
their presence. In practice notifications work while the app is open or recently used. A unified
inbox that needs them around the clock needs a separate decision, not a workaround.

## 3. The model is a swappable engine, the knowledge is not

Conversations, notes, corrections and the knowledge rows live in the local store, sealed by the
account key. The model reads from it and writes drafts into it; it owns none of it. An adapter needs
three things: generate a draft from context, describe itself (name, provider, where it runs, who
sees the plaintext), and say whether it can run offline. A hosted model needs an explicit consent
step, because the server-blind rule means a hosted model sees plaintext.

We do not train or fine-tune anyone's model. The store is retrieved the way it already is, through
kb_retrieve, and the outgoing model's outputs, corrections and notes are kept with their provenance
as examples the incoming model is given. Two models answering the same question differently must not
fill the store with contradictions: every row carries its source and model, and a newer answer
replaces an older one only with an explicit correction marker the screen shows.

Choosing a provider honestly:

- Meta as the agent for WhatsApp traffic adds no new reader: Meta already delivers and sees it.
- A third-party hosted model does add a reader: that provider did not previously see these messages.
- The settings list carries that line per entry.
- Meta Business Agent: pending verification. Whether it is a model API we can call or a business
  messaging product is not established, and it is not listed as available until it is.

## Limits: what none of this fixes

The providers hand us plaintext. Meta sees a message before we do, and the relay holds it while it
processes the request; no amount of sealing changes either. This protects the archive, not the path.
Metadata stays visible to the relay: who talks to whom, when, how often, and how large the messages
are. A revoked device keeps what it already received. And a hosted model, once chosen, reads
plaintext by definition.

## Scope: what the first commit changes, and what it does not

The first piece of work is sealing at ingest: the account key pair, the relay sealing to the public
half, and the envelope format that carries it. It does not replace the master, does not add a
recovery phrase, and does not encrypt the local database.

Its tests, corrected to what this repository can run today: a payload sealed to the public key opens
with the private key and not without it; a device without the private key cannot read a message
written after it was revoked; the envelope keeps its account, key version and message id outside the
ciphertext so routing still works; and `the_relay_can_open_what_it_seals_today`, added on 25
December, must stop compiling.

## Order

Two things are already in flight and are not part of this order: reaction sending, and the
emulator test pipeline.

1. Seal messages where they are written. Everything else depends on this key hierarchy.
2. Encrypt the local database, with a migration test that fails loudly rather than half-writing a
   file.
3. Build the recovery phrase, because until it exists device loss is account loss.
4. Put the master key behind a hardware keystore key that needs the device credential, fingerprint
   or a passkey.
5. Then the model selection work, because sealing decides what a hosted model could even be given.
