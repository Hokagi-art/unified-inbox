/**
 * Register a bot's webhook with the provider, on the account's behalf.
 *
 * A Telegram bot's updates do not say which bot they arrived at, so the relay cannot tell accounts
 * apart from the payload. The account is named in the webhook URL instead, which means the URL has
 * to be registered with Telegram once per bot. That registration is what this route does: the
 * device that holds the bot token sends it here once, the relay calls setWebhook with the account's
 * own URL and its own delivery secret, and the token is never stored.
 */

import type { Env } from '../env.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { asRecord, pickString } from '../json.js';
import { authenticate, isAuthorized } from '../auth.js';
import { findAccount } from '../store.js';

/** Where Telegram's Bot API lives. */
const TELEGRAM_API = 'https://api.telegram.org';

/** Register this account's webhook with Telegram. */
export async function registerWebhookRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const account = await findAccount(env.DB, accountId);
  if (!account) return errorResponse(404, 'unknown_account');
  if (account.channel !== 'telegram') {
    return errorResponse(
      400,
      'not_a_bot_channel',
      'only a telegram account registers a webhook this way; the Meta channels use one app-level URL',
    );
  }

  const body = await readBody(request);
  const payload = asRecord(body?.json);
  // Trimmed and shape-checked before it goes anywhere near a URL: Telegram answers "Not Found"
  // for a token with a trailing space or no colon at all, which reads as a broken relay rather than
  // a broken token, and that is exactly how it looked from the phone.
  const raw = payload ? pickString(payload, 'bot_token') : null;
  const token = raw === null ? null : raw.trim();
  if (!token) return errorResponse(400, 'bot_token_required', 'the bot token is needed once, to register the webhook');
  if (!/^\d{5,}:[A-Za-z0-9_-]{20,}$/.test(token)) {
    return errorResponse(
      400,
      'bad_bot_token',
      'a bot token is the digits, a colon, then the rest of the string BotFather printed; this one is missing a part or has characters that are not part of it',
    );
  }

  // Without a delivery secret the registration would go out with no secret_token at all, Telegram
  // would deliver unsigned, and the relay's own check would reject every delivery with 401 - which
  // is exactly what happened the first time this ran, because the secret had never been set.
  if (!env.TELEGRAM_WEBHOOK_SECRET) {
    return errorResponse(
      500,
      'no_webhook_secret',
      'the relay has no TELEGRAM_WEBHOOK_SECRET set, so deliveries could not be authenticated; set the secret and register again',
    );
  }

  const url = `${new URL(request.url).origin}/v1/webhooks/telegram/${accountId}`;
  const answer = await fetch(`${TELEGRAM_API}/bot${token}/setWebhook`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      url,
      secret_token: env.TELEGRAM_WEBHOOK_SECRET,
      allowed_updates: ['message', 'edited_message', 'callback_query'],
    }),
  });

  const text = await answer.text();
  let parsed: unknown = null;
  try {
    parsed = JSON.parse(text);
  } catch {
    parsed = null;
  }
  const record = asRecord(parsed);
  const ok = record ? record.ok === true : false;
  if (!answer.ok || !ok) {
    // Telegram's own description, which is what a person can act on. It never contains the token.
    const description = record ? pickString(record, 'description') : null;
    return errorResponse(
      502,
      'provider_refused',
      description ?? `Telegram answered ${answer.status}`,
    );
  }

  return jsonResponse({ registered: true, url });
}
