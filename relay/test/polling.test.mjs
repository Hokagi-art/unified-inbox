import test from 'node:test';
import assert from 'node:assert/strict';

import { bootstrapAccount, callJson, makeEnv, rows } from './helpers.mjs';

/** A getUpdates answer with one text message. */
function updates(updateId, text = 'hello from polling') {
  return {
    ok: true,
    result: [
      {
        update_id: updateId,
        message: {
          message_id: updateId,
          date: Math.floor(Date.now() / 1000),
          chat: { id: 201000000001, type: 'private', first_name: 'Mahmoud' },
          from: { id: 201000000001, first_name: 'Mahmoud' },
          text,
        },
      },
    ],
  };
}

/** A fetch that answers with the given Telegram bodies in order and records the URLs it saw. */
function fakeFetch(bodies) {
  const seen = [];
  const impl = async (url) => {
    seen.push(String(url));
    const body = bodies.shift() ?? { ok: true, result: [] };
    return { ok: true, status: 200, json: async () => body };
  };
  return { impl, seen };
}

const poll = (env) =>
  callJson(env, '/v1/poll/telegram', {
    method: 'POST',
    headers: { 'x-bootstrap-token': env.BOOTSTRAP_TOKEN },
  });

test('polling refuses without the bootstrap token', async () => {
  const env = makeEnv({ TELEGRAM_BOT_TOKEN: 'bot-token' });
  const result = await callJson(env, '/v1/poll/telegram', { method: 'POST' });
  assert.equal(result.status, 401);
});

test('polling says so plainly when the bot token is missing', async () => {
  const env = makeEnv();
  const result = await poll(env);
  assert.equal(result.status, 409);
  assert.equal(result.body.error, 'not_configured');
});

test('the offset is persisted and a second poll asks for what follows it', async () => {
  const env = makeEnv({ TELEGRAM_BOT_TOKEN: 'bot-token' });
  await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  const accountId = rows(env, 'SELECT id FROM accounts LIMIT 1')[0].id;

  const { pollTelegram } = await import('../dist/polling.js');

  const first = fakeFetch([updates(7, 'first')]);
  const one = await pollTelegram(env, accountId, first.impl);
  assert.equal(one.fetched, 1);
  assert.equal(one.accepted, 1);
  // No cursor yet: ask for everything the provider still holds.
  assert.ok(first.seen[0].includes('offset=0'), `expected offset=0 in ${first.seen[0]}`);

  const second = fakeFetch([updates(8, 'second')]);
  const two = await pollTelegram(env, accountId, second.impl);
  assert.equal(two.fetched, 1);
  assert.ok(second.seen[0].includes('offset=8'), `expected offset=8 in ${second.seen[0]}`);

  const cursor = rows(env, "SELECT cursor FROM poll_state WHERE channel = 'telegram'")[0].cursor;
  assert.equal(cursor, '8');
  assert.equal(rows(env, 'SELECT COUNT(*) AS n FROM messages')[0].n, 2);
});

test('the same update delivered twice is stored once', async () => {
  const env = makeEnv({ TELEGRAM_BOT_TOKEN: 'bot-token' });
  await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  const accountId = rows(env, 'SELECT id FROM accounts LIMIT 1')[0].id;

  const { pollTelegram } = await import('../dist/polling.js');

  await pollTelegram(env, accountId, fakeFetch([updates(3, 'once')]).impl);
  // A replay: the cursor is rolled back as a crash between storing and saving would leave it.
  env.DB.raw.prepare('UPDATE poll_state SET cursor = 0').run();
  const replay = await pollTelegram(env, accountId, fakeFetch([updates(3, 'once')]).impl);

  assert.equal(replay.duplicates, 1);
  assert.equal(replay.accepted, 0);
  assert.equal(rows(env, 'SELECT COUNT(*) AS n FROM messages')[0].n, 1);
});
