/**
 * Webhook authentication.
 *
 * Every check here decides whether a stranger can put a message in someone's inbox, so every
 * comparison is constant time and every failure is a rejection rather than a warning.
 */

import { constantTimeEqual, utf8 } from './bytes.js';
import { hmacSha256Base64, hmacSha256Hex, signaturesMatch, tokensMatch } from './crypto.js';

/**
 * True when a configured secret can authenticate anything.
 *
 * A Worker secret that was never set is `undefined` at runtime, and `utf8(undefined)` encodes the
 * string "undefined", so an unset secret used to authenticate a request that sent that literal.
 * An unset or blank secret now rejects everything instead.
 */
export function secretConfigured(secret: string | undefined | null): secret is string {
  return typeof secret === 'string' && secret.trim().length > 0;
}

/** Result of looking at a Meta style GET handshake. */
export type HandshakeResult =
  | { kind: 'challenge'; challenge: string }
  | { kind: 'reject' }
  | { kind: 'not-a-handshake' };

/** Meta's `hub.*` handshake: echo the challenge when the verify token matches. */
export function metaHandshake(params: URLSearchParams, verifyToken: string): HandshakeResult {
  if (params.get('hub.mode') !== 'subscribe') {
    return { kind: 'not-a-handshake' };
  }
  if (!secretConfigured(verifyToken)) {
    return { kind: 'reject' };
  }
  const provided = params.get('hub.verify_token') ?? '';
  if (!tokensMatch(verifyToken, provided)) {
    return { kind: 'reject' };
  }
  return { kind: 'challenge', challenge: params.get('hub.challenge') ?? '' };
}

/**
 * Verify Meta's `X-Hub-Signature-256` header.
 *
 * The signature covers the raw bytes, so the caller must pass the body exactly as received.
 */
export async function verifyMetaSignature(
  appSecret: string,
  rawBody: Uint8Array,
  header: string | null,
): Promise<boolean> {
  if (!header || !secretConfigured(appSecret)) return false;
  const trimmed = header.trim();
  const provided = trimmed.toLowerCase().startsWith('sha256=')
    ? trimmed.slice('sha256='.length)
    : trimmed;
  if (provided.length === 0) return false;
  const expected = await hmacSha256Hex(appSecret, rawBody);
  return signaturesMatch(expected, provided);
}

/**
 * Verify TikTok's `TikTok-Signature` header.
 *
 * The signed string is `<timestamp>.<raw body>` and the signature is base64 HMAC-SHA256. The
 * timestamp is checked against `nowSeconds` so a captured delivery cannot be replayed later.
 * Confirm the header name and this scheme against current TikTok documentation before shipping;
 * `docs/channels/tiktok.md` records that this is the part to check.
 */
export async function verifyTikTokSignature(
  appSecret: string,
  rawBody: Uint8Array,
  header: string | null,
  nowSeconds: number,
  maxAgeSeconds = 300,
): Promise<boolean> {
  if (!header || !secretConfigured(appSecret)) return false;
  let timestamp: string | null = null;
  let signature: string | null = null;
  for (const part of header.split(',')) {
    // Split on the first '=' only: a base64 signature ends with '=' padding of its own.
    const separator = part.indexOf('=');
    if (separator < 0) continue;
    const key = part.slice(0, separator).trim();
    const value = part.slice(separator + 1).trim();
    if (key === 't' && value.length > 0) timestamp = value;
    if (key === 's' && value.length > 0) signature = value;
  }
  if (!timestamp || !signature) return false;
  const issuedAt = Number.parseInt(timestamp, 10);
  if (!Number.isFinite(issuedAt)) return false;
  if (Math.abs(nowSeconds - issuedAt) > maxAgeSeconds) return false;

  const signed = `${timestamp}.${new TextDecoder().decode(rawBody)}`;
  const expected = await hmacSha256Base64(appSecret, utf8(signed));
  // Base64 is case sensitive, so this one cannot use the hex comparison.
  return constantTimeEqual(expected, signature);
}

/** Verify Telegram's `X-Telegram-Bot-Api-Secret-Token` header. */
export function verifyTelegramSecret(expected: string, header: string | null): boolean {
  if (!header || !secretConfigured(expected)) return false;
  return constantTimeEqual(expected, header);
}

/** Verify the bootstrap token that creates the first device of an account. */
export function verifyBootstrapToken(expected: string, header: string | null): boolean {
  if (!header || !secretConfigured(expected)) return false;
  return constantTimeEqual(expected, header);
}
