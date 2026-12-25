/**
 * The cutover rule: an account is sealed only when every active device has published a key.
 *
 * These tests are about the decision, not the crypto. What they pin down is the case that would
 * quietly break a device: sealing to a key that a device in the account cannot open.
 */

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { makeEnv } from './helpers.mjs';
import {
  devicesWithoutPublicKey,
  recordDevicePublicKey,
  resetSealFormat,
  sealFormatFor,
} from '../dist/sealing.js';

/** An account with the given number of active devices, and nothing else. */
async function accountWithDevices(env, devices, { revoked = 0 } = {}) {
  await env.DB.prepare(
    "INSERT INTO accounts (id, channel, external_id, display_name, key_version, created_at) VALUES ('acc-1', 'whatsapp', 'pn-1', 'Acc', 1, '2026-01-01T00:00:00Z')",
  ).run();
  for (let i = 0; i < devices + revoked; i += 1) {
    await env.DB.prepare(
      `INSERT INTO devices (id, account_id, label, platform, token_hash, key_version, created_at, revoked)
       VALUES (?1, 'acc-1', ?1, 'android', ?3, 1, '2026-01-01T00:00:00Z', ?2)`,
    )
      .bind(`dev-${i}`, i >= devices ? 1 : 0, `hash-${i}`)
      .run();
  }
}

test('an account starts on the symmetric format and stays there until every device publishes', async () => {
  const env = makeEnv();
  await accountWithDevices(env, 2);

  assert.equal(await sealFormatFor(env.DB, 'acc-1'), 'symmetric-v1');
  assert.equal(await devicesWithoutPublicKey(env.DB, 'acc-1'), 2);

  // One device of two publishes: still symmetric, because the other one could not open a sealed
  // message.
  assert.equal(
    await recordDevicePublicKey(env.DB, 'acc-1', 'dev-0', 'pub-0', '2026-01-02T00:00:00Z'),
    'symmetric-v1',
  );

  // The second publishes: now the account flips.
  assert.equal(
    await recordDevicePublicKey(env.DB, 'acc-1', 'dev-1', 'pub-1', '2026-01-02T00:01:00Z'),
    'sealed-v1',
  );
  assert.equal(await sealFormatFor(env.DB, 'acc-1'), 'sealed-v1');
});

test('a revoked device does not hold the account back', async () => {
  const env = makeEnv();
  await accountWithDevices(env, 1, { revoked: 1 });

  assert.equal(await devicesWithoutPublicKey(env.DB, 'acc-1'), 1);
  const format = await recordDevicePublicKey(env.DB, 'acc-1', 'dev-0', 'pub-0', '2026-01-02T00:00:00Z');
  assert.equal(format, 'sealed-v1');
});

test('a device that publishes a new key replaces the old one', async () => {
  const env = makeEnv();
  await accountWithDevices(env, 1);

  await recordDevicePublicKey(env.DB, 'acc-1', 'dev-0', 'pub-old', '2026-01-02T00:00:00Z');
  await recordDevicePublicKey(env.DB, 'acc-1', 'dev-0', 'pub-new', '2026-01-03T00:00:00Z');

  const row = await env.DB.prepare("SELECT public_key FROM devices WHERE id = 'dev-0'").first();
  assert.equal(row.public_key, 'pub-new');
});

test('an empty key is refused rather than stored', async () => {
  const env = makeEnv();
  await accountWithDevices(env, 1);
  await assert.rejects(
    () => recordDevicePublicKey(env.DB, 'acc-1', 'dev-0', '  ', '2026-01-02T00:00:00Z'),
    /cannot be empty/,
  );
});

test('a reset takes the account back to the symmetric format and clears the keys', async () => {
  const env = makeEnv();
  await accountWithDevices(env, 1);
  await recordDevicePublicKey(env.DB, 'acc-1', 'dev-0', 'pub-0', '2026-01-02T00:00:00Z');
  assert.equal(await sealFormatFor(env.DB, 'acc-1'), 'sealed-v1');

  await resetSealFormat(env.DB, 'acc-1');
  assert.equal(await sealFormatFor(env.DB, 'acc-1'), 'symmetric-v1');
  assert.equal(await devicesWithoutPublicKey(env.DB, 'acc-1'), 1);
});

test('an account that does not exist reads as symmetric, never as sealed', async () => {
  const env = makeEnv();
  assert.equal(await sealFormatFor(env.DB, 'no-such-account'), 'symmetric-v1');
});
