import test from 'node:test';
import assert from 'node:assert/strict';

import { cursorFor } from '../dist/routes/messages.js';
import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, whatsappPayload } from './helpers.mjs';

async function pairSecondDevice(env, bootstrap) {
  const ticket = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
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
  return claim.body;
}

test('every device of an account sees every message, whichever device received it', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });

  for (const [index, text] of ['one', 'two', 'three'].entries()) {
    const result = await postWebhook(
      env,
      'whatsapp',
      whatsappPayload({ phoneNumberId: 'pn-1', text, id: `wamid.${index}` }),
    );
    assert.equal(result.body.accepted, 1);
  }

  const second = await pairSecondDevice(env, first);

  for (const device of [first, second]) {
    const pull = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
      headers: bearer(device.device_token),
    });
    assert.equal(pull.status, 200);
    assert.equal(pull.body.messages.length, 3);
    assert.equal(pull.body.next_seq, 3);
    assert.equal(pull.body.has_more, false);
    assert.deepEqual(
      pull.body.messages.map((message) => message.seq),
      [1, 2, 3],
    );
  }
});

test('cursors page forward and acknowledge records the position', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  for (const [index, text] of ['one', 'two', 'three'].entries()) {
    await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: 'pn-1', text, id: `wamid.${index}` }));
  }

  const firstPage = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages?limit=2`, {
    headers: bearer(bootstrap.device_token),
  });
  assert.equal(firstPage.body.messages.length, 2);
  assert.equal(firstPage.body.next_seq, 2);
  assert.equal(firstPage.body.has_more, true);

  const cursor = cursorFor(2, bootstrap.account.id);
  const secondPage = await callJson(
    env,
    `/v1/accounts/${bootstrap.account.id}/messages?cursor=${encodeURIComponent(cursor)}`,
    { headers: bearer(bootstrap.device_token) },
  );
  assert.equal(secondPage.body.messages.length, 1);
  assert.equal(secondPage.body.messages[0].seq, 3);

  const ack = await callJson(env, `/v1/accounts/${bootstrap.account.id}/cursor`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ seq: 2 }),
  });
  assert.equal(ack.status, 200);

  const resumed = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    headers: bearer(bootstrap.device_token),
  });
  assert.equal(resumed.body.messages.length, 1);
  assert.equal(resumed.body.messages[0].seq, 3);
});

test('a device cannot read another account', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const second = await bootstrapAccount(env, { externalId: 'bot-1' });

  const result = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    headers: bearer(second.device_token),
  });
  assert.equal(result.status, 403);
});

test('a forged token is refused', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);
  const result = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    headers: bearer('a'.repeat(43)),
  });
  assert.equal(result.status, 401);
});
