// Round-trip the wasm build of the crypto crate the way the relay will call it.
//
// Run from the relay directory: node test/wasm_roundtrip.mjs <path to unified_crypto.wasm>
import { readFileSync } from 'node:fs';

const path = process.argv[2];
if (!path) {
  console.error('usage: node wasm_roundtrip.mjs <unified_crypto.wasm>');
  process.exit(2);
}

const bytes = readFileSync(path);
// The module imports one function: the host random source. In a Worker this is
// crypto.getRandomValues; here it is Node's, filled into the module's own memory.
let wasmMemory = null;
const imports = {
  env: {
    host_random: (ptr, len) => {
      const view = new Uint8Array(wasmMemory.buffer, ptr, len);
      crypto.getRandomValues(view);
      return 0;
    },
  },
};
const { instance } = await WebAssembly.instantiate(bytes, imports);
wasmMemory = instance.exports.memory;
const wasm = instance.exports;

const memory = () => new Uint8Array(wasm.memory.buffer);

/** Read a length-prefixed result and free it. */
function takeResult(ptr) {
  if (ptr === 0) {
    const errorPtr = wasm.last_error();
    const message = new TextDecoder().decode(readResult(errorPtr));
    throw new Error(`call failed: ${message}`);
  }
  return readResult(ptr);
}

function readResult(ptr) {
  const view = new DataView(wasm.memory.buffer);
  const len = view.getUint32(ptr, true);
  const body = memory().slice(ptr + 4, ptr + 4 + len);
  wasm.free_result(ptr);
  return body;
}

/** Copy bytes into wasm memory and return {ptr, len}. */
function put(bytes) {
  const ptr = wasm.alloc(bytes.length);
  memory().set(bytes, ptr);
  return { ptr, len: bytes.length };
}

const context = new TextEncoder().encode('ingest-v1');
const plaintext = new TextEncoder().encode('the relay stores this and cannot read it');

const secret = takeResult(wasm.generate_secret());
const publicKey = takeResult(wasm.public_key_of(put(secret).ptr));

const sealedPtr = wasm.seal_to(
  put(publicKey).ptr,
  put(context).ptr,
  context.length,
  put(plaintext).ptr,
  plaintext.length,
);
const sealed = takeResult(sealedPtr);

const opened = takeResult(
  wasm.open_with(
    put(secret).ptr,
    put(context).ptr,
    context.length,
    put(sealed).ptr,
    sealed.length,
  ),
);

const text = new TextDecoder().decode(opened);
if (text !== 'the relay stores this and cannot read it') {
  throw new Error(`round trip changed the message: ${text}`);
}

// A different context must fail, and the ABI must say so rather than return bytes.
const wrong = new TextEncoder().encode('other-ctx');
const failed = wasm.open_with(
  put(secret).ptr,
  put(wrong).ptr,
  wrong.length,
  put(sealed).ptr,
  sealed.length,
);
if (failed !== 0) {
  throw new Error('a wrong context opened the payload');
}

console.log(
  `ok: sealed ${plaintext.length} bytes into ${sealed.length}, opened it, and a wrong context was refused`,
);
