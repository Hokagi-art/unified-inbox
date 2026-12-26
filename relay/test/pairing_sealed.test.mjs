/**
 * Pairing an account that is stored sealed.
 *
 * The rule these tests pin down: for a sealed account the relay must never mint the pairing secret,
 * because a secret the relay knows is a secret that lets it wrap the account's key pair itself, and
 * the pair is the only thing making a stored message unreadable to it. The device that holds the
 * pair draws the secret, sends its hash and the wrapped material, and the relay passes both through.
 *
 * The old flow is untouched, which is what the existing pairing tests still prove.
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import { toBase64Url } from '../dist/bytes.js';
import { bearer, bootstrapAccount, callJson, makeEnv, rows } from './helpers.mjs';

/** A 32 byte public key in the form the route takes. */
const PUBLIC_KEY = toBase64Url(new Uint8Array(32).fill(7));
/** A device-drawn pairing secret, and its SHA-256 as the relay stores it. */
const CLIENT_SECRET = toBase64Url(new Uint8Array(32).fill(9));
const CLIENT_BLOB = toBase64Url(new Uint8Array(120).fill(3));

/** A bootstrapped account that has flipped to the sealed format. */
async function sealedAccount(env) {
  const bootstrap = await bootstrapAccount(env);
  const published = await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ public_key: PUBLIC_KEY }),
  });
  assert.equal(published.body.seal_format, 'sealed-v1');
  return bootstrap;
}

/**
 * The hash the relay stores for its own tickets, computed the way a device has to compute it:
 * SHA-256 over the fixed prefix and the secret text, hex.
 */
async function secretHash(secret) {
  const digest = await crypto.subtle.digest(
    'SHA-256',
    new TextEncoder().encode(`unified-inbox/secret-hash/v1${secret}`),
  );
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

test('a sealed account refuses a ticket whose secret the relay would mint', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);

  const refused = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: '{}',
  });
  assert.equal(refused.status, 400);
  assert.equal(refused.body.error, 'client_secret_required');

  // Nothing was written for a refused request.
  const tickets = await rows(env, 'SELECT id FROM pairings WHERE account_id = ?1', bootstrap.account.id);
  assert.equal(tickets.length, 0);
});

test('a client-minted ticket stores only the hash and the wrapped key, and returns no secret', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);

  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });
  assert.equal(created.status, 200);
  assert.equal(created.body.pairing_secret, undefined, 'the relay must not hand back a secret');
  assert.equal(created.body.code, undefined, 'a client-minted ticket carries no short code');
  assert.equal(created.body.client_minted, true);

  const stored = await rows(
    env,
    'SELECT secret_hash, key_blob, code FROM pairings WHERE id = ?1',
    created.body.pairing_id,
  );
  assert.equal(stored[0].key_blob, CLIENT_BLOB);
  assert.equal(stored[0].code, null);
  assert.notEqual(stored[0].secret_hash, CLIENT_SECRET, 'the raw secret must never be stored');
});

test('the claiming device gets the wrapped key back, and the relay never opens it', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });

  const claimed = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: created.body.pairing_id,
      pairing_secret: CLIENT_SECRET,
      device: { label: 'Second', platform: 'android' },
    }),
  });
  assert.equal(claimed.status, 200);
  assert.equal(claimed.body.key_blob, CLIENT_BLOB, 'the blob comes back exactly as it went in');
  assert.equal(claimed.body.sealed_key, undefined, 'the relay sealed nothing for this ticket');
  assert.equal(claimed.body.account.id, bootstrap.account.id);
  assert.ok(claimed.body.device_token.length > 20);
});

test('a wrong secret is refused and the wrapped key is not handed out', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });

  const wrong = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: created.body.pairing_id,
      pairing_secret: toBase64Url(new Uint8Array(32).fill(4)),
      device: { label: 'Wrong', platform: 'android' },
    }),
  });
  assert.equal(wrong.status, 401);
  assert.equal(wrong.body.key_blob, undefined);

  // The ticket survives a wrong guess, so the right secret still works afterwards.
  const right = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: created.body.pairing_id,
      pairing_secret: CLIENT_SECRET,
      device: { label: 'Second', platform: 'android' },
    }),
  });
  assert.equal(right.status, 200);
});

test('a client-minted ticket cannot be claimed with a typed code', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });
  assert.equal(created.body.code, undefined);

  const byCode = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code: 'ABCDEF', device: { label: 'Typed', platform: 'desktop' } }),
  });
  assert.equal(byCode.status, 404, 'no code exists, so the typing path finds nothing');
});

test('a hash that is not a SHA-256 is refused, and a ticket without a blob is refused', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);

  const shortHash = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ secret_hash: 'not-a-hash', key_blob: CLIENT_BLOB }),
  });
  assert.equal(shortHash.status, 400);
  assert.equal(shortHash.body.error, 'bad_secret_hash');

  const noBlob = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ secret_hash: await secretHash(CLIENT_SECRET) }),
  });
  assert.equal(noBlob.status, 400);
  assert.equal(noBlob.body.error, 'missing_key_blob');
});

