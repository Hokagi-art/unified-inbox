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

import handler from './index.js';
import { sealerFromWasm } from './seal_wasm.js';
import { setPublicKeySealer } from './seal_payload.js';
import { instantiateCryptoWasm } from './wasm_loader.js';
import type { Env } from './env.js';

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
    await registration;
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
