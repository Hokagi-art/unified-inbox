/**
 * The sealer the relay uses, driven by the wasm build of the crypto crate.
 *
 * The test needs a built module. It looks in the path the build writes to and skips with a reason
 * when it is not there, rather than failing a test run that never asked for a wasm build:
 *
 *   cargo build -p unified-crypto --target wasm32-unknown-unknown --release
 *   WASM=../target/wasm32-unknown-unknown/release/unified_crypto.wasm npm test
 */

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { bindMemory, cryptoWasmImports, decodePublicKey, sealerFromWasm } from '../dist/seal_wasm.js';

const here = dirname(fileURLToPath(import.meta.url));
const candidates = [
  process.env.WASM,
  join(here, '..', '..', 'target', 'wasm32-unknown-unknown', 'release', 'unified_crypto.wasm'),
  join(here, '..', 'wasm', 'unified_crypto.wasm'),
].filter(Boolean);

const path = candidates.find((candidate) => candidate && existsSync(candidate));

async function load() {
  const bytes = readFileSync(path);
  const { instance } = await WebAssembly.instantiate(bytes, cryptoWasmImports());
  bindMemory(instance.exports.memory);
  return instance.exports;
}

test('the sealer seals to a public key and the module opens it', { skip: !path && 'no wasm build' }, async () => {
  const wasm = await load();
  const sealer = sealerFromWasm(wasm);

  // The module can also draw a pair, which is how this test gets a public key without a device.
  const secretPtr = wasm.generate_secret();
  assert.notEqual(secretPtr, 0);
  const view = new DataView(wasm.memory.buffer);
  const len = view.getUint32(secretPtr, true);
  const secret = new Uint8Array(wasm.memory.buffer, secretPtr + 4, len).slice();
  wasm.free_result(secretPtr);
  assert.equal(secret.length, 32);

  const publicPtr = wasm.public_key_of(putBytes(wasm, secret));
  const publicLen = new DataView(wasm.memory.buffer).getUint32(publicPtr, true);
  const publicKey = new Uint8Array(wasm.memory.buffer, publicPtr + 4, publicLen).slice();
  wasm.free_result(publicPtr);
  assert.equal(publicKey.length, 32);

  const plaintext = new TextEncoder().encode('a message the relay must not be able to read');
  const sealed = await sealer.seal(toBase64Url(publicKey), plaintext);
  assert.ok(sealed.length > plaintext.length, 'the sealed bytes carry the ephemeral key and nonce');

  // Opening it with the module proves the format matches what the crate writes, not just that
  // something came back.
  const openedPtr = wasm.open_with(
    putBytes(wasm, secret),
    putBytes(wasm, new TextEncoder().encode('ingest-v1')),
    9,
    putBytes(wasm, sealed),
    sealed.length,
  );
  assert.notEqual(openedPtr, 0, 'the module could not open what the sealer produced');
  const openedLen = new DataView(wasm.memory.buffer).getUint32(openedPtr, true);
  const opened = new Uint8Array(wasm.memory.buffer, openedPtr + 4, openedLen).slice();
  wasm.free_result(openedPtr);
  assert.deepEqual(opened, plaintext);
});

test('a key that is not 32 bytes is refused before the module is called', { skip: !path && 'no wasm build' }, async () => {
  const wasm = await load();
  const sealer = sealerFromWasm(wasm);
  await assert.rejects(
    () => sealer.seal(toBase64Url(new Uint8Array(8)), new Uint8Array(4)),
    /32 bytes/,
  );
});

test('base64url public keys decode to the bytes they name', () => {
  const raw = Uint8Array.from({ length: 32 }, (_, i) => i);
  assert.deepEqual(decodePublicKey(toBase64Url(raw)), raw);
});

function putBytes(wasm, bytes) {
  const ptr = wasm.alloc(bytes.length);
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  return ptr;
}

function toBase64Url(bytes) {
  let binary = '';
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}
