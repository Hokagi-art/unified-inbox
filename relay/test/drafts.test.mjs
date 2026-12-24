import test from 'node:test';
import assert from 'node:assert/strict';

import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows, whatsappPayload } from './helpers.mjs';

async function account(env, externalId) {
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId });
  await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: externalId, id: `wamid.${externalId}` }));
  const seq = rows(env, 'SELECT seq FROM messages ORDER BY seq DESC LIMIT 1')[0].seq;
  return { first, seq };
}

// A sealed reply, as a device would send it. The relay never sees the words.
const SEALED = {
  v: 1,
  alg: 'aes256_gcm',
  key_version: 1,
  nonce: 'AAAAAAAAAAAAAAAA',
  ciphertext: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB',
};

function draftBody(seq, overrides = {}) {
  return {
    reply_to_seq: seq,
    reply_kind: 'text',
    envelope: SEALED,
    model_id: 'qwen2.5-7b-instruct-q4_k_m',
    model_sha256: 'a'.repeat(64),
    prompt_version: 'draft-v1',
    kb_version: 'kb-2026-12-24',
    ...overrides,
  };
}

const draftsUrl = (accountId) => `/v1/accounts/${accountId}/drafts`;

test('a draft is stored with its provenance and pulled back', async () => {
  const env = makeEnv();
  const { first, seq } = await account(env, 'pn-draft-store');

  const created = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(draftBody(seq)),
  });
  assert.equal(created.status, 200);
  assert.equal(created.body.status, 'pending_approval');
  assert.equal(created.body.reply_kind, 'text');

  const pulled = await callJson(env, draftsUrl(first.account.id), { headers: bearer(first.device_token) });
  assert.equal(pulled.status, 200);
  assert.equal(pulled.body.drafts.length, 1);
  const draft = pulled.body.drafts[0];
  assert.equal(draft.model_id, 'qwen2.5-7b-instruct-q4_k_m');
  assert.deepEqual(draft.envelope, SEALED);
  assert.equal(draft.body, undefined, 'the relay must not hand back a readable body');
  assert.equal(draft.model_sha256, 'a'.repeat(64));
  assert.equal(draft.prompt_version, 'draft-v1');
  assert.equal(draft.kb_version, 'kb-2026-12-24');
  assert.ok(draft.expires_at > draft.generated_at);
  assert.ok(pulled.body.cursor.length > 0);
});

test('a retried insert of the same draft is ignored, not an error', async () => {
  const env = makeEnv();
  const { first, seq } = await account(env, 'pn-draft-retry');
  const body = JSON.stringify(draftBody(seq, { id: 'draft-fixed-id' }));

  const firstTry = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body,
  });
  const second = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body,
  });
  assert.equal(firstTry.status, 200);
  assert.equal(firstTry.body.created, true);
  assert.equal(second.status, 200);
  assert.equal(second.body.created, false);
  assert.equal(rows(env, 'SELECT * FROM drafts').length, 1);
});

test('a second draft for the same message supersedes the first, leaving one pending', async () => {
  const env = makeEnv();
  const { first, seq } = await account(env, 'pn-draft-supersede');

  await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(draftBody(seq, { id: 'draft-old' })),
  });
  const newer = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(draftBody(seq, { id: 'draft-new', envelope: { ...SEALED, ciphertext: 'CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC' } })),
  });
  assert.equal(newer.status, 200);

  const pending = rows(env, "SELECT id, status FROM drafts WHERE status = 'pending_approval'");
  assert.equal(pending.length, 1);
  assert.equal(pending[0].id, 'draft-new');
  assert.equal(rows(env, "SELECT * FROM drafts WHERE id = 'draft-old'")[0].status, 'superseded');
});

test('a draft against a message that is not there is refused', async () => {
  const env = makeEnv();
  const { first } = await account(env, 'pn-draft-missing');
  const created = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(draftBody(99)),
  });
  assert.equal(created.status, 404);
  assert.equal(created.body.error, 'unknown_message');
});

test('a draft without provenance or with an unknown kind is refused', async () => {
  const env = makeEnv();
  const { first, seq } = await account(env, 'pn-draft-bad');

  const noModel = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(draftBody(seq, { model_id: '' })),
  });
  assert.equal(noModel.status, 400);

  const badKind = await callJson(env, draftsUrl(first.account.id), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(draftBody(seq, { reply_kind: 'carrier-pigeon' })),
  });
  assert.equal(badKind.status, 400);
  assert.equal(badKind.body.error, 'bad_reply_kind');
});
