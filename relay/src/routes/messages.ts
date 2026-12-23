/**
 * Device sync.
 *
 * Every device of an account pulls the same stream with its own cursor, so a message that
 * arrived while one phone was offline is still there for the others. The relay never filters by
 * device: it hands out everything after the cursor it is given.
 */

import { fromBase64Url } from '../bytes.js';
import type { Env } from '../env.js';
import { parseEnvelope } from '../envelope.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { asNumber, asRecord, pickString } from '../json.js';
import { authenticate, isAuthorized } from '../auth.js';
import { listMessages, setDeviceCursor, setDeviceKeyVersion } from '../store.js';

/** Largest page the relay will return in one response. */
export const MAX_PAGE_SIZE = 500;

/** Pull messages after a cursor. */
export async function pullMessagesRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const url = new URL(request.url);
  const requestedLimit = asNumber(url.searchParams.get('limit')) ?? 100;
  const limit = Math.min(Math.max(Math.trunc(requestedLimit), 1), MAX_PAGE_SIZE);
  const afterSeq = decodeCursor(url.searchParams.get('cursor')) ?? auth.device.last_seq;

  const rows = await listMessages(env.DB, auth.account.id, afterSeq, limit + 1);
  const hasMore = rows.length > limit;
  const page = hasMore ? rows.slice(0, limit) : rows;
  const nextSeq = page.length > 0 ? page[page.length - 1]!.seq : afterSeq;

  return jsonResponse({
    messages: page.map((row) => ({
      seq: row.seq,
      received_at: row.received_at,
      key_version: row.key_version,
      envelope: parseEnvelope(row.envelope),
    })),
    next_seq: nextSeq,
    has_more: hasMore,
  });
}

/** Record how far this device has read, and which key version it now holds. */
export async function acknowledgeRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const body = await readBody(request);
  const payload = asRecord(body?.json);
  const seq = asNumber(payload?.seq);
  if (seq === null || seq < 0) {
    return errorResponse(400, 'bad_body', 'seq must be a non negative number');
  }

  const now = new Date().toISOString();
  await setDeviceCursor(env.DB, auth.device.id, Math.trunc(seq), now);

  const keyVersion = asNumber(payload?.key_version);
  if (keyVersion !== null && keyVersion >= 1) {
    await setDeviceKeyVersion(env.DB, auth.device.id, Math.trunc(keyVersion));
  }

  return jsonResponse({ ok: true, seq: Math.trunc(seq) });
}

/**
 * Read the sequence out of an opaque cursor.
 *
 * The cursor is the Rust client's base64url JSON, but the relay only needs the number, so
 * anything unparsable falls back to the stored device cursor instead of failing a sync.
 */
export function decodeCursor(cursor: string | null): number | null {
  if (!cursor) return null;
  try {
    const text = new TextDecoder().decode(fromBase64Url(cursor));
    const parsed = asRecord(JSON.parse(text) as unknown);
    const seq = asNumber(parsed?.seq);
    return seq !== null && seq >= 0 ? Math.trunc(seq) : null;
  } catch {
    return null;
  }
}

/** Build a cursor the way the Rust client does, for tests. */
export function cursorFor(seq: number, accountId: string): string {
  const payload = JSON.stringify({
    version: 1,
    account_id: accountId,
    seq,
    updated_at: null,
  });
  let binary = '';
  for (const byte of new TextEncoder().encode(payload)) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** The account a cursor was issued for, when it says. */
export function accountIdOfCursor(cursor: string | null): string | null {
  if (!cursor) return null;
  try {
    const text = new TextDecoder().decode(fromBase64Url(cursor));
    return pickString(asRecord(JSON.parse(text) as unknown), 'account_id');
  } catch {
    return null;
  }
}
