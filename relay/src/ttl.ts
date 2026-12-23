/**
 * Scheduled cleanup.
 *
 * Stored messages live for `MESSAGE_TTL_HOURS`. Once they are gone, key versions that nothing is
 * sealed under any more are dropped too, so the relay does not accumulate keys forever.
 */

import type { Env } from './env.js';
import {
  deleteExpiredMessages,
  deleteExpiredPairings,
  deleteStaleRateLimits,
  retireUnusedKeys,
} from './store.js';

/** Result of one cleanup pass. */
export interface CleanupResult {
  messages: number;
  pairings: number;
  keys: number;
  rateLimits: number;
}

/** Delete everything that has expired. */
export async function cleanup(env: Env): Promise<CleanupResult> {
  const now = new Date().toISOString();
  const messages = await deleteExpiredMessages(env.DB, now);
  const pairings = await deleteExpiredPairings(env.DB, now);
  const keys = await retireUnusedKeys(env.DB, now);
  // One hour of windows is enough: the longest window is an hour, and an expired window is a
  // fresh bucket for every caller anyway.
  const rateLimits = await deleteStaleRateLimits(env.DB, Math.floor(Date.now() / 1000) - 3600);
  return { messages, pairings, keys, rateLimits };
}
