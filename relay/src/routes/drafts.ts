/**
 * Drafts: replies an agent proposed and a person has not approved yet.
 *
 * A draft is not a message. It has its own table, its own endpoint and its own cursor, because it is
 * agent state with a lifetime: it can be superseded, it can expire, and it must never be mistaken
 * for something the customer already received.
 *
 * One pending draft per inbound message, enforced by a partial unique index rather than by a check
 * in this file. A newer draft supersedes the older one, so the person is never asked to choose
 * between two drafts of the same answer.
 */

import type { Env } from '../env.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { asNumber, asRecord, pickString } from '../json.js';
import { authenticate, isAuthorized } from '../auth.js';
import { LIMITS, enforce } from '../ratelimit.js';
import { findDraft, findMessage, insertDraft, listDrafts, type DraftRow } from '../store.js';

/** How long a draft stays usable when the client does not say. */
export const DEFAULT_DRAFT_TTL_SECONDS = 900;
/** The most drafts one pull returns. */
export const MAX_DRAFT_PAGE = 200;

const REPLY_KINDS = ['text', 'media', 'template'];

function bounded(record: Record<string, unknown>, key: string, max = 256): string | null {
  const value = pickString(record, key);
  if (value === null) return null;
  const trimmed = value.trim();
  return trimmed.length > 0 && trimmed.length <= max ? trimmed : null;
}

/** Store a draft an agent produced. */
export async function createDraftRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }
  const limited = await enforce(env, 'drafts', accountId, LIMITS.outboundAccount);
  if (limited) return limited;

  const raw = await readBody(request);
  const payload = asRecord(raw?.json);
  if (!payload) return errorResponse(400, 'bad_body', 'expected a JSON object');

  const replyToSeq = asNumber(payload.reply_to_seq);
  if (replyToSeq === null || !Number.isInteger(replyToSeq) || replyToSeq < 1) {
    return errorResponse(400, 'bad_reply_to', 'reply_to_seq must be a positive integer');
  }
  // A draft against a message that is not on this account is work that can never be sent.
  if (!(await findMessage(env.DB, accountId, replyToSeq))) {
    return errorResponse(404, 'unknown_message', 'no such message on this account');
  }

  const replyKind = pickString(payload, 'reply_kind') ?? 'text';
  if (!REPLY_KINDS.includes(replyKind)) {
    return errorResponse(400, 'bad_reply_kind', `reply_kind must be one of ${REPLY_KINDS.join(', ')}`);
  }
  // The reply itself arrives sealed. The relay never sees the words: it stores the envelope and
  // hands it back to a device that holds the account key, which is the same rule messages follow.
  const envelope = asRecord(payload.envelope);
  const envelopeOk =
    envelope !== null &&
    typeof envelope.ciphertext === 'string' &&
    typeof envelope.nonce === 'string' &&
    Number.isInteger(envelope.key_version);
  if (!envelopeOk) {
    return errorResponse(400, 'bad_envelope', 'envelope must carry nonce, ciphertext and key_version');
  }
  const keyVersion = Math.trunc(Number(envelope!.key_version));
  const modelId = bounded(payload, 'model_id');
  const modelSha = bounded(payload, 'model_sha256', 128);
  const promptVersion = bounded(payload, 'prompt_version', 64);
  const kbVersion = bounded(payload, 'kb_version', 64);
  if (!modelId || !modelSha || !promptVersion || !kbVersion) {
    return errorResponse(
      400,
      'bad_body',
      'model_id, model_sha256, prompt_version and kb_version are required',
    );
  }

  const now = new Date();
  const ttlSeconds = Math.min(
    Math.max(60, Math.trunc(asNumber(payload.ttl_seconds) ?? DEFAULT_DRAFT_TTL_SECONDS)),
    7 * 24 * 3600,
  );
  const draft: DraftRow = {
    id: bounded(payload, 'id') ?? crypto.randomUUID(),
    account_id: accountId,
    reply_to_seq: replyToSeq,
    status: 'pending_approval',
    reply_kind: replyKind,
    // The column stays for the migration's sake and is written empty: nothing readable is stored.
    body: '',
    envelope: JSON.stringify(envelope),
    key_version: keyVersion,
    model_id: modelId,
    model_sha256: modelSha,
    prompt_version: promptVersion,
    kb_version: kbVersion,
    generated_at: bounded(payload, 'generated_at') ?? now.toISOString(),
    expires_at: new Date(now.getTime() + ttlSeconds * 1000).toISOString(),
    created_at: now.toISOString(),
  };

  const stored = await insertDraft(env.DB, draft);
  const current = await findDraft(env.DB, accountId, draft.id);
  return jsonResponse(
    {
      id: draft.id,
      reply_to_seq: draft.reply_to_seq,
      status: current?.status ?? draft.status,
      reply_kind: draft.reply_kind,
      expires_at: draft.expires_at,
      // False means this id was already stored: a retry, not a failure.
      created: stored,
    },
    200,
  );
}

/** Pull drafts after a cursor. */
export async function listDraftsRoute(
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
  const after = url.searchParams.get('cursor') ?? '';
  const requested = asNumber(url.searchParams.get('limit')) ?? 100;
  const limit = Math.min(Math.max(Math.trunc(requested), 1), MAX_DRAFT_PAGE);

  const rows = await listDrafts(env.DB, accountId, after, limit);
  const cursor = rows.length > 0 ? rows[rows.length - 1]!.created_at : after;
  return jsonResponse({
    drafts: rows.map((row) => ({
      id: row.id,
      reply_to_seq: row.reply_to_seq,
      status: row.status,
      reply_kind: row.reply_kind,
      envelope: JSON.parse(row.envelope ?? '{}'),
      key_version: row.key_version,
      model_id: row.model_id,
      model_sha256: row.model_sha256,
      prompt_version: row.prompt_version,
      kb_version: row.kb_version,
      generated_at: row.generated_at,
      expires_at: row.expires_at,
    })),
    cursor,
  });
}
