import test from 'node:test';
import assert from 'node:assert/strict';

import { utf8 } from '../dist/bytes.js';
import { sealEvent } from '../dist/keys.js';
import {
  DEVICE_KEY_WRAP_INFO,
  RELAY_MESSAGE_CONTEXT,
  deviceContext,
  openWithAccountKey,
  unwrapSecret,
} from '../dist/envelope.js';
import {
  bearer,
  bootstrapAccount,
  call,
  callJson,
  makeEnv,
  metaSignature,
  postWebhook,
  rows,
  whatsappPayload,
} from './helpers.mjs';

async function accountKeyOf(bootstrap) {
  return unwrapSecret({
    secret: utf8(bootstrap.device_token),
    salt: bootstrap.account.id,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(bootstrap.account.id, bootstrap.device_id),
    envelope: bootstrap.sealed_key,
  });
}

test('health responds', async () => {
  const env = makeEnv();
  const result = await callJson(env, '/v1/health');
  assert.equal(result.status, 200);
  assert.equal(result.body.ok, true);
});

test('the Meta handshake echoes the challenge only for the right token', async () => {
  const env = makeEnv();
  const good = await call(
    env,
    '/v1/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=meta-verify-token&hub.challenge=12345',
  );
  assert.equal(good.status, 200);
  assert.equal(await good.text(), '12345');

  const bad = await callJson(
    env,
    '/v1/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=wrong&hub.challenge=12345',
  );
  assert.equal(bad.status, 403);
});

test('an unsigned delivery is refused before anything is stored', async () => {
  const env = makeEnv();
  await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const body = JSON.stringify(whatsappPayload({ phoneNumberId: 'pn-1' }));

  const result = await callJson(env, '/v1/webhooks/whatsapp', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body,
  });
  assert.equal(result.status, 401);
  assert.equal(rows(env, 'SELECT * FROM messages').length, 0);
});

test('a signed WhatsApp message is sealed, stored once, and readable with the account key', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const payload = whatsappPayload({
    phoneNumberId: 'pn-1',
    text: 'hello from the test',
    id: 'wamid.fixed',
  });

  const first = await postWebhook(env, 'whatsapp', payload);
  assert.equal(first.status, 200);
  assert.deepEqual(first.body, { accepted: 1, duplicates: 0, unresolved: 0, skipped: 0 });

  const again = await postWebhook(env, 'whatsapp', payload);
  assert.deepEqual(again.body, { accepted: 0, duplicates: 1, unresolved: 0, skipped: 0 });

  const stored = rows(env, 'SELECT * FROM messages');
  assert.equal(stored.length, 1);
  assert.equal(stored[0].kind, 'message');
  assert.equal(stored[0].seq, 1);
  assert.ok(!stored[0].envelope.includes('hello from the test'));

  const key = await accountKeyOf(bootstrap);
  const plaintext = await openWithAccountKey(
    key,
    RELAY_MESSAGE_CONTEXT,
    JSON.parse(stored[0].envelope),
  );
  const event = JSON.parse(new TextDecoder().decode(plaintext));
  assert.equal(event.kind, 'message');
  assert.equal(event.event.text, 'hello from the test');
  assert.equal(event.event.peer_id, '201000000000');
  assert.equal(event.event.peer_name, 'Ahmed');
  assert.equal(event.event.direction, 'inbound');
  assert.equal(event.event.account.channel, 'whatsapp');
  assert.equal(event.event.account.external_id, 'pn-1');
  assert.equal(event.event.status, null);
});

test('an outbound push is stored once and readable by another device', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const key = await accountKeyOf(bootstrap);
  const event = {
    kind: 'message',
    event: {
      id: 'm-out-1',
      provider_id: 'wamid.out.1',
      account: {
        channel: 'whatsapp',
        account_id: bootstrap.account.id,
        external_id: 'pn-1',
      },
      conversation_id: '201000000000',
      peer_id: '201000000000',
      peer_name: null,
      direction: 'outbound',
      kind: 'text',
      text: 'sent from the phone',
      attachments: [],
      sent_at: '2026-12-23T18:00:00Z',
      status: 'sent',
      raw: null,
    },
  };
  const envelope = await sealEvent(key, 1, RELAY_MESSAGE_CONTEXT, event);
  const body = {
    client_ref: 'ob-1',
    provider_message_id: 'wamid.out.1',
    conversation_id: '201000000000',
    kind: 'message',
    sent_at: '2026-12-23T18:00:00Z',
    key_version: 1,
    envelope,
  };

  const first = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify(body),
  });
  assert.equal(first.status, 200);
  assert.equal(first.body.seq, 1);

  const again = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify(body),
  });
  assert.equal(again.body.seq, 0);
  assert.equal(again.body.duplicate, true);

  const pulled = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    headers: { ...bearer(bootstrap.device_token) },
  });
  assert.equal(pulled.body.messages.length, 1);
  const opened = await openWithAccountKey(
    key,
    RELAY_MESSAGE_CONTEXT,
    pulled.body.messages[0].envelope,
  );
  assert.equal(JSON.parse(new TextDecoder().decode(opened)).event.text, 'sent from the phone');
});

