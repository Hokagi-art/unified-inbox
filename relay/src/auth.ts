/**
 * Device authentication.
 *
 * A device presents a bearer token. Only its SHA-256 hash is stored, so a database dump does not
 * hand out working tokens. Revoked devices fail here, which is what makes revocation immediate.
 */

import { errorResponse } from './http.js';
import { hashSecret } from './crypto.js';
import type { Env } from './env.js';
import { findAccount, findDeviceByTokenHash, touchDevice, type AccountRow, type DeviceRow } from './store.js';

/** How stale a stored sighting has to be before another write is worth it. */
const SEEN_GRACE_MS = 5 * 60 * 1000;

/** A device and the account it belongs to. */
export interface AuthContext {
  device: DeviceRow;
  account: AccountRow;
}

/** True when authentication succeeded. */
export function isAuthorized(value: AuthContext | Response): value is AuthContext {
  return !(value instanceof Response);
}

/** Authenticate the request, or return the response to send back. */
export async function authenticate(request: Request, env: Env): Promise<AuthContext | Response> {
  const header = request.headers.get('authorization') ?? '';
  if (!header.toLowerCase().startsWith('bearer ')) {
    return errorResponse(401, 'missing_token', 'Authorization: Bearer <device token> is required');
  }
  const token = header.slice('bearer '.length).trim();
  if (token.length < 20) {
    return errorResponse(401, 'bad_token', 'the device token is too short to be real');
  }

  const device = await findDeviceByTokenHash(env.DB, await hashSecret(token));
  if (!device) {
    return errorResponse(401, 'unknown_device', 'this token does not belong to a device');
  }
  if (device.revoked !== 0) {
    return errorResponse(403, 'device_revoked', 'this device was revoked');
  }

  const account = await findAccount(env.DB, device.account_id);
  if (!account) {
    return errorResponse(404, 'account_missing', 'the account for this device is gone');
  }

  // D1 charges for writes and a device polls every few seconds, so a sighting is only worth
  // recording when the stored one is old enough to say something new.
  const staleBefore = new Date(Date.now() - SEEN_GRACE_MS).toISOString();
  if (!device.last_seen_at || device.last_seen_at < staleBefore) {
    await touchDevice(env.DB, device.id, new Date().toISOString(), staleBefore);
  }
  return { device, account };
}

/** Read the bearer token without verifying it, for the revoke path which re-wraps for the caller. */
export function bearerToken(request: Request): string | null {
  const header = request.headers.get('authorization') ?? '';
  if (!header.toLowerCase().startsWith('bearer ')) return null;
  const token = header.slice('bearer '.length).trim();
  return token.length > 0 ? token : null;
}
