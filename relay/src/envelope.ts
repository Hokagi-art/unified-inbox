/**
 * Sealed envelopes, the one ciphertext format in this project.
 *
 * Wire format (JSON):
 *
 * ```json
 * { "v": 1, "alg": "aes256_gcm", "key_version": 1, "nonce": "<b64url>", "ciphertext": "<b64url>" }
 * ```
 *
 * Byte layout that both sides must reproduce exactly:
 *
 * - subkey      = HKDF-SHA256(ikm = account key, salt = empty, info = context)
 * - header      = [v, alg_id, key_version as 4 byte big endian]   (alg_id: xchacha=1, aes=2)
 * - associated  = utf8(context) || 0x00 || header
 * - nonce       = 12 random bytes for AES-256-GCM, 24 for XChaCha20-Poly1305
 *
 * `docs/relay-api.md` states the same layout for the Rust side. The Rust `unified-crypto`
 * crate implements it in `envelope.rs`; changing one side without the other breaks every
 * stored message.
 */

import { concat, fromBase64Url, toBase64Url, uint32BigEndian, utf8 } from './bytes.js';
import { aesGcmOpen, aesGcmSeal, hkdf, randomBytes } from './crypto.js';

/** Envelope format version. */
export const ENVELOPE_VERSION = 1;

/** Algorithm name as it appears on the wire. */
export type Algorithm = 'aes256_gcm' | 'xchacha20_poly1305';

/** Numeric algorithm ids, mirrored in Rust as `Algorithm::id()`. */
export const ALGORITHM_IDS: Record<Algorithm, number> = {
  xchacha20_poly1305: 1,
  aes256_gcm: 2,
};

/** Nonce length per algorithm. */
export const NONCE_LENGTHS: Record<Algorithm, number> = {
  xchacha20_poly1305: 24,
  aes256_gcm: 12,
};

/** Associated data context for stored messages. Matches the Rust constant. */
export const RELAY_MESSAGE_CONTEXT = 'relay-message-v1';

/** HKDF info for wrapping the account key under the pairing secret. */
export const PAIRING_WRAP_INFO = 'unified-inbox/pairing-wrap/v1';

/** HKDF info for wrapping the account key under a device token. */
export const DEVICE_KEY_WRAP_INFO = 'unified-inbox/device-key-wrap/v1';

/** Associated data context for the pairing wrap. Matches `pairing_context` in Rust. */
export function pairingContext(pairingId: string, deviceLabel: string): string {
  return `pairing:${pairingId}:${deviceLabel}`;
}

/** Associated data context for the device token wrap. Matches `device_context` in Rust. */
export function deviceContext(accountId: string, deviceId: string): string {
  return `device-key:${accountId}:${deviceId}`;
}

/** HKDF info for wrapping an account key under the Worker's master key. Relay side only. */
export const MASTER_WRAP_INFO = 'unified-inbox/master-key-wrap/v1';

/** Associated data context for the master key wrap. */
export function masterContext(accountId: string, keyVersion: number): string {
  return `master-key:${accountId}:${keyVersion}`;
}

/** A sealed envelope. */
export interface SealedEnvelope {
  v: number;
  alg: Algorithm;
  key_version: number;
  nonce: string;
  ciphertext: string;
}

/** Build the header bytes covered by the associated data. */
export function envelopeHeader(envelope: Pick<SealedEnvelope, 'v' | 'alg' | 'key_version'>): Uint8Array {
  return concat(
    new Uint8Array([envelope.v, ALGORITHM_IDS[envelope.alg]]),
    uint32BigEndian(envelope.key_version),
  );
}

/** Build the associated data for a context and an envelope header. */
export function envelopeAad(
  context: string,
  envelope: Pick<SealedEnvelope, 'v' | 'alg' | 'key_version'>,
): Uint8Array {
  return concat(utf8(context), new Uint8Array([0]), envelopeHeader(envelope));
}

/** Derive the per-context subkey from an account key. */
export async function deriveContextKey(accountKey: Uint8Array, context: string): Promise<Uint8Array> {
  return hkdf(accountKey, new Uint8Array(0), context);
}

