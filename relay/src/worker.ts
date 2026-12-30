/**
 * The Worker entry point.
 *
 * Two jobs happen here and nowhere else: the sealing module is instantiated once per isolate, and
 * the relay's sealer is registered with it. Everything after that is `index.ts`, which the tests
 * import directly, so a test can exercise the routes without a wasm module and this file can stay
 * the only place that needs one.
 *
 * `sealing_module.wasm` is built, not committed: `npm run build:wasm` writes it from the crypto
 * crate. A Worker that cannot load it still serves health and every unsealed account; an account
 * that has flipped to the sealed format fails with `SealerUnavailable` rather than falling back to
 * a format its devices cannot open.
 */

import sealingModule from './sealing_module.wasm';
import qrModule from './qr_module.wasm';

import handler from './index.js';
export { DeviceSocket } from './socket_object.js';
import { sealerFromWasm } from './seal_wasm.js';
import { setPublicKeySealer } from './seal_payload.js';
import { instantiateCryptoWasm } from './wasm_loader.js';
import { setQrRenderer } from './qr_payload.js';
import type { Env } from './env.js';

/**
 * The QR renderer, from the wasm module built from the same crate the app draws its pairing screen
 * with. It returns an SVG, or null when the payload cannot be encoded, and the route answers 500
 * rather than shipping a code that will not scan.
 */
function registerQrRenderer(module: WebAssembly.Module): void {
  const instance = new WebAssembly.Instance(module, {});
  const exports = instance.exports as {
    alloc: (len: number) => number;
    dealloc: (pointer: number, len: number) => void;
    render_svg: (pointer: number, len: number) => bigint;
    memory: WebAssembly.Memory;
  };
  setQrRenderer((payload: string) => {
    const bytes = new TextEncoder().encode(payload);
    const pointer = exports.alloc(bytes.length);
    new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
    const packed = exports.render_svg(pointer, bytes.length);
    exports.dealloc(pointer, bytes.length);
    const outPointer = Number(packed >> 32n);
    const outLength = Number(packed & 0xffffffffn);
    const text = new TextDecoder().decode(
      new Uint8Array(exports.memory.buffer, outPointer, outLength)
    );
    return text.startsWith('error:') ? null : text;
  });
}

const qrRegistration: Promise<void> = Promise.resolve().then(() => {
  registerQrRenderer(qrModule as unknown as WebAssembly.Module);
});

const registration: Promise<void> = instantiateCryptoWasm(sealingModule)
  .then((exports) => {
    setPublicKeySealer(sealerFromWasm(exports));
  })
  .catch((error: unknown) => {
    const message = error instanceof Error ? error.message : String(error);
    console.error('the sealing module did not load', message);
  });

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    await Promise.all([registration, qrRegistration]);
    return handler.fetch(request, env);
  },

  async scheduled(
    controller: ScheduledController,
    env: Env,
    ctx: ExecutionContext,
  ): Promise<void> {
    await registration;
    return handler.scheduled(controller, env, ctx);
  },
} satisfies ExportedHandler<Env>;
