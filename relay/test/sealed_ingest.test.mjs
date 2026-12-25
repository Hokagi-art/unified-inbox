/**
 * The proof the plan promises: a message that crossed the relay and that the relay cannot open.
 *
 * Nothing here is mocked on the crypto side. The sealing module is the wasm build of the same Rust
 * crate the app uses, loaded through the loader the Worker entry uses, registered as the relay's
 * sealer. The message arrives the way a real one does, through the signed webhook route, and what
 * is asserted is the row the relay itself wrote: the format it recorded, the bytes it stored, that
 * the text is not in them, that the key the relay holds does not open them, and that the account's
 * private key does.
 *
 *   npm run build:wasm && npm test
 */

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { toBase64Url, utf8 } from '../dist/bytes.js';
import { DEVICE_KEY_WRAP_INFO, deviceContext, unwrapSecret } from '../dist/envelope.js';
import { sealerFromWasm } from '../dist/seal_wasm.js';
import { setPublicKeySealer } from '../dist/seal_payload.js';
import { instantiateCryptoWasm } from '../dist/wasm_loader.js';
import { bearer, bootstrapAccount, callJson, makeEnv, postWebhook, rows } from './helpers.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const wasmPath = [
  process.env.WASM,
  join(here, '..', 'src', 'sealing_module.wasm'),
  join(here, '..', '..', 'target', 'wasm32-unknown-unknown', 'release', 'unified_crypto.wasm'),
].find((candidate) => candidate && existsSync(candidate));

const SENTENCE = 'the relay must not be able to read this sentence';

/** Put bytes into the module's memory. */
function put(wasm, bytes) {
  const ptr = wasm.alloc(bytes.length);
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  return ptr;
}

/** Read a length-prefixed result out of the module's memory and free it. */
function take(wasm, ptr) {
  if (ptr === 0) return null;
  const len = new DataView(wasm.memory.buffer).getUint32(ptr, true);
  const bytes = new Uint8Array(wasm.memory.buffer, ptr + 4, len).slice();
  wasm.free_result(ptr);
  return bytes;
}

async function loadedWasm() {
  const wasm = await instantiateCryptoWasm(readFileSync(wasmPath));
  setPublicKeySealer(sealerFromWasm(wasm));
  return wasm;
}

test('a message the relay sealed at ingest is one the relay cannot open', { skip: !wasmPath && 'no wasm build' }, async () => {
  const wasm = await loadedWasm();

  // The account's key pair, drawn here the way a device draws it. Only the public half is published.
  const secret = take(wasm, wasm.generate_secret());
  assert.equal(secret.length, 32);
  const publicKey = take(wasm, wasm.public_key_of(put(wasm, secret)));
  assert.equal(publicKey.length, 32);

  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });

  const published = await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ public_key: toBase64Url(publicKey) }),
  });
  assert.equal(published.status, 200);
  assert.equal(published.body.seal_format, 'sealed-v1');

  const delivered = await postWebhook(env, 'telegram', {
    update_id: 1,
    message: {
      message_id: 77,
      chat: { id: 555, type: 'private', first_name: 'Ahmed' },
      date: 1766400000,
      text: SENTENCE,
    },
  });
  assert.deepEqual(delivered.body, { accepted: 1, duplicates: 0, unresolved: 0, skipped: 0 });

  // What the relay stored. This row is the evidence: the format it recorded, and the bytes.
  const stored = await rows(
    env,
    'SELECT seq, kind, direction, key_version, envelope, provider_message_id FROM messages WHERE account_id = ?1',
    bootstrap.account.id,
  );
  assert.equal(stored.length, 1);
  const row = stored[0];
  console.log('the relay stored:', JSON.stringify(row));

  const envelope = JSON.parse(row.envelope);
  assert.equal(envelope.format, 'sealed-v1', 'the row says which format it is');
  assert.equal(envelope.key_version, 1);
  assert.equal(envelope.public_key, toBase64Url(publicKey));

  // The text is not in the row, in any column.
  for (const [column, value] of Object.entries(row)) {
    assert.equal(
      String(value).includes('read this sentence'),
      false,
      `column ${column} carries the plaintext`,
    );
  }
  const sealed = Buffer.from(envelope.sealed, 'base64');
  assert.equal(sealed.toString('utf8').includes('read this sentence'), false);
  assert.ok(sealed.length > SENTENCE.length, 'the ciphertext carries an ephemeral key and nonce');

  // The key the relay holds for this account - the one it seals inbound payloads with today -
  // does not open this. That is the whole point of the change.
  const relayKey = await unwrapSecret({
    secret: utf8(bootstrap.device_token),
    salt: bootstrap.account.id,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(bootstrap.account.id, bootstrap.device_id),
    envelope: bootstrap.sealed_key,
  });
  assert.equal(relayKey.length, 32);
  const withRelayKey = wasm.open_with(
    put(wasm, relayKey),
    put(wasm, utf8('ingest-v1')),
    9,
    put(wasm, new Uint8Array(sealed)),
    sealed.length,
  );
  assert.equal(withRelayKey, 0, 'the relay key opened a sealed body');

  // The account's private key opens it, so the message did arrive intact and only the account can
  // read it.
  const opened = take(
    wasm,
    wasm.open_with(
      put(wasm, secret),
      put(wasm, utf8('ingest-v1')),
      9,
      put(wasm, new Uint8Array(sealed)),
      sealed.length,
    ),
  );
  assert.ok(opened, 'the account key could not open what the relay sealed');
  const payload = JSON.parse(new TextDecoder().decode(opened));
  assert.equal(payload.kind, 'message');
  assert.equal(payload.event.text, SENTENCE);
  assert.equal(payload.event.kind, 'text');
});

