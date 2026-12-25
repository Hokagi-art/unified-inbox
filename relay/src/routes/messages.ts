/**
 * Device sync.
 *
 * Every device of an account pulls the same stream with its own cursor, so a message that
 * arrived while one phone was offline is still there for the others. The relay never filters by
 * device: it hands out everything after the cursor it is given.
 */

import { fromBase64Url } from '../bytes.js';
import { messageTtlHours, type Env } from '../env.js';
import { parseEnvelope, type SealedEnvelope } from '../envelope.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { envelopeForClient } from '../message_envelope.js';
import { asNumber, asRecord, pickString } from '../json.js';
import { authenticate, isAuthorized } from '../auth.js';
import { LIMITS, enforce } from '../ratelimit.js';
import {
  appendMessage,
  findAccountKey,
  findLease,
  findReply,
  listMessages,
  recordReply,
  setDeviceCursor,
  setDeviceKeyVersion,
  setReplyOutbound,
  supersedePendingDrafts,
  markDraftSent,
} from '../store.js';

/** Longest identifier the relay will store from a request body. */
const MAX_IDENTIFIER = 256;

/** A required string field, length bounded so one body cannot fill the database with one value. */
function boundedString(record: Record<string, unknown>, key: string): string | null {
  const value = pickString(record, key);
  if (value === null) return null;
  const trimmed = value.trim();
  return trimmed.length > 0 && trimmed.length <= MAX_IDENTIFIER ? trimmed : null;
}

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
  // A cursor carries the account it was minted for. Trusting only its seq would let a cursor
  // from one account skip messages in another, so a mismatch is refused outright.
  const cursor = decodeCursor(url.searchParams.get('cursor'));
  if (cursor?.accountId && cursor.accountId !== auth.account.id) {
    return errorResponse(
      400,
      'cursor_account_mismatch',
      'this cursor was minted for another account',
    );
  }
  const afterSeq = cursor?.seq ?? auth.device.last_seq;

  const rows = await listMessages(env.DB, auth.account.id, afterSeq, limit + 1);
  const hasMore = rows.length > limit;
  const page = hasMore ? rows.slice(0, limit) : rows;
  const nextSeq = page.length > 0 ? page[page.length - 1]!.seq : afterSeq;

  return jsonResponse({
    messages: page.map((row) => ({
      seq: row.seq,
      received_at: row.received_at,
      key_version: row.key_version,
      envelope: envelopeForClient(row.envelope),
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
 * Push an outbound message that this device already sent to the provider.
 *
 * The device seals the event with the account key before it uploads, so the relay stores an
 * envelope it cannot open without the key it already holds for inbound. The point is that the
 * other devices see what this one sent even when the provider never echoes it back.
 */
export async function pushOutboundRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }
  const limited = await enforce(env, 'outbound', accountId, LIMITS.outboundAccount);
  if (limited) return limited;

  const body = await readBody(request);
  const payload = asRecord(body?.json);
  if (!payload) return errorResponse(400, 'bad_body', 'expected a JSON object');

  const clientRef = boundedString(payload, 'client_ref');
  const providerMessageId = boundedString(payload, 'provider_message_id');
  const conversationId = boundedString(payload, 'conversation_id');
  const sentAtRaw = boundedString(payload, 'sent_at');
  if (!clientRef || !providerMessageId || !conversationId || !sentAtRaw) {
    return errorResponse(
      400,
      'bad_body',
      'client_ref, provider_message_id, conversation_id and sent_at are required, as strings of at most 256 characters',
    );
  }
  // A non-ISO timestamp makes Date.parse return NaN, and toISOString on that throws, which would
  // surface as a 500 after the request was already authenticated.
  const sentAt = Date.parse(sentAtRaw);
  if (!Number.isFinite(sentAt)) {
    return errorResponse(400, 'bad_sent_at', 'sent_at must be an ISO 8601 timestamp');
  }
  // The kind names the stored event, and the inbound path stores 'message' for a message. Any
  // other value here would make a pushed row look like something else to every reader.
  const kind = pickString(payload, 'kind') ?? 'message';
  if (kind !== 'message') {
    return errorResponse(400, 'bad_kind', 'only message events can be pushed');
  }
  const keyVersion = asNumber(payload.key_version);
  if (keyVersion === null || keyVersion < 1) {
    return errorResponse(400, 'bad_key_version', 'key_version must be a positive integer');
  }
  // A version the account does not have would be unreadable for every other device.
  if (!(await findAccountKey(env.DB, accountId, Math.trunc(keyVersion)))) {
    return errorResponse(400, 'unknown_key_version', 'the account has no such key version');
  }

  const rawEnvelope = asRecord(payload.envelope);
  if (!rawEnvelope) {
    return errorResponse(400, 'bad_envelope', 'envelope must be an object');
  }
  let envelope;
  try {
    envelope = parseEnvelope(rawEnvelope as unknown as SealedEnvelope);
  } catch (error) {
    return errorResponse(400, 'bad_envelope', String(error));
  }

  // Who is sending, and in answer to what. A phone sending by hand is the default; an agent node
  // says so explicitly, because the rules differ: an agent may not talk over a human.
  const origin = pickString(payload, 'origin') ?? 'human';
  if (origin !== 'human' && origin !== 'agent') {
    return errorResponse(400, 'bad_origin', "origin must be 'human' or 'agent'");
  }
  const replyToSeqRaw = asNumber(payload.reply_to_seq);
  const replyToSeq =
    replyToSeqRaw === null ? null : Math.trunc(replyToSeqRaw);

  if (origin === 'agent') {
    if (replyToSeq === null || replyToSeq < 1) {
      return errorResponse(400, 'missing_reply_to', 'an agent send must name the message it answers');
    }
    const leaseId = boundedString(payload, 'lease_id');
    if (!leaseId) {
      return errorResponse(400, 'missing_lease_id', 'an agent send must carry the lease it holds');
    }
    const lease = await findLease(env.DB, accountId, replyToSeq);
    if (
      !lease ||
      lease.lease_id !== leaseId ||
      lease.holder_device_id !== auth.device.id ||
      lease.expires_at <= new Date().toISOString()
    ) {
      // Expired, released, or taken over while the draft was being written. Either way this device
      // no longer owns the work, so its reply must not reach the customer.
      return jsonResponse({ error: 'lease_lost', message: 'this device no longer holds the lease' }, 409);
    }
    const answered = await findReply(env.DB, accountId, replyToSeq);
    if (answered) {
      return jsonResponse(
        {
          error: 'already_answered',
          message: 'this message has already been answered',
          answered_by: answered.answered_by,
        },
        409,
      );
    }
  }

  const now = Date.now();
  const ttlHours = messageTtlHours(env);
  // Expiry runs from whichever is later: a device that was offline for longer than the TTL must
  // not upload a message that is already expired.
  const expiresAt = new Date(Math.max(sentAt, now) + ttlHours * 3600 * 1000).toISOString();
  // Claim the reply slot before the message is appended, so a race between two agent devices loses
  // before it writes anything. The constraint, not a check in application code, is what decides.
  let replyClaimed = false;
  if (replyToSeq !== null) {
    replyClaimed = await recordReply(env.DB, {
      account_id: accountId,
      reply_to_seq: replyToSeq,
      answered_by: origin,
      device_id: auth.device.id,
      outbound_seq: 0,
      lease_id: origin === 'agent' ? boundedString(payload, 'lease_id') : null,
      answered_at: new Date(now).toISOString(),
    });
    if (!replyClaimed && origin === 'agent') {
      return jsonResponse(
        { error: 'already_answered', message: 'this message has already been answered' },
        409,
      );
    }
  }

  const seq = await appendMessage(env.DB, {
    account_id: accountId,
    kind,
    // The same key the inbound echo of this message produces, so the echo is a duplicate rather
    // than a second row for one message. A retried push carries the same provider id, so it is
    // still idempotent without a separate client reference key.
    dedupe_key: `msg:${providerMessageId}`,
    provider_message_id: providerMessageId,
    conversation_id: conversationId,
    direction: 'outbound',
    key_version: Math.trunc(keyVersion),
    envelope: JSON.stringify(envelope),
    received_at: new Date(now).toISOString(),
    expires_at: expiresAt,
  });

  if (replyClaimed && seq > 0) {
    await setReplyOutbound(env.DB, accountId, replyToSeq!, seq);
  }
  // A person answering by hand leaves nothing to approve: the draft on their screen is superseded,
  // so it cannot sit there looking actionable after the customer already has an answer.
  if (origin === 'human' && replyToSeq !== null) {
    await supersedePendingDrafts(env.DB, accountId, replyToSeq);
  }
  // If this send came from an approved draft, that draft is now sent rather than pending. The
  // status is what stops the person being asked to approve it again.
  const draftId = boundedString(payload, 'draft_id');
  if (draftId) {
    await markDraftSent(env.DB, accountId, draftId);
  }

  return jsonResponse({ seq, duplicate: seq === 0, client_ref: clientRef });
}

/**
 * Read the sequence out of an opaque cursor.
 *
 * The cursor is the Rust client's base64url JSON, but the relay only needs the number, so
 * anything unparsable falls back to the stored device cursor instead of failing a sync.
 */
export function decodeCursor(
  cursor: string | null,
): { seq: number; accountId: string | null } | null {
  if (!cursor) return null;
  try {
    const text = new TextDecoder().decode(fromBase64Url(cursor));
    const parsed = asRecord(JSON.parse(text) as unknown);
    const seq = asNumber(parsed?.seq);
    if (seq === null || seq < 0) return null;
    const accountId = pickString(parsed, 'account_id');
    return { seq: Math.trunc(seq), accountId: accountId ?? null };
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
