/**
 * Scheduled cleanup.
 *
 * Stored messages live for `MESSAGE_TTL_HOURS`. Once they are gone, key versions that nothing is
 * sealed under any more are dropped too, so the relay does not accumulate keys forever.
 */

import type { Env } from './env.js';
import { deleteExpiredMessages, deleteExpiredPairings, retireUnusedKeys } from './store.js';

/** Result of one cleanup pass. */
export interface CleanupResult {
  messages: number;
  pairings: number;
  keys: number;
}

/** Delete everything that has expired. */
export async function cleanup(env: Env): Promise<CleanupResult> {
  const now = new Date().toISOString();
  const messages = await deleteExpiredMessages(env.DB, now);
  const pairings = await deleteExpiredPairings(env.DB, now);
  const keys = await retireUnusedKeys(env.DB, now);
  return { messages, pairings, keys };
}
