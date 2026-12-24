import test from 'node:test';
import assert from 'node:assert/strict';

import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows, whatsappPayload } from './helpers.mjs';

/**
 * One message, all the way through: an inbound arrives, one device takes the lease, drafts a reply,
 * another device sees the draft, the first device sends it, and the machinery refuses a second
 * answer. This is the test that proves the lease, the reply row and the draft index do not fight
 * each other.
 */
test('claim, draft, approve, send, and no second answer', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-flow' });
  const ticket = await callJson(env, `/v1/accounts/${first.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(first.device_token) },
    body: JSON.stringify({ ttl_seconds: 300 }),
  });
  const claimTicket = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Studio PC', platform: 'linux' },
    }),
  });
  assert.equal(claimTicket.status, 200);
  const second = claimTicket.body;

  await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: 'pn-flow', id: 'wamid.flow' }));
  const seq = rows(env, 'SELECT seq FROM messages ORDER BY seq DESC LIMIT 1')[0].seq;

  // 1. The PC takes the lease on the new message.
  const lease = await callJson(env, `/v1/accounts/${first.account.id}/messages/${seq}/lease`, {
    method: 'POST',
    headers: bearer(second.device_token),
    body: JSON.stringify({ ttl_seconds: 120 }),
  });
  assert.equal(lease.status, 200);

  // 2. The phone asks for the same message and is told who holds it.
  const contended = await callJson(env, `/v1/accounts/${first.account.id}/messages/${seq}/lease`, {
    method: 'POST',
    headers: bearer(first.device_token),
  });
  assert.equal(contended.status, 409);
  assert.equal(contended.body.holder_device_id, second.device_id);

  // 3. The PC posts a draft.
  const draft = await callJson(env, `/v1/accounts/${first.account.id}/drafts`, {
    method: 'POST',
    headers: bearer(second.device_token),
    body: JSON.stringify({
      reply_to_seq: seq,
      reply_kind: 'text',
      envelope: {
        v: 1,
        alg: 'aes256_gcm',
        key_version: 1,
        nonce: 'AAAAAAAAAAAAAAAA',
        ciphertext: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB',
      },
      model_id: 'qwen2.5-7b-instruct-q4_k_m',
      model_sha256: 'c'.repeat(64),
      prompt_version: 'draft-v1',
      kb_version: 'kb-2026-12-24',
    }),
  });
  assert.equal(draft.status, 200);
  const draftId = draft.body.id;

  // 4. The phone sees the draft on its own cursor, with its provenance intact.
  const pulled = await callJson(env, `/v1/accounts/${first.account.id}/drafts`, {
    headers: bearer(first.device_token),
  });
  assert.equal(pulled.status, 200);
  assert.equal(pulled.body.drafts.length, 1);
  assert.equal(pulled.body.drafts[0].id, draftId);
  assert.equal(pulled.body.drafts[0].reply_to_seq, seq);

  // 5. The person approves: the PC sends it, naming the lease and the draft.
  const sent = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(second.device_token),
    body: JSON.stringify({
      client_ref: 'ref-flow',
      provider_message_id: 'wamid.flow.out',
      conversation_id: 'conv-flow',
      sent_at: new Date().toISOString(),
      key_version: 1,
      envelope: {
        v: 1,
        alg: 'aes256_gcm',
        key_version: 1,
        nonce: Buffer.from(Array(12).fill(3)).toString('base64url'),
        ciphertext: Buffer.from(Array(32).fill(4)).toString('base64url'),
      },
      origin: 'agent',
      reply_to_seq: seq,
      lease_id: lease.body.lease_id,
      draft_id: draftId,
    }),
  });
  assert.equal(sent.status, 200);

  // 6. The draft is sent, not pending, and the reply row records the agent as the answerer.
  assert.equal(rows(env, 'SELECT status FROM drafts WHERE id = ?'.replace('?', `'${draftId}'`))[0].status, 'sent');
  const reply = rows(env, 'SELECT * FROM replies')[0];
  assert.equal(reply.answered_by, 'agent');
  assert.equal(reply.reply_to_seq, seq);
  assert.equal(reply.outbound_seq, sent.body.seq);

  // 7. A second agent answer is refused, and the lease can be released cleanly afterwards.
  const secondAnswer = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(second.device_token),
    body: JSON.stringify({
      client_ref: 'ref-flow-2',
      provider_message_id: 'wamid.flow.out2',
      conversation_id: 'conv-flow',
      sent_at: new Date().toISOString(),
      key_version: 1,
      envelope: {
        v: 1,
        alg: 'aes256_gcm',
        key_version: 1,
        nonce: Buffer.from(Array(12).fill(5)).toString('base64url'),
        ciphertext: Buffer.from(Array(32).fill(6)).toString('base64url'),
      },
      origin: 'agent',
      reply_to_seq: seq,
      lease_id: lease.body.lease_id,
    }),
  });
  assert.equal(secondAnswer.status, 409);
  assert.equal(secondAnswer.body.error, 'already_answered');

  const released = await callJson(env, `/v1/accounts/${first.account.id}/messages/${seq}/lease`, {
    method: 'DELETE',
    headers: bearer(second.device_token),
    body: JSON.stringify({ lease_id: lease.body.lease_id }),
  });
  assert.equal(released.status, 200);
  assert.equal(rows(env, 'SELECT * FROM leases').length, 0);
});
