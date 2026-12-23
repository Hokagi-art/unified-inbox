/**
 * Leases: who is working on one inbound message right now.
 *
 * Two devices of the same account see the same messages. Without a lease they can both draft a
 * reply and the customer gets two answers, which is the failure this exists to prevent. The relay
 * is the only place the devices agree on anything, so the lease lives here.
 *
 * A lease is short lived on purpose. It is renewed while work is in progress, and a device that dies
 * mid-draft simply lets it expire: nobody has to release a lease on behalf of a phone that is gone.
 */

import type { Env } from '../env.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { asNumber, asRecord, pick, pickString } from '../json.js';
import { authenticate, isAuthorized } from '../auth.js';
import { LIMITS, enforce } from '../ratelimit.js';
import { claimLease, findMessage, releaseLease, renewLease } from '../store.js';

/** How long a lease lasts when the client does not ask for something else. */
export const DEFAULT_LEASE_SECONDS = 60;
/** The longest lease a client may ask for. A lease that outlives the work it guards is a lock. */
export const MAX_LEASE_SECONDS = 600;

/** Seconds to a timestamp, for a TTL the client asked for. */
function expiryFrom(now: Date, seconds: number): string {
  return new Date(now.getTime() + seconds * 1000).toISOString();
}

/** Claim the lease on one inbound message. */
export async function claimLeaseRoute(
  request: Request,
  env: Env,
  accountId: string,
  seqText: string,
): Promise<Response> {
  // A POST with an action is one of the other two verbs. Reading the body here costs nothing: the
  // handlers below read it again from the same request only when they are the ones being called.
  const peek = await request.clone().json().catch(() => null);
  const action = (peek as { action?: string } | null)?.action;
  if (action === 'renew') return renewLeaseRoute(request, env, accountId, seqText);
  if (action === 'release') return releaseLeaseRoute(request, env, accountId, seqText);

  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const seq = Number(seqText);
  if (!Number.isInteger(seq) || seq <= 0) {
    return errorResponse(400, 'invalid_seq', 'seq must be a positive integer');
  }

  const limited = await enforce(env, 'leases', accountId, LIMITS.deviceRoutesIp);
  if (limited) return limited;

  // Leasing a seq that is not on this account would let a device draft a reply to nothing, and the
  // drafts table would then hold work that can never be sent. The message has to exist first.
  const message = await findMessage(env.DB, accountId, seq);
  if (!message) return errorResponse(404, 'unknown_message', 'no such message on this account');

  const raw = await readBody(request).catch(() => null);
  const body = raw?.json ?? {};
  const record = asRecord(body) ?? {};
  const requested = asNumber(pick(record, 'ttl_seconds'));
  const ttl =
    requested === null
      ? DEFAULT_LEASE_SECONDS
      : Math.min(Math.max(1, Math.trunc(requested)), MAX_LEASE_SECONDS);

  const now = new Date();
  const leaseId = pickString(record, 'lease_id') ?? crypto.randomUUID();
  const expiresAt = expiryFrom(now, ttl);
  const result = await claimLease(
    env.DB,
    accountId,
    seq,
    auth.device.id,
    leaseId,
    expiresAt,
    now.toISOString(),
  );

  if (result.won) {
    return jsonResponse({
      lease_id: leaseId,
      seq,
      expires_at: expiresAt,
      ttl_seconds: ttl,
    });
  }
  // 409 carries who holds it and until when, so the losing device can wait or move on instead of
  // retrying blindly against a lease it will never win.
  return jsonResponse(
    {
      error: 'lease_held',
      message: 'another device holds this message',
      holder_device_id: result.holder.holder_device_id,
      expires_at: result.holder.expires_at,
    },
    409,
  );
}

/** Extend a lease this device still holds. */
export async function renewLeaseRoute(
  request: Request,
  env: Env,
  accountId: string,
  seqText: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const seq = Number(seqText);
  if (!Number.isInteger(seq) || seq <= 0) {
    return errorResponse(400, 'invalid_seq', 'seq must be a positive integer');
  }

  const raw = await readBody(request).catch(() => null);
  const message = await findMessage(env.DB, accountId, seq);
  if (!message) return errorResponse(404, 'unknown_message', 'no such message on this account');

  const body = raw?.json ?? {};
  const record = asRecord(body) ?? {};
  const leaseId = pickString(record, 'lease_id');
  if (!leaseId) return errorResponse(400, 'missing_lease_id', 'lease_id is required');
  const requested = asNumber(pick(record, 'ttl_seconds'));
  const ttl =
    requested === null
      ? DEFAULT_LEASE_SECONDS
      : Math.min(Math.max(1, Math.trunc(requested)), MAX_LEASE_SECONDS);

  const now = new Date();
  const expiresAt = expiryFrom(now, ttl);
  const renewed = await renewLease(
    env.DB,
    accountId,
    seq,
    auth.device.id,
    leaseId,
    expiresAt,
    now.toISOString(),
  );
  if (!renewed) {
    return jsonResponse(
      { error: 'lease_lost', message: 'this lease has expired or belongs to another device' },
      409,
    );
  }
  return jsonResponse({ lease_id: leaseId, seq, expires_at: expiresAt, ttl_seconds: ttl });
}

/** Give a lease back before it expires. */
export async function releaseLeaseRoute(
  request: Request,
  env: Env,
  accountId: string,
  seqText: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const seq = Number(seqText);
  if (!Number.isInteger(seq) || seq <= 0) {
    return errorResponse(400, 'invalid_seq', 'seq must be a positive integer');
  }
  const raw = await readBody(request).catch(() => null);
  const message = await findMessage(env.DB, accountId, seq);
  if (!message) return errorResponse(404, 'unknown_message', 'no such message on this account');

  const body = raw?.json ?? {};
  const record = asRecord(body) ?? {};
  const leaseId = pickString(record, 'lease_id');
  if (!leaseId) return errorResponse(400, 'missing_lease_id', 'lease_id is required');

  const released = await releaseLease(env.DB, accountId, seq, auth.device.id, leaseId);
  if (!released) return jsonResponse({ error: 'lease_lost' }, 409);
  return jsonResponse({ released: true, seq });
}
