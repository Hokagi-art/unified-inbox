/**
 * Loading the sealing module, in the Worker and in a test.
 *
 * The Worker imports a `.wasm` file; Node reads one from disk. Both end at the same place: an
 * instance whose exports are the flat ABI in `seal_wasm.ts`. Keeping the instantiation here means
 * the test exercises the loader the Worker uses rather than a copy of it.
 */

import { bindMemory, cryptoWasmImports, type CryptoWasmExports } from './seal_wasm.js';

/** Bytes in Node, a compiled module in the Worker: the bundler hands a `.wasm` import over as one. */
export type CryptoWasmSource = WebAssembly.Module | ArrayBuffer | Uint8Array;

/** Instantiate the crypto module and point its random import at its own memory. */
export async function instantiateCryptoWasm(source: CryptoWasmSource): Promise<CryptoWasmExports> {
  // The two overloads resolve differently at runtime: bytes come back wrapped in `{ instance }`,
  // a compiled module comes back as the instance itself. The runtime dispatches on the argument, so
  // one call covers both and the shape decides how it is read.
  const result: unknown = await WebAssembly.instantiate(source as WebAssembly.Module, cryptoWasmImports());
  const instance = (result as { instance?: WebAssembly.Instance }).instance ?? (result as WebAssembly.Instance);
  const exports = instance.exports as unknown as CryptoWasmExports;
  if (!exports.memory || typeof exports.seal_to !== 'function') {
    throw new Error('the sealing module did not export the ABI this relay expects');
  }
  bindMemory(exports.memory);
  return exports;
}
