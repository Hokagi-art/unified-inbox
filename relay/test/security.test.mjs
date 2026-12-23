/**
 * Regression tests for the hardening in SECURITY.md.
 *
 * Each test pins one property that a future refactor could quietly undo: an unset secret must
 * never authenticate anything, a pairing secret is compared in constant time, and an internal
 * failure must not echo its message back to the caller.
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import { bootstrapAccount, callJson, makeEnv, metaSignature, postWebhook, whatsappPayload } from './helpers.mjs';

test('an unset META_APP_SECRET does not accept the literal "undefined" as a signature', async () => {
  // A Worker secret that was never set arrives as undefined; the HMAC key would then be the
  // four letters "undefined", which anyone can compute.
  const env = makeEnv({ META_APP_SECRET: undefined });
  await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });

  const body = JSON.stringify(whatsappPayload({ phoneNumberId: 'pn-1' }));
  const result = await callJson(env, '/v1/webhooks/whatsapp', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-hub-signature-256': metaSignature('undefined', body) },
    body,
  });

  assert.equal(result.status, 401);
  assert.equal(result.body.error, 'bad_signature');
});

test('an unset TELEGRAM_WEBHOOK_SECRET does not accept the literal "undefined"', async () => {
  const env = makeEnv({ TELEGRAM_WEBHOOK_SECRET: undefined });
  await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });

  const result = await callJson(env, '/v1/webhooks/telegram', {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-telegram-bot-api-secret-token': 'undefined',
    },
    body: JSON.stringify({ update_id: 1 }),
  });

  assert.equal(result.status, 401);
  assert.equal(result.body.error, 'bad_secret_token');
});

test('an unset BOOTSTRAP_TOKEN cannot create an account', async () => {
  const env = makeEnv({ BOOTSTRAP_TOKEN: undefined });

  const result = await callJson(env, '/v1/accounts', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-bootstrap-token': 'undefined' },
    body: JSON.stringify({ channel: 'telegram', external_id: 'bot-1' }),
  });

  assert.equal(result.status, 401);
  assert.equal(result.body.error, 'bad_bootstrap_token');
});

test('an unset META_VERIFY_TOKEN does not complete the handshake', async () => {
  const env = makeEnv({ META_VERIFY_TOKEN: undefined });

  const result = await callJson(
    env,
    '/v1/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=undefined&hub.challenge=12345',
  );

  assert.equal(result.status, 403);
});

test('a wrong pairing secret is refused and does not consume the ticket', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  const ticket = await callJson(env, `/v1/accounts/${bootstrap.account.id}/pairing`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: `Bearer ${bootstrap.device_token}` },
    body: JSON.stringify({ ttl_seconds: 300 }),
  });
  assert.equal(ticket.status, 200);

  const claim = (secret, label) =>
    callJson(env, '/v1/pairing/claim', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        pairing_id: ticket.body.pairing_id,
        pairing_secret: secret,
        device: { label, platform: 'android' },
      }),
    });

  const wrong = await claim('A'.repeat(43), 'Intruder');
  assert.equal(wrong.status, 401);
  assert.equal(wrong.body.error, 'bad_pairing_secret');

  // The ticket must still work for the device that holds the real secret.
  const right = await claim(ticket.body.pairing_secret, 'Pixel 8');
  assert.equal(right.status, 200);
  assert.ok(right.body.device_token.length > 20);
});

test('an internal failure returns a generic body, not the exception message', async () => {
  // An empty MASTER_KEY makes sealing fail inside the route, which is the shape of any
  // unexpected 500: the caller must not learn what broke.
  const env = makeEnv({ MASTER_KEY: '' });

  const result = await callJson(env, '/v1/accounts', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-bootstrap-token': env.BOOTSTRAP_TOKEN },
    body: JSON.stringify({ channel: 'telegram', external_id: 'bot-1' }),
  });

  assert.equal(result.status, 500);
  assert.equal(result.body.error, 'internal_error');
  assert.equal(result.body.message, null);
  assert.ok(!JSON.stringify(result.body).includes('MASTER_KEY'));
});
