# Reactions, per channel

What the picker is allowed to offer, and why. Read from each provider's own documentation on
25 December 2026, with the page each line comes from. If a provider changes this, the change goes
here in the same commit as the code, the same rule the security model follows.

| Channel | Can receive | Can send | How it sends | Constraints that change the UI |
| --- | --- | --- | --- | --- |
| WhatsApp Cloud API | yes | **yes** | `POST /{phone_number_id}/messages` with `type: "reaction"` and `reaction: { message_id, emoji }` | One emoji per message. An empty string removes it. Only inside the customer service window, the message must belong to that number, be under 30 days old, and not itself be a reaction. |
| Messenger | yes | **yes** | Send API `sender_action` `REACT` / `UNREACT` on `/{page-id}/messages` | The action applies to the conversation, so the picker must name the message it is reacting to through the provider's own message id. |
| Instagram | yes | **yes** | The same `sender_action` shape on `/me/messages`, with the reaction payload | Instagram Messaging lists "a reaction or sticker" as message content, so it is the same path as Messenger with the Instagram account. |
| Telegram | yes | **yes** | `setMessageReaction` with `chat_id`, `message_id`, `reaction` | Only emoji in Telegram's supported reaction set are accepted; anything else is `REACTION_INVALID`. Some service message types cannot be reacted to, and bots cannot use paid reactions. The picker has to offer Telegram's set, not ours. |
| TikTok Business Messaging | yes, as webhook events with `operation` ADD/REMOVE and `type` EMOJI or AI_EMOJI | **no** | Nothing to call | The only outbound message types are `TEXT`, `IMAGE`, `SHARE_POST`, `TEMPLATE` and `SENDER_ACTION`, and `SENDER_ACTION` carries only `TYPING` and `MARK_READ`. There is no reaction send. |

## What this means for the picker

- WhatsApp, Messenger, Instagram and Telegram get a reaction control.
- Telegram's picker offers Telegram's own emoji set, and says so when someone picks outside it.
- TikTok gets no reaction control. The one-line explanation, in the interface language: reactions
  can be received from TikTok but not sent, and a reply is the way to answer there. Do not grey a
  button with no reason and do not show a control that fails.
- A sample account completes a reaction on the device, like a send, and contacts nobody.

## Sources

- WhatsApp: https://developers.facebook.com/docs/whatsapp/cloud-api/messages/reaction-messages/
- Messenger: https://developers.facebook.com/docs/graph-api/reference/page/messages/ (`sender_action` enum includes `REACT` and `UNREACT`)
- Instagram: https://developers.facebook.com/documentation/business-messaging/instagram-messaging/features/send-message
- Telegram: https://core.telegram.org/bots/api/methods/setmessagereaction
- TikTok outbound: https://business-api.tiktok.com/portal/docs/send-a-message-to-a-conversation/v1.3
- TikTok inbound: https://business-api.tiktok.com/portal/docs/subscribe-to-business-messaging-webhook-events-via-webhooks-api/v1.3
