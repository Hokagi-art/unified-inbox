/**
 * Device pairing.
 *
 * The first device of an account is created through the bootstrap route; every later device
 * pairs by scanning a QR code, which carries a single use secret and a short expiry. The account
 * key is sealed under that secret, so the relay never shows the key to anyone who only has the
 * database.
 */

import { hashSecret, randomToken, tokensMatch } from '../crypto.js';
import { pairingTtlSeconds, type Env } from '../env.js';
import { parseEnvelope } from '../envelope.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { activeAccountKey, sealKeyForPairing } from '../keys.js';
import { asRecord, pickString } from '../json.js';
import {
  claimPairing,
  findAccount,
  findPairing,
  insertDevice,
  insertPairing,
  type DeviceRow,
} from '../store.js';
import { authenticate, isAuthorized } from '../auth.js';

/** Create a pairing ticket for an account. Requires an authenticated device. */
export async function createPairingRoute(
  request: Request,
  env: Env,
  accountId: string,
): Promise<Response> {
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) return auth;
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device belongs to another account');
  }

  const body = await readBody(request);
  const requested = asRecord(body?.json) ?? {};
  const requestedTtl = Number(requested.ttl_seconds);
  const ttl = Math.min(
    Math.max(Number.isFinite(requestedTtl) && requestedTtl > 0 ? requestedTtl : pairingTtlSeconds(env), 60),
    3600,
  );

  const pairingId = crypto.randomUUID();
  const secret = randomToken(32);
  const now = new Date();
  const expiresAt = new Date(now.getTime() + ttl * 1000).toISOString();

  await insertPairing(env.DB, {
    id: pairingId,
    account_id: auth.account.id,
    secret_hash: await hashSecret(secret),
    device_label: '',
    key_version: auth.account.key_version,
    created_at: now.toISOString(),
    expires_at: expiresAt,
    claimed_at: null,
    claimed_device_id: null,
  });

  return jsonResponse({ pairing_id: pairingId, pairing_secret: secret, expires_at: expiresAt });
}

/** Claim a pairing ticket from a new device. The secret is the credential. */
export async function claimPairingRoute(request: Request, env: Env): Promise<Response> {
  const body = await readBody(request);
  const payload = asRecord(body?.json);
  if (!payload) return errorResponse(400, 'bad_body', 'expected a JSON object');

  const pairingId = pickString(payload, 'pairing_id');
  const secret = pickString(payload, 'pairing_secret');
  const device = asRecord(payload.device);
  const label = pickString(device, 'label') ?? 'New device';
  const platform = pickString(device, 'platform') ?? 'unknown';
  if (!pairingId || !secret) {
    return errorResponse(400, 'bad_body', 'pairing_id and pairing_secret are required');
  }

  const pairing = await findPairing(env.DB, pairingId);
  if (!pairing) return errorResponse(404, 'unknown_pairing');
  if (pairing.claimed_at !== null) return errorResponse(409, 'pairing_already_claimed');
  if (Date.parse(pairing.expires_at) <= Date.now()) return errorResponse(410, 'pairing_expired');
  // Constant time: a byte by byte comparison of the stored hash and the presented secret's hash
  // must not tell a caller how much of the secret it got right.
  if (!tokensMatch(pairing.secret_hash, await hashSecret(secret))) {
    return errorResponse(401, 'bad_pairing_secret');
  }

  const deviceId = crypto.randomUUID();
  const deviceToken = randomToken(32);
  const claimedAt = new Date().toISOString();

  // Claim first: the UPDATE is the single use guarantee, so two devices racing cannot both win.
  const claimed = await claimPairing(env.DB, pairingId, deviceId, label, claimedAt);
  if (!claimed) return errorResponse(409, 'pairing_already_claimed');

  const deviceRow: DeviceRow = {
    id: deviceId,
    account_id: pairing.account_id,
    label,
    platform,
    token_hash: await hashSecret(deviceToken),
    key_version: pairing.key_version,
    last_seq: 0,
    revoked: 0,
    created_at: claimedAt,
    last_seen_at: claimedAt,
  };
  await insertDevice(env.DB, deviceRow);

  const account = await findAccount(env.DB, pairing.account_id);
  if (!account) return errorResponse(404, 'account_missing');
  const key = await activeAccountKey(env, account);
  const sealed = await sealKeyForPairing(pairingId, label, secret, account.key_version, key);

  return jsonResponse({
    device_id: deviceId,
    device_token: deviceToken,
    key_version: account.key_version,
    sealed_key: parseEnvelope(sealed),
    // The QR payload only carries ids, so the claiming device learns which channel and provider
    // account it just joined from here.
    account: {
      id: account.id,
      channel: account.channel,
      external_id: account.external_id,
      display_name: account.display_name,
      key_version: account.key_version,
    },
  });
}
