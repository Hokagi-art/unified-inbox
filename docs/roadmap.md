# Roadmap

## Milestone 1: repository, core, relay, docs (done)

Done in this milestone:

- Cargo workspace with `core`, `crypto`, `storage`, `relay-client` and five channel crates.
- Domain model, `Channel` trait, inbox thread model, sync cursor, outbound quota, theme selection.
- XChaCha20-Poly1305 and AES-256-GCM envelopes, HKDF subkeys, versioned device key ring, pairing wrap.
- SQLite schema with forward migrations, repositories, at-rest plan.
- Cloudflare Worker: five webhook routes, pairing, encrypted store with TTL, per-account key envelopes,
  device list, revocation with key rotation, cursor sync. Typechecked and unit tested against SQLite.
- Design token layer with five themes, validated for WCAG contrast.
- Docs: architecture, security model, multi-device sync, relay API, five channel runbooks.

Not done, and deliberately not claimed:

- The Rust workspace has not been compiled. Expect small compile errors on the first `cargo check`.
- No cross-language envelope vector yet, so Rust and TypeScript interop is unproven.
- No Android app.

## Milestone 2: the Android app (this one)

Written, not built: there is no Android SDK, NDK or Gradle in the environment this was written in,
so no APK exists yet. See `android/README.md` and `docs/verification.md`.

- Rust UI with Slint, not Kotlin with Compose. The app is a thin shell over the same crates the
  relay and the tests use, so there is no FFI bridge to maintain.
- Six screens: unified inbox, thread with send, accounts with per-channel add flows, pairing
  (show and join), settings with a theme picker, device list with revoke.
- Theming is a first-class layer: `design/tokens.json` plus five presets in `design/themes/`, all
  applied through one Slint global. No colour is hard-coded in a screen.
- Multi-device fan-out end to end: one account key, N devices, per-device key wrap, key rotation on
  revoke, and a per-device sync cursor so a device that was offline catches up.
- Send from the device through the channel adapters, with the outbox written before the network
  call so a dead process does not lose the message.

Still open in this milestone:

- Keystore wrapping for the vault key (needs a JNI call or a small Kotlin shim).
- Media: the adapters parse attachments, the UI shows text only.
- A first real build: `cargo ndk` + Gradle, then an emulator run.

## Decisions that shape later milestones

- **Interface language.** Modern Standard Arabic is the default. Egyptian Arabic is a selectable
  option, and English is there for the interface strings too. It is a language choice in the same
  settings group as the theme, not a text-size or style option. The interface is not Arabic yet, so
  nothing is translated; the setting and the default are recorded so the strings are written once,
  against MSA, when the translation starts. Egyptian is never the default.
- **Contact merging is out.** No contacts or contact_identities tables, no merged-thread model, and
  no suggestion that two conversations from different networks are the same person. One account and
  one conversation per thread, always. This is a decision, not a deferral: it does not come back.
- **Settings groups.** Five, not six: "Appearance and language" (theme, accent, density, font, font
  scale, platform badge, language, time format, calendar), "Folders and list", "Accounts", "Privacy
  and data", "About". Language and format sit near the top of the appearance group rather than in a
  screen of their own, because they are the first thing a non-English reader looks for.
