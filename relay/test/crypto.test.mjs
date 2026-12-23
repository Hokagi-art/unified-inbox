import test from 'node:test';
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';

import { utf8 } from '../dist/bytes.js';
import {
  DEVICE_KEY_WRAP_INFO,
  ENVELOPE_VERSION,
  PAIRING_WRAP_INFO,
  RELAY_MESSAGE_CONTEXT,
  deriveContextKey,
  deviceContext,
  envelopeAad,
  envelopeHeader,
  openWithAccountKey,
  pairingContext,
  parseEnvelope,
  sealWithAccountKey,
  unwrapSecret,
  wrapSecret,
} from '../dist/envelope.js';

test('an envelope round trips and hides the plaintext', async () => {
  const key = randomBytes(32);
  const envelope = await sealWithAccountKey(key, 1, RELAY_MESSAGE_CONTEXT, utf8('hello inbox'));

  assert.equal(envelope.v, ENVELOPE_VERSION);
  assert.equal(envelope.alg, 'aes256_gcm');
  assert.equal(envelope.key_version, 1);
  assert.ok(!envelope.ciphertext.includes('hello'));
  const opened = await openWithAccountKey(key, RELAY_MESSAGE_CONTEXT, envelope);
  assert.equal(new TextDecoder().decode(opened), 'hello inbox');
});

test('the header layout is the one the Rust crate expects', () => {
  const header = envelopeHeader({ v: 1, alg: 'aes256_gcm', key_version: 258 });
  assert.deepEqual([...header], [1, 2, 0, 0, 1, 2]);
  const aad = envelopeAad('ctx', { v: 1, alg: 'aes256_gcm', key_version: 1 });
  assert.deepEqual([...aad], [...utf8('ctx'), 0, 1, 2, 0, 0, 0, 1]);
});

test('tampering with the ciphertext or the header is detected', async () => {
  const key = randomBytes(32);
  const envelope = await sealWithAccountKey(key, 1, RELAY_MESSAGE_CONTEXT, utf8('secret'));

  const bytes = Buffer.from(envelope.ciphertext, 'base64url');
  bytes[0] ^= 1;
  const tampered = { ...envelope, ciphertext: bytes.toString('base64url') };
  await assert.rejects(() => openWithAccountKey(key, RELAY_MESSAGE_CONTEXT, tampered));

  const bumped = { ...envelope, key_version: 2 };
  await assert.rejects(() => openWithAccountKey(key, RELAY_MESSAGE_CONTEXT, bumped));

  const otherContext = await sealWithAccountKey(key, 1, 'other-context', utf8('secret'));
  await assert.rejects(() => openWithAccountKey(key, RELAY_MESSAGE_CONTEXT, otherContext));
});

test('a different key does not open an envelope', async () => {
  const envelope = await sealWithAccountKey(
    randomBytes(32),
    1,
    RELAY_MESSAGE_CONTEXT,
    utf8('secret'),
  );
  await assert.rejects(() => openWithAccountKey(randomBytes(32), RELAY_MESSAGE_CONTEXT, envelope));
});

test('subkeys are purpose separated', async () => {
  const key = randomBytes(32);
  const first = await deriveContextKey(key, RELAY_MESSAGE_CONTEXT);
  const second = await deriveContextKey(key, 'another-purpose');
  assert.notDeepEqual([...first], [...second]);
  assert.notDeepEqual([...first], [...key]);
});

test('secret wrapping round trips and refuses the wrong secret', async () => {
  const accountKey = randomBytes(32);
  const secret = randomBytes(32).toString('base64url');

  const wrapped = await wrapSecret({
    secret: utf8(secret),
    salt: 'pair-1',
    info: PAIRING_WRAP_INFO,
    context: pairingContext('pair-1', 'Pixel 8'),
    keyVersion: 3,
    plaintext: accountKey,
  });
  assert.equal(wrapped.key_version, 3);

  const unwrapped = await unwrapSecret({
    secret: utf8(secret),
    salt: 'pair-1',
    info: PAIRING_WRAP_INFO,
    context: pairingContext('pair-1', 'Pixel 8'),
    envelope: wrapped,
  });
  assert.deepEqual([...unwrapped], [...accountKey]);

  await assert.rejects(() =>
    unwrapSecret({
      secret: utf8('wrong-secret'),
      salt: 'pair-1',
      info: PAIRING_WRAP_INFO,
      context: pairingContext('pair-1', 'Pixel 8'),
      envelope: wrapped,
    }),
  );
  await assert.rejects(() =>
    unwrapSecret({
      secret: utf8(secret),
      salt: 'pair-1',
      info: PAIRING_WRAP_INFO,
      context: pairingContext('pair-1', 'iPhone'),
      envelope: wrapped,
    }),
  );
});

test('device context matches the Rust format', () => {
  assert.equal(deviceContext('acc-1', 'device-9'), 'device-key:acc-1:device-9');
  assert.equal(pairingContext('pair-1', 'Pixel 8'), 'pairing:pair-1:Pixel 8');
  assert.equal(DEVICE_KEY_WRAP_INFO, 'unified-inbox/device-key-wrap/v1');
});

test('malformed envelopes are rejected', () => {
  assert.throws(() => parseEnvelope('{"v":2}'));
  assert.throws(() =>
    parseEnvelope({ v: 1, alg: 'rot13', key_version: 1, nonce: 'a', ciphertext: 'b' }),
  );
  assert.throws(() =>
    parseEnvelope({ v: 1, alg: 'aes256_gcm', key_version: 0, nonce: 'AAAA', ciphertext: 'AAAA' }),
  );
});
