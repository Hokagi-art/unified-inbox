/**
 * WebCrypto primitives.
 *
 * Everything here runs on the standard WebCrypto API, so the same code works in `wrangler dev`
 * and in the Node test runner. There is no XChaCha20 in WebCrypto, which is why the relay uses
 * AES-256-GCM envelopes; devices can open both algorithms.
 */

import { concat, fromUtf8, toBase64, toBase64Url, utf8 } from './bytes.js';

/** Random bytes from the platform CSPRNG. */
export function randomBytes(length: number): Uint8Array {
  const out = new Uint8Array(length);
  crypto.getRandomValues(out);
  return out;
}

/** A random base64url token. */
export function randomToken(length = 32): string {
  return toBase64Url(randomBytes(length));
}

/** Lowercase hex SHA-256. */
export async function sha256Hex(input: Uint8Array | string): Promise<string> {
  const bytes = typeof input === 'string' ? utf8(input) : input;
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return toHex(new Uint8Array(digest));
}

/** Hex encode. */
export function toHex(bytes: Uint8Array): string {
  let out = '';
  for (const byte of bytes) {
    out += byte.toString(16).padStart(2, '0');
  }
  return out;
}

/** Hex decode, for the master key. */
export function fromHex(text: string): Uint8Array {
  const clean = text.trim();
  if (clean.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(clean)) {
    throw new Error('hex input is malformed');
  }
  const out = new Uint8Array(clean.length / 2);
  for (let index = 0; index < out.length; index += 1) {
    out[index] = Number.parseInt(clean.slice(index * 2, index * 2 + 2), 16);
  }
  return out;
}

/**
 * HKDF-SHA256.
 *
 * `salt` may be empty; the Rust side passes `None` for the same result, because HKDF treats an
 * absent salt as a string of zeroes of the hash length, which is what WebCrypto does with an
 * empty salt.
 */
export async function hkdf(
  ikm: Uint8Array,
  salt: Uint8Array,
  info: string,
  length = 32,
): Promise<Uint8Array> {
  const key = await crypto.subtle.importKey('raw', ikm, 'HKDF', false, ['deriveBits']);
  const bits = await crypto.subtle.deriveBits(
    { name: 'HKDF', hash: 'SHA-256', salt, info: utf8(info) },
    key,
    length * 8,
  );
  return new Uint8Array(bits);
}

/** AES-256-GCM encrypt. */
export async function aesGcmSeal(
  key: Uint8Array,
  nonce: Uint8Array,
  aad: Uint8Array,
  plaintext: Uint8Array,
): Promise<Uint8Array> {
  const cryptoKey = await crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['encrypt']);
  const sealed = await crypto.subtle.encrypt(
    { name: 'AES-GCM', iv: nonce, additionalData: aad, tagLength: 128 },
    cryptoKey,
    plaintext,
  );
  return new Uint8Array(sealed);
}

/** AES-256-GCM decrypt. Throws when the tag does not verify. */
export async function aesGcmOpen(
  key: Uint8Array,
  nonce: Uint8Array,
  aad: Uint8Array,
  ciphertext: Uint8Array,
): Promise<Uint8Array> {
  const cryptoKey = await crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['decrypt']);
  const opened = await crypto.subtle.decrypt(
    { name: 'AES-GCM', iv: nonce, additionalData: aad, tagLength: 128 },
    cryptoKey,
    ciphertext,
  );
  return new Uint8Array(opened);
}

/** Hex HMAC-SHA256, the shape Meta signs webhooks with. */
export async function hmacSha256Hex(secret: string, body: Uint8Array): Promise<string> {
  return toHex(await hmacSha256(secret, body));
}

/** Base64 HMAC-SHA256, the shape TikTok signs webhooks with. */
export async function hmacSha256Base64(secret: string, body: Uint8Array): Promise<string> {
  return toBase64(await hmacSha256(secret, body));
}

async function hmacSha256(secret: string, body: Uint8Array): Promise<Uint8Array> {
  const key = await crypto.subtle.importKey(
    'raw',
    utf8(secret),
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  );
  const signature = await crypto.subtle.sign('HMAC', key, body);
  return new Uint8Array(signature);
}

/** Compare two signatures without leaking where they differ. */
export function signaturesMatch(expected: string, provided: string): boolean {
  const a = utf8(expected.toLowerCase());
  const b = utf8(provided.trim().toLowerCase());
  if (a.length !== b.length) return false;
  let difference = 0;
  for (let index = 0; index < a.length; index += 1) {
    difference |= a[index]! ^ b[index]!;
  }
  return difference === 0;
}

/** Constant time comparison for opaque tokens and secrets. */
export function tokensMatch(expected: string, provided: string): boolean {
  const a = utf8(expected);
  const b = utf8(provided);
  let difference = a.length ^ b.length;
  const length = Math.max(a.length, b.length);
  for (let index = 0; index < length; index += 1) {
    difference |= (a[index] ?? 0) ^ (b[index] ?? 0);
  }
  return difference === 0;
}

/** Read the 32 byte master key from a base64url or hex secret. */
export function masterKeyBytes(secret: string): Uint8Array {
  const trimmed = secret.trim();
  if (trimmed.length === 64 && /^[0-9a-fA-F]+$/.test(trimmed)) {
    return fromHex(trimmed);
  }
  const bytes = fromBase64UrlSafe(trimmed);
  if (bytes.length !== 32) {
    throw new Error('MASTER_KEY must decode to 32 bytes');
  }
  return bytes;
}

function fromBase64UrlSafe(text: string): Uint8Array {
  const normalized = text.replace(/-/g, '+').replace(/_/g, '/');
  const padded = normalized + '='.repeat((4 - (normalized.length % 4)) % 4);
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

/** Hash a secret for storage. Used for device tokens and pairing secrets. */
export async function hashSecret(secret: string): Promise<string> {
  return sha256Hex(concat(utf8('unified-inbox/secret-hash/v1'), utf8(secret)));
}

/** Decode a UTF-8 string that arrived as bytes. */
export function decodeText(bytes: Uint8Array): string {
  return fromUtf8(bytes);
}

/** Convenience re-export so callers do not import from bytes.ts for the common case. */
export { toBase64Url };
