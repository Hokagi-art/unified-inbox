/**
 * Rate limiting.
 *
 * A fixed window counter per bucket in D1. Every route that a stranger can reach spends from at
 * least one bucket, so a script cannot try a million bootstrap tokens, pairing secrets or key
 * fetches in a minute.
 *
 * Two rules hold for every answer here: the body is a plain `rate_limited` error with no internal
 * detail, and the caller is told how long to wait through `Retry-After`.
 */

import type { Env } from './env.js';
import { errorResponse } from './http.js';

/** One limit: how many requests, over how many seconds. */
export interface Limit {
  readonly limit: number;
  readonly windowSeconds: number;
}

/** The limits the routes use. Named per route and per identity, so they are read where they apply. */
export const LIMITS = {
  /** Account bootstrap: one per new account, so a script cannot fill the database. */
  accounts: { limit: 10, windowSeconds: 3600 },
  /** Pairing claims from one address: a QR code is shown once, nobody claims twenty a minute. */
  pairingClaimIp: { limit: 20, windowSeconds: 600 },
  /** Pairing claims against one account, so a leaked ticket cannot be ground from many addresses. */
  pairingClaimAccount: { limit: 10, windowSeconds: 600 },
  /** Key fetches from one address: a sync loop is cheap, a scan is not. */
  keysIp: { limit: 120, windowSeconds: 60 },
  /** Key fetches for one account: a device needs one per sync, not sixty. */
  keysAccount: { limit: 60, windowSeconds: 60 },
  /** Provider deliveries from one address. Generous: providers legitimately burst. */
  webhooks: { limit: 600, windowSeconds: 60 },
  /** Outbound pushes for one account: one per sent message, so a burst of replies is fine. */
  outboundAccount: { limit: 120, windowSeconds: 60 },
  /**
   * Device routes that had no bucket: pull, cursor, devices and pairing creation. Keyed on the
   * address rather than the account, because these run before authentication and an account
   * bucket spent by a stranger would silence the real device.
   */
  deviceRoutesIp: { limit: 600, windowSeconds: 60 },
} as const satisfies Record<string, Limit>;

/** How many wrong pairing secrets a ticket survives before it is burned. */
export const MAX_PAIRING_ATTEMPTS = 5;

/** The caller's address as Cloudflare reports it. */
export function clientIp(request: Request): string {
  const header = request.headers.get('cf-connecting-ip');
  if (header !== null && header.length > 0 && header.length <= 64) return header;
  // Locally and in tests there is no Cloudflare header; everything shares one bucket, which is
  // the safe direction: it can only make limits stricter, never looser.
  return 'unknown';
}

/**
 * Count one request against a bucket.
 *
 * Returns null when the request is allowed, or the number of seconds to wait when it is not.
 */
export async function hit(
  env: Env,
  scope: string,
  identity: string,
  limit: Limit,
  now: number = Date.now(),
): Promise<number | null> {
  const windowMs = limit.windowSeconds * 1000;
  const windowStart = Math.floor(now / windowMs) * limit.windowSeconds;
  const row = await env.DB.prepare(
    `INSERT INTO rate_limits (bucket, window_start, count) VALUES (?1, ?2, 1)
       ON CONFLICT (bucket, window_start) DO UPDATE SET count = count + 1
       RETURNING count`,
  )
    .bind(`${scope}:${identity}`, windowStart)
    .first<{ count: number }>();
  const count = row?.count ?? 1;
  if (count <= limit.limit) return null;
  const nowSeconds = Math.floor(now / 1000);
  return Math.max(1, windowStart + limit.windowSeconds - nowSeconds);
}

/** A 429 that says how long to wait and nothing else. */
export function tooManyRequests(retryAfterSeconds: number): Response {
  const response = errorResponse(429, 'rate_limited');
  response.headers.set('retry-after', String(retryAfterSeconds));
  return response;
}

/** Spend one request from a bucket: the 429 to send back, or null to carry on. */
export async function enforce(
  env: Env,
  scope: string,
  identity: string,
  limit: Limit,
  now?: number,
): Promise<Response | null> {
  const retryAfter = await hit(env, scope, identity, limit, now);
  return retryAfter === null ? null : tooManyRequests(retryAfter);
}
