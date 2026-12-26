import test from 'node:test';
import assert from 'node:assert/strict';

import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows } from './helpers.mjs';

/** A telegram update, which never says which bot it arrived at. */
function update(id, text) {
  return {
    update_id: id,
    message: {
      message_id: id,
      chat: { id: 777, type: 'private', first_name: 'Ahmed' },
      date: 1766400000,
      text,
    },
  };
}

test('a telegram delivery routed by account id reaches that account with two bots on the relay', async () => {
  const env = makeEnv();
  const first = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-2' });

  // Two telegram accounts: the payload cannot say which one, so the old form is ambiguous and
  // stores nothing.
  const ambiguous = await postWebhook(env, 'telegram', update(1, 'no route'));
  assert.equal(ambiguous.body.unresolved, 1);

  // With the account named in the URL the delivery lands on that account.
  const routed = await callJson(env, `/v1/webhooks/telegram/${first.account.id}`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-telegram-bot-api-secret-token': env.TELEGRAM_WEBHOOK_SECRET,
    },
    body: JSON.stringify(update(2, 'routed by account')),
  });
  assert.equal(routed.status, 200);
  assert.equal(routed.body.accepted, 1);

  const stored = rows(env, 'SELECT account_id, seq FROM messages');
  assert.equal(stored.length, 1);
  assert.equal(stored[0].account_id, first.account.id);
});

test('a delivery to an account id that is not that channel is a 404 and stores nothing', async () => {
  const env = makeEnv();
  const whatsapp = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-9' });

  const wrongChannel = await callJson(env, `/v1/webhooks/telegram/${whatsapp.account.id}`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-telegram-bot-api-secret-token': env.TELEGRAM_WEBHOOK_SECRET,
    },
    body: JSON.stringify(update(3, 'wrong channel')),
  });
  assert.equal(wrongChannel.status, 404);
  assert.equal(wrongChannel.body.error, 'unknown_account');

  const noSuchAccount = await callJson(
    env,
    '/v1/webhooks/telegram/00000000-0000-0000-0000-000000000000',
    {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'x-telegram-bot-api-secret-token': env.TELEGRAM_WEBHOOK_SECRET,
      },
      body: JSON.stringify(update(4, 'no such account')),
    },
  );
  assert.equal(noSuchAccount.status, 404);
  assert.equal(rows(env, 'SELECT * FROM messages').length, 0);
});

test('the webhook registration sends the account URL and never echoes the bot token', async () => {
  const env = makeEnv();
  const bot = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-7' });

  const calls = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), body: init?.body });
    return new Response(JSON.stringify({ ok: true, result: true, description: 'Webhook was set' }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  };
  try {
    const result = await callJson(env, `/v1/accounts/${bot.account.id}/webhook`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...bearer(bot.device_token) },
      body: JSON.stringify({ bot_token: '123456789:AAFakeTokenWithEnoughCharacters' }),
    });
    assert.equal(result.status, 200);
    assert.equal(result.body.registered, true);
    assert.equal(
      result.body.url,
      `https://relay.test/v1/webhooks/telegram/${bot.account.id}`,
    );
    assert.equal(calls.length, 1);
    assert.match(calls[0].url, /\/bot123456789:AAFakeTokenWithEnoughCharacters\/setWebhook$/);
    const sent = JSON.parse(calls[0].body);
    assert.equal(sent.url, `https://relay.test/v1/webhooks/telegram/${bot.account.id}`);
    assert.equal(sent.secret_token, env.TELEGRAM_WEBHOOK_SECRET);
    assert.equal(JSON.stringify(result.body).includes('secret-bot-token'), false);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('the registration refuses another account, a non-bot account, and a missing token', async () => {
  const env = makeEnv();
  const bot = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-8' });
  const other = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-9' });
  const whatsapp = await bootstrapAccount(env, { channel: 'whatsapp', externalId: 'pn-8' });

  const wrongAccount = await callJson(env, `/v1/accounts/${other.account.id}/webhook`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bot.device_token) },
    body: JSON.stringify({ bot_token: '1:a' }),
  });
  assert.equal(wrongAccount.status, 403);

  const notBot = await callJson(env, `/v1/accounts/${whatsapp.account.id}/webhook`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(whatsapp.device_token) },
    body: JSON.stringify({ bot_token: '1:a' }),
  });
  assert.equal(notBot.status, 400);
  assert.equal(notBot.body.error, 'not_a_bot_channel');

  const noToken = await callJson(env, `/v1/accounts/${bot.account.id}/webhook`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bot.device_token) },
    body: JSON.stringify({}),
  });
  assert.equal(noToken.status, 400);
  assert.equal(noToken.body.error, 'bot_token_required');
});

test('a token with no colon, or too short to be one, is refused here instead of at Telegram', async () => {
  const env = makeEnv();
  const bot = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-11' });

  for (const token of ['notatokenatall', '123456789', '12345:short']) {
    const result = await callJson(env, `/v1/accounts/${bot.account.id}/webhook`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...bearer(bot.device_token) },
      body: JSON.stringify({ bot_token: token }),
    });
    assert.equal(result.status, 400);
    assert.equal(result.body.error, 'bad_bot_token');
  }
});

test('a well shaped token is sent trimmed', async () => {
  const env = makeEnv();
  const bot = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-12' });
  const calls = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url) => {
    calls.push(String(url));
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  };
  try {
    const result = await callJson(env, `/v1/accounts/${bot.account.id}/webhook`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...bearer(bot.device_token) },
      body: JSON.stringify({ bot_token: '  123456789:AAFakeTokenWithEnoughCharacters  ' }),
    });
    assert.equal(result.status, 200);
    assert.equal(calls.length, 1);
    assert.match(calls[0], /\/bot123456789:AAFakeTokenWithEnoughCharacters\/setWebhook$/);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('registration refuses to run when the relay has no delivery secret', async () => {
  const env = makeEnv({ TELEGRAM_WEBHOOK_SECRET: '' });
  const bot = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-13' });

  const calls = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url) => {
    calls.push(String(url));
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  };
  try {
    const result = await callJson(env, `/v1/accounts/${bot.account.id}/webhook`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...bearer(bot.device_token) },
      body: JSON.stringify({ bot_token: '123456789:AAFakeTokenWithEnoughCharacters' }),
    });
    assert.equal(result.status, 500);
    assert.equal(result.body.error, 'no_webhook_secret');
    assert.equal(calls.length, 0);
  } finally {
    globalThis.fetch = realFetch;
  }
});
