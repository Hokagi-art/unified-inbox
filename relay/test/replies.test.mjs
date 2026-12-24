import test from 'node:test';
import assert from 'node:assert/strict';

import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows, whatsappPayload } from './helpers.mjs';

async function paired(env, externalId) {
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId });
  const ticket = await callJson(env, `/v1/accounts/${first.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(first.device_token) },
    body: JSON.stringify({ ttl_seconds: 300 }),
  });
  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Tablet', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 200);
  return { first, second: claim.body };
}

/** An inbound message to answer, and the seq it landed on. */
async function inbound(env, externalId) {
  await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: externalId, id: `wamid.${externalId}` }));
  return rows(env, 'SELECT seq FROM messages ORDER BY seq DESC LIMIT 1')[0].seq;
}

/** A minimal outbound body: the relay only inspects what it stores. */
function outboundBody(seq, overrides = {}) {
  return {
    client_ref: `ref-${Math.random().toString(36).slice(2)}`,
    provider_message_id: `wamid.out.${Math.random().toString(36).slice(2)}`,
    conversation_id: 'conv-1',
    sent_at: new Date().toISOString(),
    key_version: 1,
    envelope: {
      v: 1,
      alg: 'aes256_gcm',
      key_version: 1,
      nonce: Buffer.from(Array(12).fill(7)).toString('base64url'),
      ciphertext: Buffer.from(Array(24).fill(9)).toString('base64url'),
    },
    reply_to_seq: seq,
    ...overrides,
  };
}

async function leaseFor(env, account, seq, device) {
  const lease = await callJson(env, `/v1/accounts/${account.id}/messages/${seq}/lease`, {
    method: 'POST',
    headers: bearer(device.device_token),
  });
  assert.equal(lease.status, 200);
  return lease.body.lease_id;
}

test('an agent may answer once, and a second attempt is refused', async () => {
  const env = makeEnv();
  const { first } = await paired(env, 'pn-reply-once');
  const seq = await inbound(env, 'pn-reply-once');
  const leaseId = await leaseFor(env, first.account, seq, first);

  const sent = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq, { origin: 'agent', lease_id: leaseId })),
  });
  assert.equal(sent.status, 200);

  const again = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq, { origin: 'agent', lease_id: leaseId })),
  });
  assert.equal(again.status, 409);
  assert.equal(again.body.error, 'already_answered');

  // One outbound row, not two: the constraint refused before anything was appended.
  const outbound = rows(env, "SELECT * FROM messages WHERE direction = 'outbound'");
  assert.equal(outbound.length, 1);
  assert.equal(rows(env, 'SELECT * FROM replies').length, 1);
});

test('a human answering first blocks the agent, and the human is never blocked', async () => {
  const env = makeEnv();
  const { first } = await paired(env, 'pn-reply-human');
  const seq = await inbound(env, 'pn-reply-human');
  const leaseId = await leaseFor(env, first.account, seq, first);

  // Ahmed answers by hand from the phone: no origin field, which means human.
  const human = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq)),
  });
  assert.equal(human.status, 200);

  const agent = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq, { origin: 'agent', lease_id: leaseId })),
  });
  assert.equal(agent.status, 409);
  assert.equal(agent.body.error, 'already_answered');

  // And a second human message is still allowed: a person may always type.
  const humanAgain = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq)),
  });
  assert.equal(humanAgain.status, 200);
  assert.equal(rows(env, 'SELECT * FROM replies')[0].answered_by, 'human');
});

test('an agent send whose lease has expired is refused', async () => {
  const env = makeEnv();
  const { first } = await paired(env, 'pn-reply-stale');
  const seq = await inbound(env, 'pn-reply-stale');
  const leaseId = await leaseFor(env, first.account, seq, first);

  env.DB.prepare('UPDATE leases SET expires_at = ?').bind('2000-01-01T00:00:00.000Z').run();

  const stale = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq, { origin: 'agent', lease_id: leaseId })),
  });
  assert.equal(stale.status, 409);
  assert.equal(stale.body.error, 'lease_lost');
  assert.equal(rows(env, "SELECT * FROM messages WHERE direction = 'outbound'").length, 0);
});

test('an agent send without a lease or a reply target is refused', async () => {
  const env = makeEnv();
  const { first } = await paired(env, 'pn-reply-nolease');
  const seq = await inbound(env, 'pn-reply-nolease');

  const noLease = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq, { origin: 'agent' })),
  });
  assert.equal(noLease.status, 400);
  assert.equal(noLease.body.error, 'missing_lease_id');

  const noTarget = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq, { origin: 'agent', reply_to_seq: undefined })),
  });
  assert.equal(noTarget.status, 400);
  assert.equal(noTarget.body.error, 'missing_reply_to');
});

test('a human send without a reply target still works, as it always did', async () => {
  const env = makeEnv();
  const { first } = await paired(env, 'pn-reply-plain');
  await inbound(env, 'pn-reply-plain');

  const sent = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(1, { reply_to_seq: undefined })),
  });
  assert.equal(sent.status, 200);
  assert.equal(rows(env, 'SELECT * FROM replies').length, 0);
});

test('a human answer supersedes the pending draft for that message', async () => {
  const env = makeEnv();
  const { first } = await paired(env, 'pn-reply-supersede');
  const seq = await inbound(env, 'pn-reply-supersede');

  const draft = await callJson(env, `/v1/accounts/${first.account.id}/drafts`, {
    method: 'POST',
    headers: bearer(first.device_token),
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
      model_sha256: 'b'.repeat(64),
      prompt_version: 'draft-v1',
      kb_version: 'kb-1',
    }),
  });
  assert.equal(draft.status, 200);

  const human = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify(outboundBody(seq)),
  });
  assert.equal(human.status, 200);

  const stored = rows(env, 'SELECT status FROM drafts')[0];
  assert.equal(stored.status, 'superseded');
});
