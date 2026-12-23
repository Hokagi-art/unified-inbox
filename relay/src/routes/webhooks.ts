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
import { messageTtlHours, type Env } from '../env.js';
import { RELAY_MESSAGE_CONTEXT } from '../envelope.js';
import { buildEvent, dedupeKey, type ChannelName, type ParsedEvent } from '../events.js';
import { errorResponse, jsonResponse, readBody, textResponse } from '../http.js';
import { activeAccountKey, sealEvent } from '../keys.js';
import {
  metaHandshake,
  verifyMetaSignature,
  verifyTelegramSecret,
  verifyTikTokSignature,
} from '../signature.js';
import {
  appendMessage,
  findAccountByExternalId,
  listAccountsByChannel,
  type AccountRow,
} from '../store.js';

/** Handle a webhook delivery for one channel. */
export async function webhookRoute(
  request: Request,
  env: Env,
  channel: ChannelName,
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

  const parsed = parseForChannel(channel, body.json);
  if (parsed.length === 0) {
    return jsonResponse({ accepted: 0, duplicates: 0, unresolved: 0, note: 'nothing to store' });
  }

  const grouped = new Map<string, ParsedEvent[]>();
  for (const event of parsed) {
    const key = event.externalId ?? '';
    const bucket = grouped.get(key);
    if (bucket) bucket.push(event);
    else grouped.set(key, [event]);
  }

  let accepted = 0;
  let duplicates = 0;
  let unresolved = 0;
  let skipped = 0;
  const ttlHours = messageTtlHours(env);
  const receivedAt = new Date();
  const expiresAt = new Date(receivedAt.getTime() + ttlHours * 3600 * 1000).toISOString();

  for (const [externalId, events] of grouped) {
    const account = await resolveAccount(env, channel, externalId);
    if (!account) {
      unresolved += events.length;
      continue;
    }
    const accountKey = await activeAccountKey(env, account);
    for (const event of events) {
      const normalized = buildEvent(
        event,
        {
          channel: account.channel,
          account_id: account.id,
          external_id: account.external_id,
        },
        crypto.randomUUID(),
      );
      if (!normalized) {
        // A provider shape we cannot file: counted, not retried, and never written with a null id.
        skipped += 1;
        continue;
      }
      const envelope = await sealEvent(
        accountKey,
        account.key_version,
        RELAY_MESSAGE_CONTEXT,
        normalized,
      );
      const seq = await appendMessage(env.DB, {
        account_id: account.id,
        kind: normalized.kind,
        dedupe_key: dedupeKey(event),
        provider_message_id: event.providerMessageId,
        conversation_id: event.conversationId,
        direction: event.direction,
        key_version: account.key_version,
        envelope: JSON.stringify(envelope),
        received_at: receivedAt.toISOString(),
        expires_at: expiresAt,
      });
      if (seq > 0) accepted += 1;
      else duplicates += 1;
    }
  }

  return jsonResponse({ accepted, duplicates, unresolved, skipped });
}

async function resolveAccount(
  env: Env,
  channel: ChannelName,
  externalId: string,
): Promise<AccountRow | null> {
  if (externalId !== '') {
    return findAccountByExternalId(env.DB, channel, externalId);
  }
  // The Bot API does not echo the bot's own id, so a single Telegram account is unambiguous.
  const accounts = await listAccountsByChannel(env.DB, channel);
  return accounts.length === 1 ? accounts[0]! : null;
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
