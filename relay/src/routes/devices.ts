/**
 * Device list, key hand out and revocation.
 *
 * Revoking a device rotates the account key. The revoked device keeps whatever it already has
 * locally, because it holds the old key, and receives nothing new: its token stops working and
 * the new key is never sealed for it.
 */

import type { Env } from '../env.js';
import { fromBase64Url } from '../bytes.js';
import { parseEnvelope } from '../envelope.js';
import { errorResponse, jsonResponse } from '../http.js';
import { LIMITS, enforce } from '../ratelimit.js';
import { activeAccountKey, sealKeyForDevice, storeDerivedAccountKey } from '../keys.js';
import { DeviceKeyConflictError, devicesWithoutPublicKey, recordDevicePublicKey } from '../sealing.js';
import { authenticate, bearerToken, isAuthorized } from '../auth.js';
import { findDevice, listDevices, revokeDevice } from '../store.js';

/** List the devices of an account. */
export async function listDevicesRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const devices = await listDevices(env.DB, accountId);
  return jsonResponse({
    devices: devices.map((device) => ({
      device_id: device.id,
      label: device.label,
      platform: device.platform,
      last_seq: device.last_seq,
      last_seen_at: device.last_seen_at,
      revoked: device.revoked !== 0,
      key_version: device.key_version,
    })),
  });
}

/** Revoke a device and hand the caller the new key version. */
export async function revokeDeviceRoute(
  request: Request,
  env: Env,
  accountId: string,
  deviceId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }
  if (deviceId === auth.device.id) {
    return errorResponse(400, 'cannot_revoke_self', 'revoke this device from another device');
  }

  const target = await findDevice(env.DB, deviceId);
  if (!target || target.account_id !== accountId) {
    return errorResponse(404, 'unknown_device');
  }

  const revoked = await revokeDevice(env.DB, accountId, deviceId);
  if (!revoked) return errorResponse(404, 'unknown_device');

  const token = bearerToken(request);
  if (!token) return errorResponse(401, 'missing_token');

  // The client derives the next message key from its master and sends it here; the relay wraps it
  // for each device. A rotation without one is refused rather than filled in with a random key,
  // because a random key here is exactly what breaks recovery from the phrase.
  const body = await request.json().catch(() => null) as { new_key?: string } | null;
  if (!body || typeof body.new_key !== 'string' || body.new_key.length === 0) {
    return errorResponse(400, 'missing_new_key', 'the client must send the next message key');
  }
  let newKey: Uint8Array;
  try {
    newKey = fromBase64Url(body.new_key);
  } catch {
    return errorResponse(400, 'invalid_new_key', 'new_key must be base64url');
  }
  if (newKey.length !== 32) {
    return errorResponse(400, 'invalid_new_key', 'new_key must be 32 bytes');
  }

  const rotated = await storeDerivedAccountKey(env, auth.account, newKey, auth.account.retention_hours);
  const sealed = await sealKeyForDevice(
    accountId,
    auth.device.id,
    token,
    rotated.version,
    rotated.key,
  );

  return jsonResponse({
    key_version: rotated.version,
    sealed_key: parseEnvelope(sealed),
  });
}

/** Hand the current account key to the calling device, sealed under its own token. */
export async function keysRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const token = bearerToken(request);
  if (!token) return errorResponse(401, 'missing_token');

  // Per account as well as per address (the address limit is in the router): a stolen device
  // token cannot be used to hammer the key endpoint either.
  const limited = await enforce(env, 'keys-account', auth.account.id, LIMITS.keysAccount);
  if (limited) return limited;

  const key = await activeAccountKey(env, auth.account);
  const sealed = await sealKeyForDevice(
    accountId,
    auth.device.id,
    token,
    auth.account.key_version,
    key,
  );
  return jsonResponse({
    key_version: auth.account.key_version,
    sealed_key: parseEnvelope(sealed),
  });
}

/**
 * Record the public half of the account key pair a device holds.
 *
 * The device draws the pair, or receives it when it pairs, and publishes only the public half; the
 * relay needs that half to seal inbound payloads for storage and never sees the private one. The
 * account flips to the sealed format on the publish that leaves no active device without a key, so
 * the answer carries the format after the call: the caller learns what happened, and a device that
 * still cannot open sealed messages is visible in `devices_missing_public_key` rather than implied.
 */
export async function publishPublicKeyRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const body = (await request.json().catch(() => null)) as { public_key?: unknown } | null;
  const text = body?.public_key;
  if (typeof text !== 'string' || text.length === 0) {
    return errorResponse(400, 'missing_public_key', 'the device must send its public key');
  }
  let key: Uint8Array;
  try {
    key = fromBase64Url(text);
  } catch {
    return errorResponse(400, 'bad_public_key', 'the public key must be base64url text');
  }
  if (key.length !== 32) {
    return errorResponse(400, 'bad_public_key', `a public key is 32 bytes, got ${key.length}`);
  }

  let format;
  try {
    format = await recordDevicePublicKey(
      env.DB,
      accountId,
      auth.device.id,
      text,
      new Date().toISOString(),
    );
  } catch (error) {
    // A refusal is a fact about this device, not a server fault: it does not hold the account key,
    // and the sentence in the error says what to do about it.
    if (error instanceof DeviceKeyConflictError) {
      return errorResponse(409, error.code, error.message);
    }
    throw error;
  }
  return jsonResponse({
    seal_format: format,
    devices_missing_public_key: await devicesWithoutPublicKey(env.DB, accountId),
  });
}
