import test from 'node:test';
import assert from 'node:assert/strict';

import { fromBase64Url, utf8 } from '../dist/bytes.js';
import {
  DEVICE_KEY_WRAP_INFO,
  PAIRING_WRAP_INFO,
  deviceContext,
  pairingContext,
  unwrapSecret,
} from '../dist/envelope.js';
import { bearer, bootstrapAccount, callJson, makeEnv } from './helpers.mjs';

async function accountKeyOf(bootstrap) {
  return unwrapSecret({
    secret: utf8(bootstrap.device_token),
    salt: bootstrap.account.id,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(bootstrap.account.id, bootstrap.device_id),
    envelope: bootstrap.sealed_key,
  });
}

async function createTicket(env, bootstrap, ttlSeconds = 300) {
  return callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ ttl_seconds: ttlSeconds }),
  });
}

test('creating a ticket needs an authenticated device of that account', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);

  const anonymous = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    body: '{}',
  });
  assert.equal(anonymous.status, 401);

  const other = await bootstrapAccount(env, { externalId: 'bot-2', label: 'Other' });
  const wrongAccount = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: bearer(other.device_token),
    body: '{}',
  });
  assert.equal(wrongAccount.status, 403);
});

test('a ticket is claimed once and the sealed key opens with the pairing secret', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);
  const ticket = await createTicket(env, bootstrap);
  assert.equal(ticket.status, 200);
  assert.ok(ticket.body.pairing_secret.length > 20);

  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Pixel 8', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 200);
  assert.equal(claim.body.key_version, 1);
  assert.ok(claim.body.device_token.length > 20);
  // The QR payload carries ids only, so the claim has to say which account was joined.
  assert.equal(claim.body.account.channel, 'telegram');
  assert.equal(claim.body.account.external_id, 'bot-1');
  assert.equal(claim.body.account.id, bootstrap.account.id);
  assert.notEqual(claim.body.device_id, bootstrap.device_id);

  const unwrapped = await unwrapSecret({
    // The KDF input is the decoded 32 byte secret, matching the Rust client.
    secret: fromBase64Url(ticket.body.pairing_secret),
    salt: ticket.body.pairing_id,
    info: PAIRING_WRAP_INFO,
    context: pairingContext(ticket.body.pairing_id, 'Pixel 8'),
    envelope: claim.body.sealed_key,
  });
  const expected = await accountKeyOf(bootstrap);
  assert.deepEqual([...unwrapped], [...expected]);

  const second = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Pixel 8', platform: 'android' },
    }),
  });
  assert.equal(second.status, 409);
});

test('the wrong secret is refused and the ticket stays usable', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);
  const ticket = await createTicket(env, bootstrap);

  const wrong = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: 'not-the-secret',
      device: { label: 'Pixel 8', platform: 'android' },
    }),
  });
  assert.equal(wrong.status, 401);

  const right = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Pixel 8', platform: 'android' },
    }),
  });
  assert.equal(right.status, 200);
});

test('an expired ticket is refused', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);
  const ticket = await createTicket(env, bootstrap, 60);

  env.DB.raw
    .prepare('UPDATE pairings SET expires_at = ?2 WHERE id = ?1')
    .run(ticket.body.pairing_id, new Date(Date.now() - 1000).toISOString());

  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Pixel 8', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 410);
});

test('an unknown pairing id is a 404', async () => {
  const env = makeEnv();
  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: 'nope',
      pairing_secret: 'nope',
      device: { label: 'x', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 404);
});

test('a PC can join with the six characters instead of the QR payload', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-code-claim' });
  const ticket = await callJson(env, `/v1/accounts/${first.account.id}/pairing`, {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify({ ttl_seconds: 300 }),
  });
  assert.equal(ticket.status, 200);
  assert.equal(typeof ticket.body.code, 'string');
  assert.equal(ticket.body.code.length, 6);
  // No look-alike characters: a person reads this off a screen and types it.
  assert.doesNotMatch(ticket.body.code, /[IO01]/);

  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      code: ticket.body.code,
      device: { label: 'Studio PC', platform: 'desktop' },
    }),
  });
  assert.equal(claim.status, 200);
  assert.equal(claim.body.pairing_id, ticket.body.pairing_id, 'the salt the key was sealed with');
  assert.ok(claim.body.device_token.length > 20);

  // Single use: the same code cannot join a second machine.
  const again = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code: ticket.body.code, device: { label: 'other', platform: 'linux' } }),
  });
  assert.equal(again.status, 409);
});

test('an unknown code claims nothing', async () => {
  const env = makeEnv();
  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code: 'ZZZZZZ', device: { label: 'x', platform: 'linux' } }),
  });
  assert.equal(claim.status, 404);
});