test('an unsealed account keeps the old flow, with a secret and a code from the relay', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);

  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: '{}',
  });
  assert.equal(created.status, 200);
  assert.ok(created.body.pairing_secret.length > 20);
  assert.ok(created.body.code.length === 6);

  const stored = await rows(
    env,
    'SELECT key_blob FROM pairings WHERE id = ?1',
    created.body.pairing_id,
  );
  assert.equal(stored[0].key_blob, null);
});

test('the wrapped key is gone once the ticket is claimed', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });

  const claimed = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: created.body.pairing_id,
      pairing_secret: CLIENT_SECRET,
      device: { label: 'Second', platform: 'android' },
    }),
  });
  assert.equal(claimed.status, 200);

  // Single use, both halves: the ticket cannot be claimed twice and the key material is not left
  // behind in the row.
  const stored = await rows(
    env,
    'SELECT key_blob, claimed_at FROM pairings WHERE id = ?1',
    created.body.pairing_id,
  );
  assert.equal(stored[0].key_blob, null);

  const again = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: created.body.pairing_id,
      pairing_secret: CLIENT_SECRET,
      device: { label: 'Third', platform: 'android' },
    }),
  });
  assert.equal(again.status, 409);
});

test('a reset burns the tickets the old pair minted', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });

  const { resetSealFormat } = await import('../dist/sealing.js');
  await resetSealFormat(env.DB, bootstrap.account.id);

  const stored = await rows(
    env,
    'SELECT key_blob, burned_at FROM pairings WHERE id = ?1',
    created.body.pairing_id,
  );
  assert.equal(stored[0].key_blob, null);
  assert.notEqual(stored[0].burned_at, null);

  const refused = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: created.body.pairing_id,
      pairing_secret: CLIENT_SECRET,
      device: { label: 'Second', platform: 'android' },
    }),
  });
  assert.equal(refused.status, 401);
  assert.equal(refused.body.error, 'pairing_unusable');
});

test('a client-minted ticket never outlives ten minutes', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const created = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      ttl_seconds: 3600,
      secret_hash: await secretHash(CLIENT_SECRET),
      key_blob: CLIENT_BLOB,
    }),
  });
  assert.equal(created.status, 200);

  const stored = await rows(env, 'SELECT created_at, expires_at FROM pairings WHERE id = ?1', created.body.pairing_id);
  const lived = Date.parse(stored[0].expires_at) - Date.parse(stored[0].created_at);
  assert.ok(lived <= 600_000, `a client-minted ticket lived ${lived} ms`);
  // The old flow keeps its own ceiling, which is an hour: an unsealed ticket carries only a key the
  // relay already holds, so its window is a comfort setting rather than a security one.
  const other = await bootstrapAccount(env, { externalId: 'bot-2', label: 'Other' });
  const relayMinted = await callJson(env, `/v1/accounts/${other.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(other.device_token) },
    body: JSON.stringify({ ttl_seconds: 3600 }),
  });
  assert.equal(relayMinted.status, 200);
});

test('a duplicate ticket id is refused rather than overwriting another ticket', async () => {
  const env = makeEnv();
  const bootstrap = await sealedAccount(env);
  const id = '3f7c1a2b-4d5e-4f60-8a9b-0c1d2e3f4a5b';
  const body = JSON.stringify({
    pairing_id: id,
    secret_hash: await secretHash(CLIENT_SECRET),
    key_blob: CLIENT_BLOB,
  });
  const first = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body,
  });
  assert.equal(first.status, 200);
  assert.equal(first.body.pairing_id, id);

  const second = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body,
  });
  assert.equal(second.status, 409);
  assert.equal(second.body.error, 'pairing_id_taken');
});

test('a ticket minted before the account was sealed cannot add a device after it', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);

  // The ticket is drawn while the account is still symmetric: the relay draws the secret, and the
  // ticket carries only the message key, not the account pair.
  const ticket = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: '{}',
  });
  assert.equal(ticket.status, 200);

  // Then the account flips to the sealed format.
  const published = await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ public_key: PUBLIC_KEY }),
  });
  assert.equal(published.body.seal_format, 'sealed-v1');

  // A device claiming that ticket now would draw a pair of its own, publish it, and move the account
  // onto a key the first device does not hold.
  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Late', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 409);
  assert.equal(claim.body.error, 'pairing_needs_key');
  assert.match(String(claim.body.message), /account key/);

  // Nothing was created for the refused claim, and the ticket was not spent.
  const devices = await rows(
    env,
    'SELECT id FROM devices WHERE account_id = ?1',
    bootstrap.account.id,
  );
  assert.equal(devices.length, 1);
  const tickets = await rows(
    env,
    'SELECT claimed_at FROM pairings WHERE id = ?1',
    ticket.body.pairing_id,
  );
  assert.equal(tickets[0].claimed_at, null);
});
