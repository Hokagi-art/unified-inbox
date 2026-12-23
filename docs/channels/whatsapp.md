# WhatsApp Cloud API setup

## What you need

- A Meta developer account and an app at <https://developers.facebook.com/apps>.
- A WhatsApp Business Account (WABA) with at least one phone number.
- A permanent access token. The token shown in the dashboard expires in 24 hours; for anything real,
  create a system user, give it the WABA, and generate a token for it.

## Steps

1. **Create the app** and add the WhatsApp product. Meta gives you a test number and a temporary
   token, which is enough to see the pipeline work end to end.
2. **Add your number** under WhatsApp > API setup. Note the **phone number id** (not the phone
   number). That id is `external_id` when you bootstrap the account on the relay.
3. **Webhook**: set the callback URL to `https://<relay>/v1/webhooks/whatsapp` and a verify token you
   choose. Put the same string in the relay as `META_VERIFY_TOKEN`, then subscribe to the `messages`
   field. Meta sends a `GET` with `hub.challenge`; the relay echoes it when the token matches.
4. **App secret**: copy it into `META_APP_SECRET`. Every delivery is signed with
   `X-Hub-Signature-256`; the relay refuses anything that does not verify.
5. **Bootstrap the account** on the relay with `channel: "whatsapp"` and the phone number id.
6. **Add the token to the device**, not the relay. The app sends outbound messages itself.

## Coexistence caveat

A number cannot be on the WhatsApp Business app and the Cloud API at the same time in the simple
case: onboarding a number to the Cloud API takes it off the app. Meta has been rolling out a
**coexistence** mode that keeps both, with its own restrictions and eligibility rules.

Do not assume coexistence works for your number. Check Meta's current documentation for your
account type before you move a number you rely on, and keep the WhatsApp Business app as a fallback
until the API path has run for a week.

## Limits that shape the UI

| Limit | Value | Where it is handled |
| --- | --- | --- |
| Free form reply window | 24 hours after the user's last message | `channels/whatsapp/src/limits.rs` |
| Outside the window | approved template messages only | UI must offer a template |
| Text length | 4096 characters | `MAX_TEXT_CHARS` |
| Media | by media id (upload first) or public link | `api::media_payload` |

Sending outside the window returns error 470 from the Graph API. The adapter checks the window
locally first so the composer can say why instead of failing after a round trip.

## Endpoint version

`GRAPH_API_VERSION` is pinned to `v21.0` in `channels/whatsapp/src/api.rs`. Meta retires Graph
versions on a rolling schedule. Check the current changelog before a release and change the one
constant. **This value needs verification against Meta's live documentation.**