/** Seal bytes with an already derived subkey. */
export async function sealWithSubkey(
  subkey: Uint8Array,
  keyVersion: number,
  context: string,
  plaintext: Uint8Array,
): Promise<SealedEnvelope> {
  const header = { v: ENVELOPE_VERSION, alg: 'aes256_gcm' as Algorithm, key_version: keyVersion };
  const nonce = randomBytes(NONCE_LENGTHS.aes256_gcm);
  const ciphertext = await aesGcmSeal(subkey, nonce, envelopeAad(context, header), plaintext);
  return {
    v: header.v,
    alg: header.alg,
    key_version: header.key_version,
    nonce: toBase64Url(nonce),
    ciphertext: toBase64Url(ciphertext),
  };
}

/** Seal with the account key, deriving the subkey from the context. */
export async function sealWithAccountKey(
  accountKey: Uint8Array,
  keyVersion: number,
  context: string,
  plaintext: Uint8Array,
): Promise<SealedEnvelope> {
  const subkey = await deriveContextKey(accountKey, context);
  return sealWithSubkey(subkey, keyVersion, context, plaintext);
}

/** Open with an already derived subkey. Throws when the envelope was tampered with. */
export async function openWithSubkey(
  subkey: Uint8Array,
  context: string,
  envelope: SealedEnvelope,
): Promise<Uint8Array> {
  const parsed = parseEnvelope(envelope);
  if (parsed.alg !== 'aes256_gcm') {
    throw new Error(`the relay only opens aes256_gcm envelopes, got ${parsed.alg}`);
  }
  return aesGcmOpen(
    subkey,
    fromBase64Url(parsed.nonce),
    envelopeAad(context, parsed),
    fromBase64Url(parsed.ciphertext),
  );
}

/** Open with the account key. */
export async function openWithAccountKey(
  accountKey: Uint8Array,
  context: string,
  envelope: SealedEnvelope,
): Promise<Uint8Array> {
  const subkey = await deriveContextKey(accountKey, context);
  return openWithSubkey(subkey, context, envelope);
}

/**
 * Wrap a secret under another secret.
 *
 * Used three times: the master key wrapping an account key, a pairing secret wrapping an
 * account key, and a device token wrapping an account key after a rotation. In each case the
 * salt is the identifier of the thing the secret belongs to.
 */
export async function wrapSecret(params: {
  secret: Uint8Array;
  salt: string;
  info: string;
  context: string;
  keyVersion: number;
  plaintext: Uint8Array;
}): Promise<SealedEnvelope> {
  const subkey = await hkdf(params.secret, utf8(params.salt), params.info);
  return sealWithSubkey(subkey, params.keyVersion, params.context, params.plaintext);
}

/** Unwrap a secret that was wrapped with [`wrapSecret`]. */
export async function unwrapSecret(params: {
  secret: Uint8Array;
  salt: string;
  info: string;
  context: string;
  envelope: SealedEnvelope;
}): Promise<Uint8Array> {
  const subkey = await hkdf(params.secret, utf8(params.salt), params.info);
  return openWithSubkey(subkey, params.context, params.envelope);
}

/** Parse and validate an envelope, whether it arrived as JSON text or as an object. */
export function parseEnvelope(input: SealedEnvelope | string): SealedEnvelope {
  const value = typeof input === 'string' ? (JSON.parse(input) as unknown) : input;
  if (typeof value !== 'object' || value === null) {
    throw new Error('envelope is not an object');
  }
  const candidate = value as Partial<SealedEnvelope>;
  if (candidate.v !== ENVELOPE_VERSION) {
    throw new Error(`unsupported envelope version ${String(candidate.v)}`);
  }
  if (candidate.alg !== 'aes256_gcm' && candidate.alg !== 'xchacha20_poly1305') {
    throw new Error(`unknown envelope algorithm ${String(candidate.alg)}`);
  }
  if (typeof candidate.key_version !== 'number' || candidate.key_version < 1) {
    throw new Error('envelope has no key version');
  }
  if (typeof candidate.nonce !== 'string' || typeof candidate.ciphertext !== 'string') {
    throw new Error('envelope is missing its nonce or ciphertext');
  }
  if (fromBase64Url(candidate.nonce).length !== NONCE_LENGTHS[candidate.alg]) {
    throw new Error('envelope nonce has the wrong length');
  }
  return {
    v: candidate.v,
    alg: candidate.alg,
    key_version: candidate.key_version,
    nonce: candidate.nonce,
    ciphertext: candidate.ciphertext,
  };
}

/** Serialize an envelope for storage. */
export function serializeEnvelope(envelope: SealedEnvelope): string {
  return JSON.stringify(parseEnvelope(envelope));
}
