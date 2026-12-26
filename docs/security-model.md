# Security model, in plain words

What this app protects, what it does not, and where the trust actually sits. This
describes the design as built today, including the parts that are weaker than
they will be later.

## Who can read your messages

It depends on where the account is in one cutover, and the cutover is in the code today.

**While an account is `symmetric-v1`**, the relay holds the message key, so it can open what it
stores. Every account starts here: a new account has no device that has published a public key yet,
and the relay cannot seal to a key nobody has given it.

**Once every active device has published a public key**, the account flips to `sealed-v1` and the
relay seals each message body to the account's public key before it stores it. The private half of
that pair is drawn on a device and never leaves it, so from the flip onwards the relay stores
ciphertext it cannot open. Someone who operates the relay, or who takes the database, gets
metadata and ciphertext for those messages.

The flip is one way in normal use and happens on the publish that leaves no active device without a
key (`relay/src/sealing.ts`). What is already stored from the symmetric period stays readable in the
relay until it expires, which is the 72 hour retention window.

What that means in practice:

- For a sealed account, message bodies are protected from the relay and from a stolen copy of its
database.
- For an account still in the symmetric format, they are not: the relay can read what it stores.
- The device that holds the account pair can read the sealed messages; a device without it cannot,
  and pairing is how a device gets it.
- The honest version of the promise is: protected in transit, protected at rest on the device, and
  protected from the service that moves them once the account is sealed. Metadata is not covered.

## What recovery does today, and what it will do

**Today, device loss is account loss.** The recovery phrase is designed and not
built: there is no phrase screen, no key derivation from a phrase, and no recovery
blob on the relay. `docs/key-recovery.md` holds the approved design and says the
same thing in its second paragraph. If the phone is lost before that work lands,
the conversations on it are gone, and the relay's 72 hour window means anything
older than that was only ever on the phone.

When it is built: a 12-word BIP39 phrase derives, through Argon2id, a key that
wraps the master key. The master never rotates and never leaves a device
unwrapped, and the wrapped copy lives on the relay as a recovery blob bound to the
account id. With the phrase you can open the account on a new phone without an
email address or a phone number. What comes back is what the relay still holds
inside the retention window, not an archive: anything older lived only on the lost
device. The phrase is shown once and stored nowhere, and the app says so at the
moment it shows it.

Revoking a lost device stops it reading messages written after the revocation. It
does not erase what that device already holds. If the phone was unlocked and
someone has it, they have the conversations that were already on it.

## What the relay can and cannot do

- It can read message bodies of an account that is still in the symmetric format.
- It cannot read message bodies of a sealed account: those are sealed to a public key whose private
  half it never sees.
- It cannot mint a pairing ticket for a sealed account at all. The device that holds the account pair
  draws the pairing secret, wraps the pair into a blob, and the relay stores and hands on that blob
  without being able to open it (`relay/src/routes/pairing.ts`).
- It refuses a ticket made before the account was sealed. That ticket carries no account key, so a
  device claiming it would draw a key of its own and end up unable to read what the account stores.
  The pairing screen says the account is sealed to a key this device does not have and asks for a new
  QR made on a device that holds the account key.
- It refuses a key that would move a sealed account off the device that holds it. If a device without
  the account key publishes a different one while another active device still holds the current key,
  the relay rejects it and the account stays where it is. The app logs that this device does not hold
  the account key and has to pair again from a device that does.
- It cannot read your recovery phrase: it never sees it, only a blob that is
  useless without it.
- It cannot swap one account's recovery blob for another's: the blob is bound to
  the account id.

## What is not protected yet

- Message bodies are not end-to-end encrypted between people: the sender is the provider, and the
  relay seals what the provider hands it. Sealing protects stored messages from the relay; it is not
  a conversation between two people's devices. That is the next big piece of work.
- An account is only sealed once every active device has published a key, so an account with a
  device that never publishes stays readable to the relay.
- One pair per account, shared by every device: a device that loses it (a reinstall before the
  phrase work lands) cannot open what was sealed to it, and nothing recovers it today. Reinstalling a
  phone means pairing it again from a device that still holds the account key; if it was the only
  device, the messages stored sealed to that pair are unreadable from then on.
- The local database is protected by the device's own storage encryption, not by
  an app-level passphrase.
- Metadata (who talks to whom, when, and how often) is visible to the relay.

## The rule this document follows

If a claim here stops being true, this file changes in the same commit as the
code. A security model that describes a system nobody runs is worse than no
document at all.
