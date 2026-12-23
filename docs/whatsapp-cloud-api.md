# WhatsApp: what going live needs

This is the only WhatsApp route in this project: the official Cloud API, run on an account he owns.
Nothing here pairs a personal number as a linked device, and nothing here speaks an unofficial
protocol. A linked-device client on a personal number is a ban risk, so it is out of scope on
purpose: if such a client ever appears in the tree, it does not belong in the build.

## What the code needs

Four values, per account, all read from the vault at send time:

| Value | What it is | Where it comes from |
| --- | --- | --- |
| `phone_number_id` | The Graph API id of the business number, not the phone number | WhatsApp > API Setup in the Meta app |
| `access_token` | A system user token that does not expire every 24 hours | Business settings > System users |
| `app_secret` | Meta app secret, used only to verify webhook signatures | App settings > Basic |
| `verify_token` | A string we choose, echoed back in the webhook handshake | We set it when subscribing the webhook |

`channels/whatsapp/src/api.rs` holds `WhatsAppConfig` with exactly those fields, and
`GRAPH_API_VERSION` is one constant so a version bump is one edit. Adding a number is filling those
four in the vault for a new account; no code changes.

## What Meta requires before a number works

In order, because each step blocks the next:

1. **A business portfolio** (formerly Business Manager). The app belongs to it.
2. **A Meta app of type Business**, with the WhatsApp product added.
3. **A WhatsApp Business Account (WABA)** inside that portfolio, linked to the app.
4. **A dedicated phone number.** It must not be in use on WhatsApp Messenger or the WhatsApp
   Business app: a number currently on either has to be deleted from it first, and a number that
   cannot receive the verification SMS or call cannot be added.
5. **Phone verification** by SMS or voice for that number.
6. **Display name approval.** The name shown to recipients is reviewed against Meta's rules; it can
   pass in minutes or take days, and a rejected name blocks sending until it is changed.
7. **A system user and a permanent token**, with access to the WABA and the number.
8. **A payment method on the WABA.** Without one, sending stops as soon as the free tier ends.
9. **The webhook subscription**: callback URL `https://<relay host>/v1/webhooks/whatsapp`, our
   verify token, and the `messages` field subscribed. Meta calls the URL with `hub.challenge` on
   save, which the relay already answers.
10. **A business verification**, for higher messaging limits and for anything beyond the sandbox.

## The rules that change how the app must behave

These are not configuration: they are limits on what can be sent, and the app has to respect them
or the provider refuses the message.

- **The 24-hour service window.** A free-form reply is only allowed within 24 hours of the person's
  last message. Outside that window the provider rejects it, and the only way back in is a
  template.
- **Templates.** Anything outside the window must be a pre-approved template, in a category
  (utility, marketing, authentication) and a language, each approved separately. A template that
  has not been approved cannot be sent, and its wording cannot be changed after approval without
  re-approval.
- **Messaging limits.** A new number starts on a low tier of unique recipients per 24 hours and
  moves up as its quality holds. Quality drops with blocks and reports, and a low quality rating
  lowers the limit.
- **Pricing is per conversation, not per message**, and the rates and the free categories have
  changed more than once. Check the current rate card before promising a cost.

## Trying it without a second SIM

The Meta app ships a **test number** with a small allow-list of recipient numbers (five at the time
of writing). It can send and receive without the dedicated number, which is enough to prove the
webhook, the signature check, the store and the reply path. It is not enough to prove display-name
approval, business verification or template approval, and it cannot be shown to anyone outside the
allow-list.

## The checklist for the day the number exists

1. Add the number, verify it, submit the display name.
2. Create the system user token; put the four values in the vault for a new WhatsApp account.
3. Subscribe the webhook and confirm the relay logged the handshake.
4. Send a message from a phone to the business number; confirm it appears on the device.
5. Reply from the device; confirm the person receives it.
6. Wait out the 24-hour window, then confirm the app refuses a free-form reply and says why instead
   of letting the provider reject it silently.
7. Submit one utility template; confirm it is approved and can be sent outside the window.

Until step 4 and step 5 have actually happened, WhatsApp is built and not proven, and the status
document keeps it in the second part.
