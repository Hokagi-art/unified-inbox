# TikTok Business Messaging setup

**Read this whole page before writing code against this adapter.** TikTok's Business Messaging API
is request-only and less documented than Meta's. Two things in this build are deliberately not
hardcoded because they could not be verified while it was written:

1. **The send endpoint.** `TikTokConfig::send_message_url` is required configuration. Copy the URL
   from your app's documentation page. A wrong constant that looks authoritative is worse than an
   explicit setting.
2. **The signature scheme.** The relay verifies `TikTok-Signature: t=<unix>,s=<base64 hmac of
   "<t>.<body>">` and rejects anything older than five minutes. If your app's documentation says
   something else, change `verifyTikTokSignature` in `relay/src/signature.ts` and
   `verify_tiktok_signature` in `core/src/webhook.rs` together, and update this page.

The webhook envelope *is* modelled: `client_key`, `event`, `create_time`, `user_openid`, and
`content`, which TikTok sends as a **JSON string** that has to be parsed a second time. Field names
inside `content` have varied (`message_id`/`msg_id`, `from`/`from_user_id`/`sender_id`), so the
parsers accept the known spellings.

## Getting access

1. Create a TikTok developer app at <https://developers.tiktok.com>.
2. Apply for Business Messaging API access. This is a request, not a toggle: you need a business
   account and a stated use case, and approval is not automatic.
3. Once approved, you get an app id (`client_key`), a secret, and an access token for the business
   account.
4. **Webhook**: point it at `https://<relay>/v1/webhooks/tiktok`. Put the app secret in
   `TIKTOK_APP_SECRET`.
5. **Bootstrap** with `channel: "tiktok"` and the business account id as `external_id`.

## The outbound cap

TikTok allows **10 messages per conversation per 48 hours**. The adapter encodes that in
`channels/tiktok/src/limits.rs`, and `ChannelCapabilities.outbound_window` carries it to the UI so
the composer can refuse locally. `core::quota::OutboundQuota` is the rolling window counter.

This is the tightest limit in the project and it changes how a conversation feels. Do not build a
UI that hides it.

## What to verify before shipping

- [ ] the send endpoint URL and its request body shape (`api::text_payload`)
- [ ] the signature header name and the signed string
- [ ] the text length limit (this build assumes 1000 characters)
- [ ] the webhook envelope field names for your app version
- [ ] whether the outbound cap is still 10 per 48 hours
