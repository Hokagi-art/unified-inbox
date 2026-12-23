import test from 'node:test';
import assert from 'node:assert/strict';

import { enforce, MAX_PAIRING_ATTEMPTS } from '../dist/ratelimit.js';
import { bearer, bootstrapAccount, call, callJson, makeEnv } from './helpers.mjs';

/** A caller from one address. */
function fromIp(last) {
  return { 'cf-connecting-ip': `203.0.113.${last}` };
}

async function bootstrap(env, externalId, ip) {
  return call(env, '/v1/accounts', {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-bootstrap-token': env.BOOTSTRAP_TOKEN,
      ...fromIp(ip),
    },
    body: JSON.stringify({ channel: 'telegram', external_id: externalId }),
  });
}

async function createTicket(env, bootstrapBody) {
  const response = await callJson(env, `/v1/accounts/${bootstrapBody.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrapBody.device_token) },
    body: '{}',
  });
  assert.equal(response.status, 200);
  return response.body;
}

function claim(env, pairingId, secret, ip) {
  return call(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...fromIp(ip) },
    body: JSON.stringify({ pairing_id: pairingId, pairing_secret: secret, device: { label: 'x' } }),
  });
}

test('the limiter allows the limit and then answers 429 with Retry-After', async () => {
  const env = makeEnv();
  const limit = { limit: 2, windowSeconds: 60 };
  assert.equal(await enforce(env, 'unit', 'someone', limit), null);
  assert.equal(await enforce(env, 'unit', 'someone', limit), null);

  const blocked = await enforce(env, 'unit', 'someone', limit);
  assert.ok(blocked instanceof Response);
  assert.equal(blocked.status, 429);
  const retryAfter = Number(blocked.headers.get('retry-after'));
  assert.ok(retryAfter > 0 && retryAfter <= 60, `retry-after was ${retryAfter}`);
  const body = await blocked.json();
  // Nothing about the internals: a stable code, and no message.
  assert.deepEqual(Object.keys(body).sort(), ['error', 'message']);
  assert.equal(body.error, 'rate_limited');
  assert.equal(body.message, null);

  // A different identity has its own bucket.
  assert.equal(await enforce(env, 'unit', 'someone-else', limit), null);
});

test('account bootstrap is limited per address, and other addresses are unaffected', async () => {
  const env = makeEnv();
  for (let i = 0; i < 10; i += 1) {
    const response = await bootstrap(env, `bot-${i}`, 10);
    assert.equal(response.status, 200);
  }
  const blocked = await bootstrap(env, 'bot-11', 10);
  assert.equal(blocked.status, 429);
  assert.equal((await blocked.json()).error, 'rate_limited');
  assert.ok(Number(blocked.headers.get('retry-after')) > 0);

  const other = await bootstrap(env, 'bot-12', 11);
  assert.equal(other.status, 200);
});

test('a pairing ticket burns after the attempt cap and stops working', async () => {
  const env = makeEnv();
  const account = await bootstrapAccount(env, { externalId: 'bot-burn' });
  const ticket = await createTicket(env, account);

  for (let i = 0; i < MAX_PAIRING_ATTEMPTS; i += 1) {
    const wrong = await claim(env, ticket.pairing_id, 'not-the-secret', 20);
    assert.equal(wrong.status, 401);
    assert.equal((await wrong.json()).error, 'bad_pairing_secret');
  }

  // The right secret no longer helps: the ticket is burned.
  const right = await claim(env, ticket.pairing_id, ticket.pairing_secret, 20);
  assert.equal(right.status, 401);
  assert.equal((await right.json()).error, 'pairing_unusable');
});

test('one wrong secret does not burn a ticket', async () => {
  const env = makeEnv();
  const account = await bootstrapAccount(env, { externalId: 'bot-typo' });
  const ticket = await createTicket(env, account);

  const wrong = await claim(env, ticket.pairing_id, 'not-the-secret', 21);
  assert.equal(wrong.status, 401);

  const right = await claim(env, ticket.pairing_id, ticket.pairing_secret, 21);
  assert.equal(right.status, 200);
});

test('pairing claims are limited per account across addresses', async () => {
  const env = makeEnv();
  const account = await bootstrapAccount(env, { externalId: 'bot-claim' });
  const ticket = await createTicket(env, account);

  // Ten attempts from ten different addresses spend the account bucket (the per address limit is
  // ten minutes, the account limit is ten per ten minutes).
  for (let i = 0; i < 10; i += 1) {
    const attempt = await claim(env, ticket.pairing_id, 'not-the-secret', 30 + i);
    assert.equal(attempt.status, 401, `attempt ${i} from its own address should reach the secret check`);
  }
  const blocked = await claim(env, ticket.pairing_id, 'not-the-secret', 60);
  assert.equal(blocked.status, 429);
});

test('key fetches are limited per account', async () => {
  const env = makeEnv();
  const account = await bootstrapAccount(env, { externalId: 'bot-keys' });
  for (let i = 0; i < 60; i += 1) {
    const response = await call(env, `/v1/accounts/${account.account.id}/keys`, {
      method: 'GET',
      headers: bearer(account.device_token),
    });
    assert.equal(response.status, 200, `fetch ${i} should be allowed`);
  }
  const blocked = await call(env, `/v1/accounts/${account.account.id}/keys`, {
    method: 'GET',
    headers: bearer(account.device_token),
  });
  assert.equal(blocked.status, 429);
});
