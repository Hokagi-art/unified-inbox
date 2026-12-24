# Security model, in plain words

What this app protects, what it does not, and where the trust actually sits. This
describes the design as built today, including the parts that are weaker than
they will be later.

## Who can read your messages

Today the relay holds the master key, so the relay can read your messages. That is
a deliberate stage of the build, not an oversight: the relay is where a new
device proves it should receive the key, and it cannot do that job while knowing
nothing.

What that means in practice:

- Someone who operates the relay, or who breaks into it and takes the database,
  can read message contents.
- Recovery protects you against losing your phone, and against a stolen copy of
  the relay database. It does not protect you against a relay operator who decides
  to read your mail.
- The honest version of the promise is: your messages are protected in transit,
  protected at rest on the device, and not yet protected from the service that
  moves them.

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

- It can read message contents today.
- It cannot read your recovery phrase: it never sees it, only a blob that is
  useless without it.
- It cannot swap one account's recovery blob for another's: the blob is bound to
  the account id.
- It cannot mint a device token for your account from an account id alone: a new
  device has to prove it holds the master key.

## What is not protected yet

- Message bodies are not end-to-end encrypted between people. That is the next
  big piece of work, and it changes the answer to the first section above.
- The local database is protected by the device's own storage encryption, not by
  an app-level passphrase.
- Metadata (who talks to whom, when, and how often) is visible to the relay.

## The rule this document follows

If a claim here stops being true, this file changes in the same commit as the
code. A security model that describes a system nobody runs is worse than no
document at all.
