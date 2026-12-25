/**
 * The Worker's side of the sealing ABI.
 *
 * The crypto crate is compiled to wasm and called through this wrapper, so the relay never grows a
 * second implementation of the envelope format. The module exports a flat ABI: length-prefixed
 * results, a `last_error` for the reason a call failed, and one import, `env.host_random`, which is
 * `crypto.getRandomValues`.
 *
 * Nothing here opens what it seals: the Worker holds no private key, which is the point.
 */

import type { PublicKeySealer } from './seal_payload.js';

/** The exports this wrapper needs from the wasm module. */
export interface CryptoWasmExports {
  memory: WebAssembly.Memory;
  alloc(length: number): number;
  dealloc(ptr: number, length: number): void;
  free_result(ptr: number): void;
  last_error(): number;
  seal_to(
    publicKeyPtr: number,
    contextPtr: number,
    contextLen: number,
    plaintextPtr: number,
    plaintextLen: number,
  ): number;
  open_with(
    secretPtr: number,
    contextPtr: number,
    contextLen: number,
    sealedPtr: number,
    sealedLen: number,
  ): number;
  public_key_of(secretPtr: number): number;
  generate_secret(): number;
}

/** The imports the module needs. One function, and it must be the host's CSPRNG. */
export function cryptoWasmImports(): WebAssembly.Imports {
  // The memory is not known until the instance exists, so the import reads it from the instance it
  // was given. The closure below is replaced by `bindMemory` at instantiation time.
  return {
    env: {
      host_random: (ptr: number, len: number) => {
        const memory = boundMemory;
        if (!memory) {
          return 1;
        }
        crypto.getRandomValues(new Uint8Array(memory.buffer, ptr, len));
        return 0;
      },
    },
  };
}

let boundMemory: WebAssembly.Memory | null = null;

/** Point the import at this instance's memory. Call once, right after instantiation. */
export function bindMemory(memory: WebAssembly.Memory): void {
  boundMemory = memory;
}

/** Raised when the wasm module refuses a call. */
export class SealingError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SealingError';
  }
}

/** Copy bytes into the module's memory. */
function put(wasm: CryptoWasmExports, bytes: Uint8Array): { ptr: number; len: number } {
  const ptr = wasm.alloc(bytes.length);
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  return { ptr, len: bytes.length };
}

/** Read a length-prefixed result and free it. Throws with the module's own reason on a null. */
function take(wasm: CryptoWasmExports, ptr: number): Uint8Array {
  if (ptr === 0) {
    const errorPtr = wasm.last_error();
    const message = new TextDecoder().decode(read(wasm, errorPtr));
    throw new SealingError(message || 'the sealing module failed without a reason');
  }
  return read(wasm, ptr);
}

function read(wasm: CryptoWasmExports, ptr: number): Uint8Array {
  const view = new DataView(wasm.memory.buffer);
  const len = view.getUint32(ptr, true);
  const body = new Uint8Array(wasm.memory.buffer, ptr + 4, len).slice();
  wasm.free_result(ptr);
  return body;
}

/** The context string every relay-sealed payload carries, so a blob cannot be replayed elsewhere. */
export const INGEST_CONTEXT = 'ingest-v1';

/** A sealer backed by the wasm module. */
export function sealerFromWasm(wasm: CryptoWasmExports): PublicKeySealer {
  return {
    async seal(publicKey: string, plaintext: Uint8Array): Promise<Uint8Array> {
      const key = decodePublicKey(publicKey);
      if (key.length !== 32) {
        throw new SealingError(`a public key must be 32 bytes, got ${key.length}`);
      }
      const context = new TextEncoder().encode(INGEST_CONTEXT);
      const k = put(wasm, key);
      const c = put(wasm, context);
      const p = put(wasm, plaintext);
      try {
        return take(
          wasm,
          wasm.seal_to(k.ptr, c.ptr, c.len, p.ptr, p.len),
        );
      } finally {
        wasm.dealloc(k.ptr, k.len);
        wasm.dealloc(c.ptr, c.len);
        wasm.dealloc(p.ptr, p.len);
      }
    },
  };
}

/** Public keys travel as base64url text; this is the one place that is decoded. */
export function decodePublicKey(text: string): Uint8Array {
  const normalised = text.replace(/-/g, '+').replace(/_/g, '/');
  const padded = normalised + '='.repeat((4 - (normalised.length % 4)) % 4);
  const binary = atob(padded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}