test('an outbound push is deduped against the provider echo of the same message', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const key = await accountKeyOf(bootstrap);
  const envelope = await sealEvent(key, 1, RELAY_MESSAGE_CONTEXT, { kind: 'message', event: {} });
  const push = {
    client_ref: 'ob-echo',
    provider_message_id: 'wamid.echo.1',
    conversation_id: '201000000000',
    kind: 'message',
    sent_at: '2026-12-23T18:00:00Z',
    key_version: 1,
    envelope,
  };
  const pushed = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify(push),
  });
  assert.equal(pushed.body.seq, 1);

  // The provider then echoes the same message back through the webhook, under its own key.
  const echo = await postWebhook(
    env,
    'whatsapp',
    whatsappPayload({ phoneNumberId: 'pn-1', text: 'sent from the phone', id: 'wamid.echo.1' }),
  );
  assert.equal(echo.status, 200);
  assert.deepEqual(echo.body, { accepted: 0, duplicates: 1, unresolved: 0, skipped: 0 });
  assert.equal(rows(env, 'SELECT * FROM messages').length, 1);
});

test('an outbound push with a bad timestamp or envelope is refused', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const key = await accountKeyOf(bootstrap);
  const envelope = await sealEvent(key, 1, RELAY_MESSAGE_CONTEXT, { kind: 'message', event: {} });
  const base = {
    client_ref: 'ob-bad',
    provider_message_id: 'wamid.bad.1',
    conversation_id: '201000000000',
    kind: 'message',
    sent_at: 'not a date',
    key_version: 1,
    envelope,
  };
  const post = (body) =>
    callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
      body: JSON.stringify(body),
    });

  const badTime = await post(base);
  assert.equal(badTime.status, 400);
  assert.equal(badTime.body.error, 'bad_sent_at');

  const badEnvelope = await post({ ...base, sent_at: '2026-12-23T18:00:00Z', envelope: { v: 9 } });
  assert.equal(badEnvelope.status, 400);
  assert.equal(badEnvelope.body.error, 'bad_envelope');

  const badKind = await post({ ...base, sent_at: '2026-12-23T18:00:00Z', kind: 'status' });
  assert.equal(badKind.status, 400);
  assert.equal(badKind.body.error, 'bad_kind');

  assert.equal(rows(env, 'SELECT * FROM messages').length, 0);
});

test('a pushed outbound row is stored with the kind the inbound path uses', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const key = await accountKeyOf(bootstrap);
  const envelope = await sealEvent(key, 1, RELAY_MESSAGE_CONTEXT, { kind: 'message', event: {} });
  const pushed = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      client_ref: 'ob-kind',
      provider_message_id: 'wamid.kind.1',
      conversation_id: '201000000000',
      sent_at: '2026-12-23T18:00:00Z',
      key_version: 1,
      envelope,
    }),
  });
  assert.equal(pushed.status, 200);
  const stored = rows(env, 'SELECT * FROM messages');
  assert.equal(stored[0].kind, 'message');
  assert.equal(stored[0].direction, 'outbound');
});

test('an outbound push with a key version the account does not have is refused', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const key = await accountKeyOf(bootstrap);
  const envelope = await sealEvent(key, 1, RELAY_MESSAGE_CONTEXT, { kind: 'message', event: {} });
  const result = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({
      client_ref: 'ob-2',
      provider_message_id: 'wamid.out.2',
      conversation_id: '201000000000',
      kind: 'message',
      sent_at: '2026-12-23T18:00:00Z',
      key_version: 7,
      envelope,
    }),
  });
  assert.equal(result.status, 400);
  assert.equal(result.body.error, 'unknown_key_version');
  assert.equal(rows(env, 'SELECT * FROM messages').length, 0);
});

