/**
 * Sealing a payload for an account, in whichever format that account is in.
 *
 * The cutover rule lives in `sealing.ts`. This is the step after it: given the decision, produce the
 * bytes that go into the store. Two shapes are possible and only one of them exists today:
 *
 * - `symmetric-v1`: the relay seals with the account key it holds, and can open it again. This is
 *   what every account is in now.
 * - `sealed-v1`: the relay seals to the account's public key and cannot open the result. The sealer
 *   is a caller-supplied function rather than a direct call, because the implementation is the
 *   crypto crate compiled to wasm, and the relay must not grow a second implementation of the format
 *   in JavaScript while that is being wired.
 *
 * Until the wasm sealer exists, an account that reaches `sealed-v1` gets an error rather than a
 * message sealed the old way: writing a message the person was told is sealed, in a format the relay
 * can read, is worse than failing the ingest loudly.
 */

import type { SealFormat } from './sealing.js';

/** Seals bytes to an account's public key. Cannot be implemented by opening the result. */
export interface PublicKeySealer {
  /** The bytes to store, or a thrown error if sealing is not available. */
  seal(publicKey: string, plaintext: Uint8Array): Promise<Uint8Array>;
}

/** The sealer the Worker registered, if any. */
let registered: PublicKeySealer | null = null;

/**
 * Register the sealer the relay uses.
 *
 * The Worker calls this once at start with the wasm-backed sealer. Tests call it with a fake. Until
 * something registers one, an account in the sealed format fails loudly rather than being written
 * in a format the relay can read.
 */
export function setPublicKeySealer(sealer: PublicKeySealer | null): void {
  registered = sealer;
}

/** The registered sealer, or null. */
export function publicKeySealer(): PublicKeySealer | null {
  return registered;
}

/** What a sealed payload carries besides the ciphertext. */
export interface SealedPayload {
  format: SealFormat;
  /** The key version the payload was sealed under. */
  keyVersion: number;
  /** The public key it was sealed to, empty on the symmetric path. */
  publicKey: string;
  bytes: Uint8Array;
}

/** Raised when an account is in the sealed format but no sealer is available. */
export class SealerUnavailable extends Error {
  constructor(accountId: string) {
    super(`account ${accountId} is sealed-v1 but no public key sealer is configured`);
    this.name = 'SealerUnavailable';
  }
}

/**
 * Seal one payload for an account.
 *
 * `symmetric` is the existing path, passed in rather than imported so this module has no opinion
 * about how the old envelope is built.
 */
export async function sealForAccount(
  format: SealFormat,
  accountId: string,
  publicKey: string | null,
  keyVersion: number,
  plaintext: Uint8Array,
  options: {
    symmetric: (bytes: Uint8Array) => Promise<Uint8Array>;
    sealer?: PublicKeySealer | undefined;
  },
): Promise<SealedPayload> {
  if (format === 'symmetric-v1') {
    return {
      format,
      keyVersion,
      publicKey: '',
      bytes: await options.symmetric(plaintext),
    };
  }
  if (!publicKey) {
    throw new SealerUnavailable(accountId);
  }
  const sealer = options.sealer;
  if (!sealer) {
    throw new SealerUnavailable(accountId);
  }
  return {
    format,
    keyVersion,
    publicKey,
    bytes: await sealer.seal(publicKey, plaintext),
  };
}
