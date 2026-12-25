/**
 * The envelope an account's messages are stored in, end to end through the decision.
 *
 * What these tests are for: the ingest path must never write a message in a format the person was
 * not told about. An account in `sealed-v1` gets sealed bytes or an error, never a symmetric
 * envelope it fell back to.
 */

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { sealMessageForStore } from '../dist/message_envelope.js';

const payload = { kind: 'message', text: 'hello from a provider' };

/** A sealer that marks its output so the test can see which path ran. */
function markingSealer() {
  return {
    calls: [],
    async seal(publicKey, plaintext) {
      this.calls.push({ publicKey, length: plaintext.length });
      return new Uint8Array([1, 2, 3, 4]);
    },
  };
}

test('a symmetric account keeps the envelope shape it had', async () => {
  const sealer = markingSealer();
  const stored = await sealMessageForStore({
    format: 'symmetric-v1',
    accountId: 'acc-1',
    accountKey: new Uint8Array(32).fill(7),
    keyVersion: 3,
    publicKey: null,
    payload,
    sealer,
  });

  assert.equal(stored.format, 'symmetric-v1');
  const parsed = JSON.parse(stored.envelope);
  assert.equal(parsed.key_version, 3);
  assert.ok(parsed.nonce, 'the symmetric envelope still carries its nonce');
  assert.ok(parsed.ciphertext, 'and its ciphertext');
  assert.equal(sealer.calls.length, 0, 'the public key sealer must not be used');
});

test('a sealed account stores sealed bytes and the key they were sealed to', async () => {
  const sealer = markingSealer();
  const stored = await sealMessageForStore({
    format: 'sealed-v1',
    accountId: 'acc-1',
    accountKey: new Uint8Array(32).fill(7),
    keyVersion: 4,
    publicKey: 'cHVibGljLWtleQ',
    payload,
    sealer,
  });

  assert.equal(stored.format, 'sealed-v1');
  const parsed = JSON.parse(stored.envelope);
  assert.equal(parsed.format, 'sealed-v1');
  assert.equal(parsed.key_version, 4);
  assert.equal(parsed.public_key, 'cHVibGljLWtleQ');
  assert.equal(parsed.sealed, btoa(String.fromCharCode(1, 2, 3, 4)));
  assert.equal(sealer.calls.length, 1);
  assert.equal(sealer.calls[0].publicKey, 'cHVibGljLWtleQ');
});

test('a sealed account with no public key fails instead of falling back', async () => {
  await assert.rejects(
    () =>
      sealMessageForStore({
        format: 'sealed-v1',
        accountId: 'acc-1',
        accountKey: new Uint8Array(32).fill(7),
        keyVersion: 4,
        publicKey: null,
        payload,
        sealer: markingSealer(),
      }),
    /sealed-v1 but no public key sealer/,
  );
});

test('a sealed account with no sealer fails instead of falling back', async () => {
  await assert.rejects(
    () =>
      sealMessageForStore({
        format: 'sealed-v1',
        accountId: 'acc-1',
        accountKey: new Uint8Array(32).fill(7),
        keyVersion: 4,
        publicKey: 'cHVibGljLWtleQ',
        payload,
      }),
    /sealed-v1 but no public key sealer/,
  );
});
