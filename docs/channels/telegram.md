# Telegram setup

Telegram is the one channel where multiple accounts are genuinely unlimited, because a user account
is a real Telegram session, not an app-review decision. There are two paths, and they are different
products.

## Path 1: a bot (Bot API)

Fast to set up, no native library, no risk to a personal account. A bot can only see messages people
send to it, and the Bot API does not echo the bot's own messages back, so bot threads are inbound
only in this build.

1. Talk to **@BotFather**, `/newbot`, pick a name and a username ending in `bot`.
2. BotFather gives you a token. Put it on the device, not the relay.
3. Generate a `secret_token` (`openssl rand -hex 32`) and register the webhook:

   ```sh
   curl -s "https://api.telegram.org/bot<TOKEN>/setWebhook" \
     -d "url=https://<relay>/v1/webhooks/telegram" \
     -d "secret_token=<SECRET>" \
     -d 'allowed_updates=["message","edited_message","callback_query"]'
   ```

   The same secret goes into the relay as `TELEGRAM_WEBHOOK_SECRET`. Telegram echoes it in
   `X-Telegram-Bot-Api-Secret-Token` on every delivery, and the relay refuses a delivery without it.
4. **Bootstrap** with `channel: "telegram"` and the bot's user id (the number before the colon in the
   token) as `external_id`.

The bot token is part of every request URL, which is how the Bot API works. That means it lands in
any log that records URLs. This project never logs a Telegram request URL, and the config type
redacts the token in `Debug`, but your proxy logs are your responsibility.

## Path 2: a real user account (TDLib)

This is the interesting path for the project's goal: several personal accounts in one inbox, each
with its own session.

1. Get an `api_id` and `api_hash` from <https://my.telegram.org> > API development tools. They belong
   to you; every account you add uses them.
2. Build TDLib with the JSON interface:

   ```sh
   git clone https://github.com/tdlib/td
   cd td && mkdir build && cd build
   cmake -DCMAKE_BUILD_TYPE=Release .. && cmake --build . --target tdjson
   ```

   For Android, build it with the NDK for each ABI and ship `libtdjson.so` in `jniLibs`.
3. Enable the crate feature: `cargo build -p unified-channel-telegram --features tdlib`. The bindings
   are `channels/telegram/src/tdlib.rs`; the adapter is `user.rs`.
4. **One TDLib client per account**, each with its own `database_directory`. Two clients sharing one
   directory corrupt it.
5. Authorization flow: `setTdlibParameters`, then wait for `updateAuthorizationState`:
   - `authorizationStateWaitPhoneNumber` → `submit_phone_number`
   - `authorizationStateWaitCode` → `submit_code`
   - `authorizationStateWaitPassword` → `submit_password`
   - `authorizationStateReady` → you are in
6. Updates arrive through `next_update`, not a webhook. `parse_update` turns `updateNewMessage` and
   `updateMessageSendSucceeded` into normalized events.

### Sending is asynchronous

`send_text` returns the `@extra` correlation id. The real message id arrives later in
`updateMessageSendSucceeded`. The `Channel` implementation returns that correlation id with status
`Queued` and does not pretend the send finished. The app should match the update and update the
message row.

### What TDLib costs

- It is a large native library (tens of MB per ABI) and it owns its own threads.
- Sessions are tied to a phone number and a login code; a revoked session needs a fresh login.
- Automating a personal account carries Telegram's terms of service risk. This project uses the
  official library and does not implement bulk messaging, but the account is yours and the risk is
  real. Do not use it for unsolicited outreach.

## Bot API limits

| Limit | Value |
| --- | --- |
| Text | 4096 characters |
| Overall rate | about 30 messages per second |
| Per chat | about 1 message per second |
| Per group | about 20 messages per minute |

These are in `channels/telegram/src/limits.rs`. The Bot API has no read receipts, so `mark_read`
returns `Unsupported` for bots.