test('the device pulls the sealed envelope, not a body the relay opened first', { skip: !wasmPath && 'no wasm build' }, async () => {
  const wasm = await loadedWasm();
  const secret = take(wasm, wasm.generate_secret());
  const publicKey = take(wasm, wasm.public_key_of(put(wasm, secret)));

  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ public_key: toBase64Url(publicKey) }),
  });
  await postWebhook(env, 'telegram', {
    update_id: 1,
    message: {
      message_id: 78,
      chat: { id: 555, type: 'private', first_name: 'Ahmed' },
      date: 1766400000,
      text: SENTENCE,
    },
  });

  const pulled = await callJson(env, `/v1/accounts/${bootstrap.account.id}/messages`, {
    headers: bearer(bootstrap.device_token),
  });
  assert.equal(pulled.status, 200);
  assert.equal(pulled.body.messages.length, 1);
  const envelope = pulled.body.messages[0].envelope;
  assert.equal(envelope.format, 'sealed-v1');

  const opened = take(
    wasm,
    wasm.open_with(
      put(wasm, secret),
      put(wasm, utf8('ingest-v1')),
      9,
      put(wasm, new Uint8Array(Buffer.from(envelope.sealed, 'base64'))),
      Buffer.from(envelope.sealed, 'base64').length,
    ),
  );
  assert.ok(opened, 'the device could not open what it pulled');
  assert.equal(JSON.parse(new TextDecoder().decode(opened)).event.text, SENTENCE);
});

test('a sealed account with no sealer refuses to store anything rather than fall back', { skip: !wasmPath && 'no wasm build' }, async () => {
  const wasm = await loadedWasm();
  const secret = take(wasm, wasm.generate_secret());
  const publicKey = take(wasm, wasm.public_key_of(put(wasm, secret)));

  const env = makeEnv();
  const bootstrap = await bootstrapAccount(env, { channel: 'telegram', externalId: 'bot-1' });
  await callJson(env, `/v1/accounts/${bootstrap.account.id}/public-key`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(bootstrap.device_token) },
    body: JSON.stringify({ public_key: toBase64Url(publicKey) }),
  });

  // A Worker that could not load its module is in exactly this state.
  setPublicKeySealer(null);
  try {
    const delivered = await postWebhook(env, 'telegram', {
      update_id: 1,
      message: {
        message_id: 79,
        chat: { id: 555, type: 'private', first_name: 'Ahmed' },
        date: 1766400000,
        text: SENTENCE,
      },
    });
    assert.equal(delivered.status, 500, 'a sealed account must not be stored in a readable format');
    const stored = await rows(
      env,
      'SELECT seq FROM messages WHERE account_id = ?1',
      bootstrap.account.id,
    );
    assert.equal(stored.length, 0, 'nothing was written');
  } finally {
    setPublicKeySealer(sealerFromWasm(wasm));
  }
});
