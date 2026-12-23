/**
 * Account bootstrap.
 *
 * A brand new account needs one device before pairing can happen at all. That first device is
 * created here, behind the `BOOTSTRAP_TOKEN` secret, and it receives the account key sealed under
 * its own new device token.
 */

import { randomBytes, hashSecret, randomToken } from '../crypto.js';
import { messageTtlHours, type Env } from '../env.js';
import { parseEnvelope } from '../envelope.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { asRecord, pickString } from '../json.js';
import { isChannel } from '../channels/index.js';
import { sealKeyForDevice, wrapAccountKey } from '../keys.js';
import { verifyBootstrapToken } from '../signature.js';
import {
  findAccountByExternalId,
  insertAccount,
  insertAccountKey,
  insertDevice,
} from '../store.js';

/** Create an account and its first device. */
export async function createAccountRoute(request: Request, env: Env): Promise<Response> {
  // Either header works: `x-bootstrap-token` for curl, or a bearer token for clients whose HTTP
  // layer only knows how to send an Authorization header.
  const headerToken = request.headers.get('x-bootstrap-token');
  const bearer = request.headers.get('authorization');
  const bearerToken = bearer?.toLowerCase().startsWith('bearer ')
    ? bearer.slice('bearer '.length).trim()
    : null;
  const authorized =
    verifyBootstrapToken(env.BOOTSTRAP_TOKEN, headerToken) ||
    (bearerToken !== null && verifyBootstrapToken(env.BOOTSTRAP_TOKEN, bearerToken));
  if (!authorized) {
    return errorResponse(401, 'bad_bootstrap_token');
  }

  const body = await readBody(request);
  const payload = asRecord(body?.json);
  if (!payload) return errorResponse(400, 'bad_body', 'expected a JSON object');

  const channel = pickString(payload, 'channel');
  const externalId = pickString(payload, 'external_id');
  const displayName = pickString(payload, 'display_name') ?? externalId ?? 'Account';
  const device = asRecord(payload.device);
  const label = pickString(device, 'label') ?? 'First device';
  const platform = pickString(device, 'platform') ?? 'unknown';

  if (!channel || !isChannel(channel)) {
    return errorResponse(
      400,
      'bad_channel',
      'channel must be one of whatsapp, messenger, instagram, tiktok, telegram',
    );
  }
  if (!externalId) {
    return errorResponse(400, 'bad_body', 'external_id is required');
  }

  const existing = await findAccountByExternalId(env.DB, channel, externalId);
  if (existing) {
    return errorResponse(
      409,
      'account_exists',
      'an account with that provider id is already configured',
    );
  }

  const accountId = crypto.randomUUID();
  const keyVersion = 1;
  const key = randomBytes(32);
  const now = new Date().toISOString();
  const retention = messageTtlHours(env);

  await insertAccount(env.DB, {
    id: accountId,
    channel,
    external_id: externalId,
    display_name: displayName,
    key_version: keyVersion,
    retention_hours: retention,
    created_at: now,
  });
  await insertAccountKey(env.DB, {
    account_id: accountId,
    key_version: keyVersion,
    key_envelope: await wrapAccountKey(env, accountId, keyVersion, key),
    created_at: now,
    retire_at: null,
  });

  const deviceId = crypto.randomUUID();
  const deviceToken = randomToken(32);
  await insertDevice(env.DB, {
    id: deviceId,
    account_id: accountId,
    label,
    platform,
    token_hash: await hashSecret(deviceToken),
    key_version: keyVersion,
    last_seq: 0,
    revoked: 0,
    created_at: now,
    last_seen_at: now,
  });

  const sealed = await sealKeyForDevice(accountId, deviceId, deviceToken, keyVersion, key);

  return jsonResponse({
    account: {
      id: accountId,
      channel,
      external_id: externalId,
      display_name: displayName,
      key_version: keyVersion,
      retention_hours: retention,
      created_at: now,
    },
    device_id: deviceId,
    device_token: deviceToken,
    key_version: keyVersion,
    sealed_key: parseEnvelope(sealed),
  });
}
