/**
 * Long polling, as a second way in beside the webhook.
 *
 * The webhook needs a public URL and a TLS certificate. On a machine behind a home router neither
 * exists, so the same provider is asked for updates instead: `getUpdates` with an offset, which
 * Telegram answers with everything after that offset.
 *
 * Two things make this safe to run beside the webhook:
 *   - the parsed updates go through `ingestParsed`, the same function the webhook uses, so dedupe,
 *     sealing, TTL and account resolution cannot drift between the two paths;
 *   - the offset is stored only after the batch has been written. A crash replays a batch rather
 *     than losing one, and the dedupe key makes the replay free.
 *
 * The bot token is the only credential on this path: there is no inbound request to authenticate,
 * which is the trade long polling makes for not needing a public URL.
 */

import { parseForChannel } from './channels/index.js';
import type { Env } from './env.js';
import type { ChannelName } from './events.js';
import { ingestParsed, type IngestResult } from './ingest.js';
import { getPollCursor, setPollCursor } from './store.js';

/** What one poll did. */
export interface PollResult extends IngestResult {
  channel: ChannelName;
  account_id: string;
  cursor: string;
  fetched: number;
}

interface TelegramUpdate {
  update_id?: number;
  [key: string]: unknown;
}

interface TelegramResponse {
  ok?: boolean;
  result?: TelegramUpdate[];
  description?: string;
}

/** Ask Telegram for updates and store what arrived. */
export async function pollTelegram(
  env: Env,
  accountId: string,
  fetchImpl: typeof fetch = fetch,
): Promise<PollResult> {
  const token = env.TELEGRAM_BOT_TOKEN;
  if (!token) throw new Error('TELEGRAM_BOT_TOKEN is not set');

  const previous = await getPollCursor(env.DB, 'telegram', accountId);
  const offset = previous === null ? 0 : Number.parseInt(previous, 10) + 1;

  const url = new URL(`https://api.telegram.org/bot${token}/getUpdates`);
  url.searchParams.set('offset', String(offset));
  // No long-poll wait: this runs from a timer, and holding the request open buys nothing.
  url.searchParams.set('timeout', '0');
  url.searchParams.set('allowed_updates', JSON.stringify(['message']));

  const response = await fetchImpl(url.toString());
  const body = (await response.json()) as TelegramResponse;
  if (!response.ok || body.ok !== true) {
    throw new Error(`getUpdates failed: ${body.description ?? response.status}`);
  }

  const updates = body.result ?? [];
  const parsed = updates.flatMap((update) => parseForChannel('telegram', update));
  const stored = await ingestParsed(env, 'telegram', parsed);

  // The highest update id seen, not the last one in the array: Telegram does not promise order.
  let highest = previous === null ? -1 : Number.parseInt(previous, 10);
  for (const update of updates) {
    if (typeof update.update_id === 'number' && update.update_id > highest) {
      highest = update.update_id;
    }
  }
  if (highest >= 0) {
    await setPollCursor(env.DB, 'telegram', accountId, String(highest));
  }

  return {
    channel: 'telegram',
    account_id: accountId,
    cursor: highest >= 0 ? String(highest) : (previous ?? ''),
    fetched: updates.length,
    ...stored,
  };
}
