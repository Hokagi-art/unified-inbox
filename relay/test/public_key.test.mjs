/**
 * Publishing a device's public key: the route that flips an account to the sealed format.
 *
 * The account must not flip while any active device is still without a key, so the cases here are
 * the ones that decide that: a second device holding the flip back, a revoked device not doing so,
 * and a bad key being refused before anything is written.
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import { toBase64Url } from '../dist/bytes.js';
import { bearer, bootstrapAccount, callJson, makeEnv, rows } from './helpers.mjs';

/** A 32 byte public key, in the base64url form the route accepts. */
function key(fill) {
  return toBase64Url(new Uint8Array(32).fill(fill));
}

async function publish(env, bootstrap, publicKey) {
  return callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ public_key: publicKey }),
  });
}

test('the route needs a device token of the account it names', async () => {
  const env = makeEnv();
  const mine = await bootstrapAccount(env);
  const other = await bootstrapAccount(env, { externalId: 'bot-2', label: 'Other' });

  const anonymous = await callJson(env, `/v1/accounts/${mine.account.id}/public-key`, {
    method: 'POST',
    body: JSON.stringify({ public_key: key(1) }),
  });
  assert.equal(anonymous.status, 401);

  const wrongAccount = await callJson(env, `/v1/accounts/${mine.account.id}/public-key`, {
    method: 'POST',
    headers: bearer(other.device_token),
    body: JSON.stringify({ public_key: key(1) }),
  });
  assert.equal(wrongAccount.status, 403);
});

test('a key that is not 32 bytes is refused and nothing is written', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);

  for (const body of [
    {},
    { public_key: '' },
    { public_key: toBase64Url(new Uint8Array(8)) },
    { public_key: toBase64Url(new Uint8Array(33)) },
  ]) {
    const response = await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
      body: JSON.stringify(body),
    });
    assert.equal(response.status, 400, JSON.stringify(body));
  }

  const device = await rows(env, 'SELECT public_key FROM devices WHERE id = ?1', bootstrap.device_id);
  assert.equal(device[0].public_key, null);
});

test('the last device to publish flips the account, and the key lands where ingest reads it', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env);

  // A second device joins, so the account has two active devices and neither has a key yet.
  const ticket = await callJson(env, `/v1/accounts/${first.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(first.device_token) },
    body: '{}',
  });
  assert.equal(ticket.status, 200);
  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Second', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 200);
  const second = { account: first.account, device_token: claim.body.device_token };

  const one = await publish(env, first, key(1));
  assert.equal(one.status, 200);
  assert.equal(one.body.seal_format, 'symmetric-v1', 'one device without a key holds the flip back');
  assert.equal(one.body.devices_missing_public_key, 1);

  const two = await publish(env, second, key(2));
  assert.equal(two.status, 200);
  assert.equal(two.body.seal_format, 'sealed-v1');
  assert.equal(two.body.devices_missing_public_key, 0);

  // Ingest reads the key it seals to from the account's key row, so it has to be there too.
  const keys = await rows(
    env,
    'SELECT public_key FROM account_keys WHERE account_id = ?1',
    first.account.id,
  );
  assert.equal(keys.length, 1);
  assert.equal(keys[0].public_key, key(2));

  const stored = await rows(env, 'SELECT seal_format FROM accounts WHERE id = ?1', first.account.id);
  assert.equal(stored[0].seal_format, 'sealed-v1');
});

test('a device that publishes again keeps its newest key', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);

  assert.equal((await publish(env, bootstrap, key(3))).body.seal_format, 'sealed-v1');
  // A re-install draws a new pair; refusing the new key would leave the device unable to open
  // anything sealed after the change.
  assert.equal((await publish(env, bootstrap, key(4))).body.seal_format, 'sealed-v1');

  const device = await rows(env, 'SELECT public_key FROM devices WHERE id = ?1', bootstrap.device_id);
  assert.equal(device[0].public_key, key(4));
});

test('the route answers only to POST', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);
  const response = await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'GET',
    headers: bearer(bootstrap.device_token),
  });
  assert.equal(response.status, 405);
});

test('a sealed account refuses a key that would strand the device holding the current one', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env);

  // A second device joins while the account is still symmetric, so the relay can draw the ticket.
  const ticket = await callJson(env, `/v1/accounts/${first.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(first.device_token) },
    body: '{}',
  });
  assert.equal(ticket.status, 200);
  const claim = await callJson(env, '/v1/pairing/claim', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      pairing_id: ticket.body.pairing_id,
      pairing_secret: ticket.body.pairing_secret,
      device: { label: 'Second', platform: 'android' },
    }),
  });
  assert.equal(claim.status, 200);
  const second = { account: first.account, device_token: claim.body.device_token };

  // Both publish the same key, which is the honest two-device shape: one pair, carried to the second
  // device in the ticket. The second publish is what flips the account.
  assert.equal((await publish(env, first, key(1))).body.seal_format, 'symmetric-v1');
  assert.equal((await publish(env, second, key(1))).body.seal_format, 'sealed-v1');

  // Now the second device publishes a different key. Recording it would move the account onto a key
  // the first device does not hold, and the first device would stop being able to read what arrives
  // next without anything saying so.
  const refused = await publish(env, second, key(2));
  assert.equal(refused.status, 409);
  assert.equal(refused.body.error, 'device_key_conflict');
  assert.match(String(refused.body.message), /pair it again/i);

  const keys = await rows(
    env,
    'SELECT public_key FROM account_keys WHERE account_id = ?1',
    first.account.id,
  );
  assert.equal(keys[0].public_key, key(1), 'the account key did not move');
  const secondRow = await rows(
    env,
    "SELECT public_key FROM devices WHERE account_id = ?1 AND label = 'Second'",
    first.account.id,
  );
  assert.equal(secondRow[0].public_key, key(1), 'the refused key was not written onto the device');
});