- **Read receipts, per conversation.** The user wants to read without the other side seeing a read
  marker. This is possible on all five networks, because on every one of them the read marker is an
  explicit API call rather than something the platform infers from fetching:
  - WhatsApp Cloud API: `POST /{phone-number-id}/messages` with `status: "read"` and a `message_id`.
    Never calling it leaves the sender on delivered. Confirmed in Meta's "Mark messages as read" doc.
  - Messenger: `sender_action: "mark_seen"` on `POST /{page-id}/messages`. Meta documents it as
    optional, a best practice for bots so a person does not feel ignored; the 24-hour window opens on
    the person's message, not on `mark_seen`.
  - Instagram: the same `sender_action: "mark_seen"` on `POST /me/messages`, also optional.
  - TikTok: `message_type: "SENDER_ACTION"` with `sender_action: "MARK_READ"`, which is what displays
    the "Seen" icon. Not sending it leaves the message unmarked.
  - Telegram: the Bot API exposes no read receipts at all, so a bot chat never shows "read" because
    of us. Telegram Business connections are the exception, and there marking read is an explicit
    `readBusinessMessage` call gated on the `can_read_messages` right, so not calling it is the
    default.
  Shape: three levels, and the most specific one wins. Global `ui.read_receipts` is the default and is
  on; a per-platform rule overrides it for that network (suppress WhatsApp alone, for example); a
  per-conversation rule overrides both, in either direction, so "off globally, on for this one
  conversation" sends the receipt for that conversation only. Precedence is resolved in one place,
  `Store::read_receipts_for_thread`, so the send path asks a single question and cannot get the order
  wrong.
  Storage: the global value in the settings table; the per-platform choice in
  `platform_read_receipts (channel, read_receipts)`, where a row exists only when he chose, so absence
  means inherit and there is no NULL to misread as off; and the per-conversation choice in a nullable
  `threads.read_receipts`, where NULL means inherit and 0 or 1 is his decision. Nullability there is
  the point: a stored 0 must not be read as "he has not chosen", or a conversation he exempted would
  silently go back to sending receipts when the global default changed. Migrations 0003 (thread
  column) and 0004 (platform table) are written and tested; the folders tables become 0005.
  Suppressing changes one API call and nothing else. Our own read state is local and independent:
  opening a conversation marks it read in this app whatever the flags say, and that must keep working
  when the receipt is suppressed.
- **Time and calendar.** Two settings in the same group as the rest. `ui.time_format`
  is 24 or 12 and applies to the row time, every conversation timestamp and any date separator; the
  default is 24 because that is what the rows he has been shown use, and 12 is one tap away.
  `ui.calendar` is Gregorian, Hijri, or both, with Gregorian as the default.
  Hijri conversion is not in the current stack: chrono has no non-Gregorian calendars. The plan is
  ICU4X's `icu_calendar`, which carries the Islamic calendars with Umm al-Qura data, works on every
  target including the desktop render, and is testable against published dates; the first step is to
  confirm the exact variant and pin the version, and the fallback is a local Umm al-Qura month-length
  table, which is a few hundred lines and no dependency but is our code to keep right. Whichever is
  used, dates are converted in Rust and printed as text, so the row gains no layout cost; "both" puts
  the Hijri date under the Gregorian one, which is the one place it needs a second line, and the row
  height is the only thing it touches.
- **Platform badge.** A small badge on the avatar's corner shows which network a conversation came
  from, with the avatar letter kept. It is an appearance setting, `ui.platform_badge`, and it is on by
  default: this app aggregates several networks, so the origin is the first thing a row should say,
  and the badge costs 16 to 18 points on the avatar without taking width from the row. The marks are
  drawn for this app rather than taken from the platforms' logo files, so nothing here is a copied
  trademark and the app can be published without going back over every asset. The badge and the
  two-letter platform code are mutually exclusive: the badge is the identity when the setting is on,
  and the code is the fallback when it is off, so a row never names the network twice. The thin
  platform rail at the row's leading edge stays in both cases, as a colour cue rather than a label.
- **Folders.** Two fixed views that cannot be edited or deleted, All and Unread, then the user's own
  folders with no cap. A conversation can sit in more than one folder, so the strip filters the list
  rather than partitioning it. The strip scrolls horizontally, so no number of folders is a wall.
  Filtering by account is separate and always available, for a person running more than one account
  on the same platform. Storage: `threads.unread` already answers the Unread view and
  `threads.account_id` (indexed) answers the account filter; folders need one new migration with a
  `folders` table and a `thread_folders` join table keyed on `(folder_id, thread_id)`, both cascading
  on delete. No cap in the data model, and none is wanted in the interface.
  The pill counts are conversation counts, not unread counts, and stay that way.
  That migration is **not written yet**: whether folders are local to a device or synced through the
  encrypted relay payload is still an open question for the user, and the answer decides the schema
  and the payload, so nothing is built until it is answered.
