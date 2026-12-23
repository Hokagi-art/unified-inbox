# Facebook Messenger setup

## What you need

- A Facebook Page you manage.
- The same Meta app as WhatsApp can be reused.
- App review for `pages_messaging` before the app can message people who are not testers.

## Steps

1. **Add the Messenger product** to your Meta app and connect the Page.
2. **Generate a Page access token** with `pages_messaging`. Long lived tokens come from a system
   user; the dashboard token is short lived.
3. **Webhook**: callback `https://<relay>/v1/webhooks/messenger`, same verify token as WhatsApp
   (`META_VERIFY_TOKEN`), and subscribe to `messages`, `messaging_postbacks`, `message_deliveries`,
   `message_reads` and `message_reactions`.
4. **Bootstrap** with `channel: "messenger"` and the **Page id** as `external_id`.
5. Put the Page token on the device.

## What the adapter does with each event

| Webhook event | Becomes |
| --- | --- |
| `message` with `is_echo: false` | inbound message |
| `message` with `is_echo: true` | outbound message, so other devices see the send |
| `delivery.mids[]` | one `delivered` status per message id |
| `read` | logged as unknown: Messenger sends a watermark, not message ids |
| `reaction` | reaction event, `unreact` maps to removal |
| `postback` | inbound message whose text is the button title |

## Limits

- **24 hour standard messaging window** after the person's last message. Outside it, a message needs
  a tag Meta approved for your use case (`CONFIRMED_EVENT_UPDATE`, `POST_PURCHASE_UPDATE`,
  `ACCOUNT_UPDATE`, `HUMAN_AGENT`). Unapproved tags fail at send time.
- Text up to 2000 characters.
- Media is sent by public URL or by an attachment id uploaded earlier.

`GRAPH_API_VERSION` is pinned in `channels/messenger/src/api.rs` and **needs verification** against
the current Graph API changelog.
