/**
 * Provider webhooks.
 *
 * One route per channel: `/v1/webhooks/<channel>`. The account is resolved from the payload,
 * because a provider only knows one URL per app.
 *
 * The order is deliberate: authenticate the delivery over the raw bytes, parse, resolve the
 * account, seal, then store. Nothing is written before the signature checks out.
 */

import { isMetaChannel, parseForChannel } from '../channels/index.js';
import type { Env } from '../env.js';
import type { ChannelName } from '../events.js';
import { errorResponse, jsonResponse, readBody, textResponse } from '../http.js';
import { ingestParsed } from '../ingest.js';
import {
  metaHandshake,
  verifyMetaSignature,
  verifyTelegramSecret,
  verifyTikTokSignature,
} from '../signature.js';
import { findAccount } from '../store.js';

/** Handle a webhook delivery for one channel. */
export async function webhookRoute(
  request: Request,
  env: Env,
  channel: ChannelName,
  accountId?: string,
): Promise<Response> {
  if (request.method === 'GET') {
    if (!isMetaChannel(channel)) {
      return errorResponse(405, 'method_not_allowed', 'only Meta channels have a GET handshake');
    }
    const handshake = metaHandshake(new URL(request.url).searchParams, env.META_VERIFY_TOKEN);
    if (handshake.kind === 'challenge') return textResponse(handshake.challenge);
    if (handshake.kind === 'reject') return errorResponse(403, 'bad_verify_token');
    return errorResponse(400, 'not_a_handshake');
  }

  if (request.method !== 'POST') {
    return errorResponse(405, 'method_not_allowed', 'webhooks are POST only');
  }

  const body = await readBody(request);
  if (!body) return errorResponse(400, 'empty_body');

  const authenticated = await authenticateDelivery(request, env, channel, body.bytes);
  if (authenticated !== true) return authenticated;

  let parsed = parseForChannel(channel, body.json);

  // A channel whose updates do not name the account - Telegram's do not, a bot's webhook only
  // knows the bot - is routed by the account id in the URL the webhook was registered with. The
  // payload still has to authenticate, so this names the account rather than trusting the caller.
  if (accountId !== undefined) {
    const account = await findAccount(env.DB, accountId);
    if (!account || account.channel !== channel) {
      return errorResponse(404, 'unknown_account', 'no such account for this channel');
    }
    parsed = parsed.map((event) => ({ ...event, externalId: account.external_id }));
  }

  if (parsed.length === 0) {
    return jsonResponse({ accepted: 0, duplicates: 0, unresolved: 0, note: 'nothing to store' });
  }

  const result = await ingestParsed(env, channel, parsed);
  return jsonResponse(result);
}

async function authenticateDelivery(
  request: Request,
  env: Env,
  channel: ChannelName,
  rawBody: Uint8Array,
): Promise<true | Response> {
  switch (channel) {
    case 'whatsapp':
    case 'messenger':
    case 'instagram': {
      const ok = await verifyMetaSignature(
        env.META_APP_SECRET,
        rawBody,
        request.headers.get('x-hub-signature-256'),
      );
      return ok ? true : errorResponse(401, 'bad_signature');
    }
    case 'telegram': {
      const ok = verifyTelegramSecret(
        env.TELEGRAM_WEBHOOK_SECRET,
        request.headers.get('x-telegram-bot-api-secret-token'),
      );
      return ok ? true : errorResponse(401, 'bad_secret_token');
    }
    case 'tiktok': {
      const ok = await verifyTikTokSignature(
        env.TIKTOK_APP_SECRET,
        rawBody,
        request.headers.get('tiktok-signature'),
        Math.floor(Date.now() / 1000),
      );
      return ok ? true : errorResponse(401, 'bad_signature');
    }
  }
}