- **Media stays on the devices.** Attachment bytes are never uploaded to the relay. The consequence
  is shown in the interface rather than hidden: a newly paired device does not have older media, and
  the bubble says so instead of appearing empty.

## Milestone 3: notifications and reach

- Push: Web Push from the Worker, or FCM through a thin endpoint. A push carries only an account id and
  a sequence, never content.
- Background sync on Android with WorkManager, respecting Doze.
- Search: local FTS over the decrypted database, since the relay has no plaintext index.
- Per-app provider secrets: today one `META_APP_SECRET` and one `TELEGRAM_WEBHOOK_SECRET` cover the
  deployment. Multi-tenant needs secrets per account, stored encrypted.

## Milestone 4: trust and polish

- Stream integrity: devices sign the events they publish and verify each other's, so a malicious relay
  cannot silently drop or inject. This is the real fix for the relay's trust position.
- Master key rotation: re-wrap every account key without downtime.
- TDLib polish: media, groups, edit and delete updates, session management in the UI.
- Accessibility pass over the token layer: dynamic type, reduced motion, screen reader labels.
- iOS: the core is portable; the relay and the crypto do not care about the client.

## Planned later, not in v1: the in-app agent

An agent that answers messages for you is a real feature people ask for, and it is deliberately **out
of scope for v1**. It is recorded here so the requirements are written down before anyone builds it:

- **A model provider key.** The user brings their own key for a provider of their choice; the key is
  sealed on the device like every other credential and never committed or shipped in the APK.
- **A per-reply cost.** Every automatic reply spends the user's money at the provider. The app has to
  show what a reply costs and let the user cap it per day and per account before it sends anything.
- **Review mode first.** The default is that the agent drafts and a human approves; sending without
  review is a setting the user turns on deliberately, per account.
- **Rules per account and per conversation.** Which conversations the agent may answer, which it must
  leave alone, and what tone or facts it may use. This builds on the per-account rules that ship in
  v1 (who answers, notifications on or off, muted conversations).
- **Honesty in the message.** Anything sent by the agent is marked as such in the app, and the user
  can always see which messages were written by it.

Until those exist, v1 has no auto-replies at all: the app shows the inbox and sends what the user
writes.

### A tool surface, not only automatic replies

What the user asked for is a capable assistant inside the app, in the spirit of what connectchats
exposes: not only "answer this message" but reading, searching, summarizing and drafting over his own
data, on the device, while he is looking at it.

The shape is a small set of operations over the local store, and nothing more than that:

- `list_threads` with the same filters the inbox uses, including folders and unread.
- `read_thread` for one conversation, with a bounded number of messages.
- `search` over the decrypted local index, never a network service.
- `summarize` a conversation or a date range, producing text, not an action.
- `draft` a reply into the composer for the user to edit or send.

Everything that changes the world goes through the existing send path with the existing permissions;
the tools themselves only read and propose. Writing the surface this way means the same operations
serve an assistant inside the app and, if he ever wants one, an external client, without a second
implementation.

Two constraints that are not negotiable, because they are the reason the app exists:

- **No third party holds his message content.** The tools run against the local decrypted store. A
  model call is either local, or to a provider on his own key, and only after an explicit permission
  for that conversation. Nothing is uploaded to a server of ours; the relay never sees plaintext.
- **Every action that leaves the device is his decision.** Not a default, not a setting buried in a
  menu, and not inferred from a previous approval: each one is a choice he makes at the time.

None of this is built yet, and it does not start until the interface work is approved and the
auto-reply requirements above have a shape he has agreed to.

## Non-goals

- End to end encryption for Meta and TikTok channels. It is not possible while those platforms read
  the messages.
- Unofficial WhatsApp or Instagram libraries. The account ban risk is not worth it.
- A hosted service. This is a repo a person runs for their own accounts.
