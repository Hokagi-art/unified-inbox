/**
 * The envelope a message is stored in, chosen by the account's format.
 *
 * Two shapes exist. `symmetric-v1` is the existing one: the relay seals with the account key it
 * holds and can open it again. `sealed-v1` is the one the plan moves to: the relay seals to the
 * account's public key, cannot open the result, and the bytes on the wire say so, so a device knows
 * which way to open them.
 *
 * This module only shapes the stored envelope. The decision about which format an account is in
 * lives in `sealing.ts`, and the crypto lives in the Rust crate compiled to wasm.
 */

import { RELAY_MESSAGE_CONTEXT, parseEnvelope } from './envelope.js';
import { sealEvent } from './keys.js';
import { publicKeySealer, sealForAccount, type PublicKeySealer } from './seal_payload.js';
import type { SealFormat } from './sealing.js';

/** What a stored envelope looks like once it is in the database. */
export interface StoredEnvelope {
  /** The text that goes in the `envelope` column. */
  envelope: string;
  /** Which shape it is, for the caller's log and tests. */
  format: SealFormat;
}

/**
 * Seal one normalized event for storage.
 *
 * A sealed account with no public key or no sealer throws rather than falling back: a message the
 * person was told is sealed must never be written in a format the relay can read.
 */
export async function sealMessageForStore(options: {
  format: SealFormat;
  accountId: string;
  accountKey: Uint8Array;
  keyVersion: number;
  publicKey: string | null;
  payload: unknown;
  sealer?: PublicKeySealer | undefined;
}): Promise<StoredEnvelope> {
  const { format, accountId, accountKey, keyVersion, publicKey, payload } = options;
  const sealer = options.sealer ?? publicKeySealer() ?? undefined;

  const sealed = await sealForAccount(
    format,
    accountId,
    publicKey,
    keyVersion,
    new TextEncoder().encode(JSON.stringify(payload)),
    {
      symmetric: async (bytes) => {
        // The existing shape, kept exactly as it was so old readers keep working during the cutover.
        const envelope = await sealEvent(
          accountKey,
          keyVersion,
          RELAY_MESSAGE_CONTEXT,
          JSON.parse(new TextDecoder().decode(bytes)),
        );
        return new TextEncoder().encode(JSON.stringify(envelope));
      },
      sealer,
    },
  );

  if (sealed.format === 'symmetric-v1') {
    return { envelope: new TextDecoder().decode(sealed.bytes), format: sealed.format };
  }

  return {
    envelope: JSON.stringify({
      format: sealed.format,
      key_version: sealed.keyVersion,
      public_key: sealed.publicKey,
      sealed: toBase64(sealed.bytes),
    }),
    format: sealed.format,
  };
}

function toBase64(bytes: Uint8Array): string {
  let binary = '';
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary);
}

/**
 * The envelope as a device receives it.
 *
 * The symmetric shape is validated on the way out, because it has fields a reader relies on. A
 * sealed envelope has none of them: it is the relay's own wrapper around bytes only the account can
 * open, so it passes through unchanged.
 */
export function envelopeForClient(text: string): unknown {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new Error('the stored envelope is not JSON');
  }
  if (parsed && typeof parsed === 'object' && (parsed as { format?: unknown }).format === 'sealed-v1') {
    return parsed;
  }
  return parseEnvelope(text);
}
