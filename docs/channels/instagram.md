# Instagram setup

## What you need

- An Instagram **professional** account (business or creator).
- That account linked to a Facebook Page.
- The same Meta app, with Instagram messaging permissions, and app review before messaging people
  outside your testers.

## Steps

1. Convert the Instagram account to professional and link the Page in the Instagram app.
2. In the Meta app, add the Instagram product and connect the account.
3. Request the messaging permission. The permission name has changed over time; the adapter is
   written against `instagram_business_manage_messages`. **Verify the exact permission name** in the
   current Meta documentation before you file for review.
4. **Webhook**: callback `https://<relay>/v1/webhooks/instagram`, same `META_VERIFY_TOKEN`, subscribe
   to `messages` (and `message_reactions` if you want reactions).
5. **Bootstrap** with `channel: "instagram"` and the **Instagram user id** as `external_id`. This is
   the professional account's id, not the username.
6. Put the access token on the device.

## Recipients are IGSIDs

A person is identified by an Instagram scoped id, which is stable per account pair and is not a
username. The adapter never guesses a username; if the UI wants a name it calls the profile endpoint
with the token.

## Limits

- 24 hour reply window after the person's last message.
- 1000 characters per message.
- Media must be a public URL that Instagram can fetch.
- Read receipts arrive from Instagram with a message id; this build does not send mark-seen calls,
  so the app shows the provider's state only.

`GRAPH_API_VERSION` is pinned in `channels/instagram/src/api.rs` and **needs verification**.
