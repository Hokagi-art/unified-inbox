/**
 * The one place a parsed provider event becomes a stored message.
 *
 * Both entry points use it: the webhook route, which receives a delivery over HTTP, and the
 * polling adapter, which asks the provider for updates. They differ only in how they obtain the
 * payload and how they authenticate; everything after parsing - resolving the account, sealing,
 * dedupe, TTL - is the same work and lives here so it cannot drift.
 */

import { messageTtlHours, type Env } from './env.js';
import { buildEvent, dedupeKey, type ChannelName, type ParsedEvent } from './events.js';
import { activeAccountKey } from './keys.js';
import { notifyAccount } from './socket_object.js';
import { envelopeForClient, sealMessageForStore } from './message_envelope.js';
import { accountPublicKey, sealFormatFor } from './sealing.js';
import { appendMessage, findAccountByExternalId, listAccountsByChannel, type AccountRow } from './store.js';

/** What one batch of parsed events did. */
export interface IngestResult {
  accepted: number;
  duplicates: number;
  unresolved: number;
  skipped: number;
}

/** Store a batch of parsed events for a channel. */
export async function ingestParsed(
  env: Env,
  channel: ChannelName,
  parsed: ParsedEvent[],
): Promise<IngestResult> {
  const result: IngestResult = { accepted: 0, duplicates: 0, unresolved: 0, skipped: 0 };
  if (parsed.length === 0) return result;

  // Grouped by the account the events belong to, so the account key is fetched once.
  const grouped = new Map<string, ParsedEvent[]>();
  for (const event of parsed) {
    const key = event.externalId ?? '';
    const bucket = grouped.get(key);
    if (bucket) bucket.push(event);
    else grouped.set(key, [event]);
  }

  const ttlHours = messageTtlHours(env);
  const receivedAt = new Date();
  const expiresAt = new Date(receivedAt.getTime() + ttlHours * 3600 * 1000).toISOString();

  for (const [externalId, events] of grouped) {
    const account = await resolveAccount(env, channel, externalId);
    if (!account) {
      result.unresolved += events.length;
      continue;
    }
    // The format is a property of the account, not of the message, so it is read once for the batch
    // and the public key only when the account is sealed.
    const format = await sealFormatFor(env.DB, account.id);
    const publicKey =
      format === 'sealed-v1'
        ? await accountPublicKey(env.DB, account.id, account.key_version)
        : null;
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
        result.skipped += 1;
        continue;
      }
      const sealed = await sealMessageForStore({
        format,
        accountId: account.id,
        accountKey,
        keyVersion: account.key_version,
        publicKey,
        payload: normalized,
      });
      const seq = await appendMessage(env.DB, {
        account_id: account.id,
        kind: normalized.kind,
        dedupe_key: dedupeKey(event),
        provider_message_id: event.providerMessageId,
        conversation_id: event.conversationId,
        direction: event.direction,
        key_version: account.key_version,
        envelope: sealed.envelope,
        received_at: receivedAt.toISOString(),
        expires_at: expiresAt,
      });
      if (seq > 0) {
        result.accepted += 1;
        // A stored event is worth a nudge to that account's open socket. It carries the channel and
        // the sequence, never the message: the app still pulls and decrypts through the same route
        // it always has, so a socket that misbehaves can only make it ask sooner or later.
        // The nudge carries the sealed event itself, not only its number. The envelope is already
        // in hand here - it was just written - so this costs no extra read, and a device that
        // understands it can decrypt and show the message without a second round trip. A device
        // that does not understand it reads the three fields it always did and pulls, exactly as
        // before, which is why the old shape stays.
        await notifyAccount(env, account.id, account.channel, seq, {
          key_version: account.key_version,
          received_at: receivedAt.toISOString(),
          envelope: envelopeForClient(sealed.envelope),
        });
      } else {
        result.duplicates += 1;
      }
    }
  }

  return result;
}

/** The account a delivery belongs to. */
export async function resolveAccount(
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
