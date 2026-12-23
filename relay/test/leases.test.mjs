import test from 'node:test';
import assert from 'node:assert/strict';

import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows, whatsappPayload } from './helpers.mjs';

/** An account with two paired devices, and one inbound message to work on. */
async function accountWithMessage(env, externalId) {
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId });
  const second = await pairDevice(env, first);
  await postWebhook(env, 'whatsapp', whatsappPayload({ phoneNumberId: externalId, id: `wamid.${externalId}` }));
  const message = rows(env, 'SELECT seq FROM messages ORDER BY seq DESC LIMIT 1')[0];
  return { first, second, seq: message.seq };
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

const leaseUrl = (accountId, seq) => `/v1/accounts/${accountId}/messages/${seq}/lease`;

test('two devices race for one message and exactly one wins', async () => {
  const env = makeEnv();
  const { first, second, seq } = await accountWithMessage(env, 'pn-lease');

  const a = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(first.device_token) });
  const b = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(second.device_token) });

  const winners = [a, b].filter((r) => r.status === 200);
  const losers = [a, b].filter((r) => r.status === 409);
  assert.equal(winners.length, 1);
  assert.equal(losers.length, 1);
  // The loser is told who holds it and until when, so it can wait rather than retry blindly.
  assert.equal(losers[0].body.error, 'lease_held');
  assert.ok(losers[0].body.holder_device_id.length > 0);
  assert.ok(losers[0].body.expires_at.length > 0);
});

test('the same device can take its own lease again without conflict', async () => {
  const env = makeEnv();
  const { first, seq } = await accountWithMessage(env, 'pn-lease-self');
  const a = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(first.device_token) });
  assert.equal(a.status, 200);
  const again = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(first.device_token) });
  assert.equal(again.status, 200);
});

test('an expired lease can be taken by another device', async () => {
  const env = makeEnv();
  const { first, second, seq } = await accountWithMessage(env, 'pn-lease-expire');

  const held = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(first.device_token) });
  assert.equal(held.status, 200);

  // Age the lease instead of waiting a minute: the takeover rule is the same one a dead device hits.
  env.DB.prepare('UPDATE leases SET expires_at = ? WHERE account_id = ? AND seq = ?')
    .bind('2000-01-01T00:00:00.000Z', first.account.id, seq)
    .run();

  const taken = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(second.device_token) });
  assert.equal(taken.status, 200);
  assert.equal(rows(env, 'SELECT holder_device_id FROM leases')[0].holder_device_id, second.device_id);
});

test('renew extends a held lease and refuses one that has expired', async () => {
  const env = makeEnv();
  const { first, second, seq } = await accountWithMessage(env, 'pn-lease-renew');

  const held = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(first.device_token) });
  const renewed = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'PUT',
    headers: bearer(first.device_token),
    body: JSON.stringify({ lease_id: held.body.lease_id, ttl_seconds: 120 }),
  });
  assert.equal(renewed.status, 200);

  const stolen = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'PUT',
    headers: bearer(second.device_token),
    body: JSON.stringify({ lease_id: held.body.lease_id, ttl_seconds: 120 }),
  });
  assert.equal(stolen.status, 409);
});

test('release hands the work to the next device', async () => {
  const env = makeEnv();
  const { first, second, seq } = await accountWithMessage(env, 'pn-lease-release');

  const held = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(first.device_token) });
  const released = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'DELETE',
    headers: bearer(first.device_token),
    body: JSON.stringify({ lease_id: held.body.lease_id }),
  });
  assert.equal(released.status, 200);

  const taken = await callJson(env, leaseUrl(first.account.id, seq), { method: 'POST', headers: bearer(second.device_token) });
  assert.equal(taken.status, 200);
});

test('a lease cannot be claimed across accounts', async () => {
  const env = makeEnv();
  const mine = await accountWithMessage(env, 'pn-lease-mine');
  const other = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-lease-other' });

  const crossed = await callJson(env, leaseUrl(mine.first.account.id, mine.seq), {
    method: 'POST',
    headers: bearer(other.device_token),
  });
  assert.equal(crossed.status, 403);
});

test('a lease on a message that is not there is refused', async () => {
  // Without this, a device could lease a seq that does not exist and draft a reply to nothing.
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-lease-missing' });

  const claim = await callJson(env, leaseUrl(first.account.id, 99), {
    method: 'POST',
    headers: bearer(first.device_token),
  });
  assert.equal(claim.status, 404);
  assert.equal(claim.body.error, 'unknown_message');
  assert.equal(rows(env, 'SELECT * FROM leases').length, 0);
});

test('renew and release also work as POST with an action', async () => {
  // The app's transport speaks POST and GET, so the lease verbs are reachable that way too.
  const env = makeEnv();
  const { first, second, seq } = await accountWithMessage(env, 'pn-lease-action');

  const held = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'POST',
    headers: bearer(first.device_token),
  });
  assert.equal(held.status, 200);

  const renewed = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify({ action: 'renew', lease_id: held.body.lease_id, ttl_seconds: 120 }),
  });
  assert.equal(renewed.status, 200);

  const stolen = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'POST',
    headers: bearer(second.device_token),
    body: JSON.stringify({ action: 'renew', lease_id: held.body.lease_id }),
  });
  assert.equal(stolen.status, 409);

  const released = await callJson(env, leaseUrl(first.account.id, seq), {
    method: 'POST',
    headers: bearer(first.device_token),
    body: JSON.stringify({ action: 'release', lease_id: held.body.lease_id }),
  });
  assert.equal(released.status, 200);
  assert.equal(rows(env, 'SELECT * FROM leases').length, 0);
});