test('a delivery with no provider message id is answered, not failed, and stores nothing', async () => {
  const env = makeEnv();
  await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  // The adapter drops a message it cannot identify, so the route sees nothing to store. Either
  // way the delivery must not turn into a 500 after the signature has already been accepted.
  const payload = whatsappPayload({ phoneNumberId: 'pn-1', text: 'no id here', id: '' });

  const result = await postWebhook(env, 'whatsapp', payload);
  assert.equal(result.status, 200);
  assert.equal(result.body.accepted, 0);
  assert.equal(rows(env, 'SELECT * FROM messages').length, 0);
});

test('deliveries for an account nobody configured are reported, not stored', async () => {
  const env = makeEnv();
  await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const result = await postWebhook(
    env,
    'whatsapp',
    whatsappPayload({ phoneNumberId: 'pn-unknown' }),
  );
  assert.equal(result.status, 200);
  assert.deepEqual(result.body, { accepted: 0, duplicates: 0, unresolved: 1, skipped: 0 });
  assert.equal(rows(env, 'SELECT * FROM messages').length, 0);
});

test('telegram requires its secret token header', async () => {
  const env = makeEnv();
  await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  const update = {
    update_id: 1,
    message: {
      message_id: 10,
      chat: { id: 555, type: 'private', first_name: 'Ahmed' },
      date: 1766400000,
      text: 'from telegram',
    },
  };

  const unsigned = await callJson(env, '/v1/webhooks/telegram', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(update),
  });
  assert.equal(unsigned.status, 401);

  const signed = await postWebhook(env, 'telegram', update);
  assert.deepEqual(signed.body, { accepted: 1, duplicates: 0, unresolved: 0, skipped: 0 });
});

test('tiktok refuses a stale signature', async () => {
  const env = makeEnv();
  await bootstrapAccount(env, { channel: 'tiktok', externalId: 'biz-1' });
  const payload = {
    event: 'direct_message',
    user_openid: 'biz-1',
    create_time: 1766400000,
    content: JSON.stringify({ message_id: 'tt-1', from: 'open-1', to: 'biz-1', text: 'hi' }),
  };

  const stale = await postWebhook(env, 'tiktok', payload, {
    timestamp: Math.floor(Date.now() / 1000) - 900,
  });
  assert.equal(stale.status, 401);

  const fresh = await postWebhook(env, 'tiktok', payload);
  assert.deepEqual(fresh.body, { accepted: 1, duplicates: 0, unresolved: 0, skipped: 0 });
});

test('an unknown channel is a 404 and the bootstrap needs its token', async () => {
  const env = makeEnv();
  const unknown = await callJson(env, '/v1/webhooks/signal', { method: 'POST', body: '{}' });
  assert.equal(unknown.status, 404);

  const noToken = await callJson(env, '/v1/accounts', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ channel: 'telegram', external_id: 'bot-1' }),
  });
  assert.equal(noToken.status, 401);
});

test('the bootstrap token is accepted as a bearer token too', async () => {
  const env = makeEnv();
  const result = await callJson(env, '/v1/accounts', {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: `Bearer ${env.BOOTSTRAP_TOKEN}` },
    body: JSON.stringify({
      channel: 'telegram',
      external_id: 'bot-bearer',
      display_name: 'Bearer bot',
      device: { label: 'Phone', platform: 'android' },
    }),
  });
  assert.equal(result.status, 200);
  assert.equal(result.body.account.external_id, 'bot-bearer');
  assert.ok(result.body.device_token.length > 20);

  const wrong = await callJson(env, '/v1/accounts', {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: 'Bearer not-the-token' },
    body: JSON.stringify({ channel: 'telegram', external_id: 'bot-2' }),
  });
  assert.equal(wrong.status, 401);
});

test('a device token is required for account routes', async () => {
  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env);
  const result = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`);
  assert.equal(result.status, 401);

  const withToken = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    headers: bearer(bootstrap.device_token),
  });
  assert.equal(withToken.status, 200);
});

test('a signature over different bytes does not authorize a delivery', async () => {
  const env = makeEnv();
  await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-1' });
  const payload = whatsappPayload({ phoneNumberId: 'pn-1' });
  const body = JSON.stringify(payload);
  const signature = metaSignature(env.META_APP_SECRET, 'something else');

  const result = await callJson(env, '/v1/webhooks/whatsapp', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-hub-signature-256': signature },
    body,
  });
  assert.equal(result.status, 401);
});
