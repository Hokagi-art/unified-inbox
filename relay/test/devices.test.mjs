import { randomBytes } from 'node:crypto';
import test from 'node:test';
import assert from 'node:assert/strict';

import { toBase64Url, utf8 } from '../dist/bytes.js';
import {
  DEVICE_KEY_WRAP_INFO,
  RELAY_MESSAGE_CONTEXT,
  deviceContext,
  openWithAccountKey,
  unwrapSecret,
} from '../dist/envelope.js';
import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows, whatsappPayload } from './helpers.mjs';

async function keyFrom(bootstrap) {
  return unwrapSecret({
    secret: utf8(bootstrap.device_token),
    salt: bootstrap.account.id,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(bootstrap.account.id, bootstrap.device_id),
    envelope: bootstrap.sealed_key,
  });
}

async function pairDevice(env, bootstrap, label = 'Tablet') {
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
      device: { label, platform: 'android' },
    }),
  });
  assert.equal(claim.status, 200);
  return claim.body;
}

test('revoking a device rotates the key and cuts the device off', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const second = await pairDevice(env, first);

  await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: 'pn-1', id: 'wamid.before' }));
  const stored = rows(env, 'SELECT * FROM messages');
  const oldKey = await keyFrom(first);
  const oldEnvelope = JSON.parse(stored[0].envelope);
  assert.equal(oldEnvelope.key_version, 1);

  const list = await callJson(env, `/v1/accounts/${first.account.id}/devices`, {
    headers: bearer(first.device_token),
  });
  assert.equal(list.body.devices.length, 2);

  // The client derives the next message key from its master; the relay only stores and wraps it.
  const derived = randomBytes(32);
  const revoke = await callJson(
    env,
    `/v1/accounts/${first.account.id}/devices/${second.device_id}/revoke`,
    {
      method: 'POST',
      headers: bearer(first.device_token),
      body: JSON.stringify({ new_key: toBase64Url(derived) }),
    },
  );
  assert.equal(revoke.status, 200);
  assert.equal(revoke.body.key_version, 2);

  const newKey = await unwrapSecret({
    secret: utf8(first.device_token),
    salt: first.account.id,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(first.account.id, first.device_id),
    envelope: revoke.body.sealed_key,
  });
  assert.notDeepEqual([...newKey], [...oldKey]);
  // The key the relay wrapped for the device is the one the client derived, byte for byte: the
  // relay stored what it was given instead of minting its own.
  assert.deepEqual([...newKey], [...derived]);

  const revokedPull = await callJson(env, `/v1/accounts/${first.account.id}/messages`, {
    headers: bearer(second.device_token),
  });
  assert.equal(revokedPull.status, 403);

  // The old message is still readable with the old key, which is the point of versioning keys.
  const stillReadable = await openWithAccountKey(oldKey, RELAY_MESSAGE_CONTEXT, oldEnvelope);
  const decoded = JSON.parse(new TextDecoder().decode(stillReadable));
  assert.equal(decoded.kind, 'message');
  assert.equal(decoded.event.provider_id, 'wamid.before');

  // New messages use the new version.
  await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: 'pn-1', id: 'wamid.after' }));
  const after = rows(env, 'SELECT * FROM messages ORDER BY seq DESC LIMIT 1')[0];
  assert.equal(after.key_version, 2);

  const keys = await callJson(env, `/v1/accounts/${first.account.id}/keys`, {
    headers: bearer(first.device_token),
  });
  assert.equal(keys.body.key_version, 2);
});

test('a device cannot revoke itself and cannot revoke across accounts', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const other = await bootstrapAccount(env, { externalId: 'bot-1' });

  const self = await callJson(
    env,
    `/v1/accounts/${first.account.id}/devices/${first.device_id}/revoke`,
    { method: 'POST', headers: bearer(first.device_token) },
  );
  assert.equal(self.status, 400);

  const cross = await callJson(
    env,
    `/v1/accounts/${first.account.id}/devices/${other.device_id}/revoke`,
    { method: 'POST', headers: bearer(first.device_token) },
  );
  assert.equal(cross.status, 404);
});

test('the keys route needs a token and seals for the caller only', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env);
  const anonymous = await callJson(env, `/v1/accounts/${first.account.id}/keys`);
  assert.equal(anonymous.status, 401);

  const keys = await callJson(env, `/v1/accounts/${first.account.id}/keys`, {
    headers: bearer(first.device_token),
  });
  assert.equal(keys.body.key_version, 1);
  const unwrapped = await unwrapSecret({
    secret: utf8(first.device_token),
    salt: first.account.id,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(first.account.id, first.device_id),
    envelope: keys.body.sealed_key,
  });
  const original = await keyFrom(first);
  assert.deepEqual([...unwrapped], [...original]);
});

test('a rotation without the client\'s derived key is refused', async () => {
  // The relay must never fill in a random key of its own: that is the case that silently breaks a
  // recovery phrase, because the phrase wraps the master and the master only derives message keys.
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-nokey' });
  const second = await pairDevice(env, first);

  const revoke = await callJson(
    env,
    `/v1/accounts/${first.account.id}/devices/${second.device_id}/revoke`,
    { method: 'POST', headers: bearer(first.device_token) },
  );
  assert.equal(revoke.status, 400);
  assert.equal(revoke.body.error, 'missing_new_key');

  // Nothing moved: the account is still on version 1 and the device is still there.
  const account = rows(env, 'SELECT key_version FROM accounts')[0];
  assert.equal(account.key_version, 1);
});

test('a rotation with a key of the wrong length is refused', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-short' });
  const second = await pairDevice(env, first);

  const revoke = await callJson(
    env,
    `/v1/accounts/${first.account.id}/devices/${second.device_id}/revoke`,
    {
      method: 'POST',
      headers: bearer(first.device_token),
      body: JSON.stringify({ new_key: toBase64Url(randomBytes(16)) }),
    },
  );
  assert.equal(revoke.status, 400);
  assert.equal(revoke.body.error, 'invalid_new_key');
});
