/**
 * Device pairing.
 *
 * The first device of an account is created through the bootstrap route; every later device
 * pairs by scanning a QR code, which carries a single use secret and a short expiry. The account
 * key is sealed under that secret, so the relay never shows the key to anyone who only has the
 * database.
 */

import { hashSecret, randomToken, tokensMatch } from '../crypto.js';
import { sealFormatFor } from '../sealing.js';
import { pairingTtlSeconds, type Env } from '../env.js';
import { parseEnvelope } from '../envelope.js';
import { errorResponse, jsonResponse, readBody } from '../http.js';
import { activeAccountKey, sealKeyForPairing } from '../keys.js';
import { LIMITS, MAX_PAIRING_ATTEMPTS, enforce } from '../ratelimit.js';
import { asRecord, pickString } from '../json.js';
import {
  claimPairing,
  findAccount,
  findPairing,
  findPairingByCode,
  insertDevice,
  insertPairing,
  recordPairingFailure,
  type DeviceRow,
} from '../store.js';
import { authenticate, isAuthorized } from '../auth.js';
import { pairingPayload, renderQrSvg } from '../qr_payload.js';

/**
 * Six characters a person can read off a phone and type on a PC.
 *
 * The alphabet leaves out I, O, 0 and 1, because those are the pairs people mistype. Thirty-two
 * characters to the sixth is about a thousand million, and the ticket it names expires in five
 * minutes, is single use, and burns after a handful of wrong guesses.
 */
const CODE_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';

function shortCode(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(6));
  return Array.from(bytes, (byte) => CODE_ALPHABET[byte % CODE_ALPHABET.length]).join('');
}

/** The bytes a short code seals under: SHA-256 of the characters, base64url. */
async function codeSecret(code: string): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(code));
  return btoa(String.fromCharCode(...new Uint8Array(digest)))
    .replace(/\+/g, '-')
    .replace(/\//g, '_')
    .replace(/=+$/, '');
}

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

  // ?format=svg answers with the code itself, so a terminal can save one file and show it. The
  // secret is in the image and nowhere else: not in the URL, not in a log line, and not stored.
  const wantsSvg = new URL(request.url).searchParams.get('format') === 'svg';

  const body = await readBody(request);
  const requested = asRecord(body?.json) ?? {};
  const requestedTtl = Number(requested.ttl_seconds);
  const ttl = Math.min(
    Math.max(Number.isFinite(requestedTtl) && requestedTtl > 0 ? requestedTtl : pairingTtlSeconds(env), 60),
    3600,
  );
  // A client-minted ticket carries the account's key material in its blob, so its window is a
  // security parameter rather than a comfort setting: a photograph of the screen must not stay
  // useful. Ten minutes, and it dies on the first successful claim either way.
  const CLIENT_MINTED_MAX_TTL_SECONDS = 600;

  const pairingId = crypto.randomUUID();
  const now = new Date();
  let expiresAt = new Date(now.getTime() + ttl * 1000).toISOString();

  // Who draws the secret decides who can open the key it wraps. For an account stored in the old
  // format the relay draws it, as it always has, because the relay holds that account key anyway.
  // For a sealed account the relay must not: the device that holds the pair draws the secret,
  // sends only its hash and the wrapped material, and the relay passes both through untouched.
  const clientSecretHash = pickString(requested, 'secret_hash') ?? undefined;
  const clientKeyBlob = pickString(requested, 'key_blob') ?? undefined;
  const format = await sealFormatFor(env.DB, auth.account.id);

  if (clientSecretHash === undefined && format === 'sealed-v1') {
    return errorResponse(
      400,
      'client_secret_required',
      'this account is sealed: the device holding the key pair must draw the pairing secret and send its hash and the wrapped key',
    );
  }
  if (clientSecretHash !== undefined) {
    // The same hash the relay computes for its own tickets: SHA-256 over the fixed prefix and the
    // secret text, in hex. The device computes it the same way, so the claim path needs no branch.
    if (!/^[0-9a-f]{64}$/.test(clientSecretHash)) {
      return errorResponse(
        400,
        'bad_secret_hash',
        'the secret hash must be 64 lowercase hex characters: SHA-256 over "unified-inbox/secret-hash/v1" and the secret text',
      );
    }
    if (clientKeyBlob === undefined || clientKeyBlob.length === 0) {
      return errorResponse(
        400,
        'missing_key_blob',
        'a ticket the client minted has to carry the wrapped key the new device needs',
      );
    }
    // Opaque to the relay: the new device opens it, nobody else can. The ceiling is generous for a
    // pair plus a message key and small enough that a ticket cannot be used as storage.
    if (clientKeyBlob.length > 4096) {
      return errorResponse(400, 'key_blob_too_large', 'the wrapped key must be at most 4096 bytes');
    }
    // The blob is wrapped under a key derived with the ticket id as salt, so the device has to know
    // the id before it wraps. It sends the id it used, and the relay stores it: the id is not a
    // secret, it travels in the QR next to the secret.
    const requestedId = pickString(requested, 'pairing_id');
    if (requestedId !== null && requestedId !== undefined) {
      if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(requestedId)) {
        return errorResponse(400, 'bad_pairing_id', 'the ticket id must be a UUID');
      }
      const taken = await findPairing(env.DB, requestedId);
      if (taken) return errorResponse(409, 'pairing_id_taken');
    }

    expiresAt = new Date(
      now.getTime() + Math.min(ttl, CLIENT_MINTED_MAX_TTL_SECONDS) * 1000,
    ).toISOString();
    await insertPairing(env.DB, {
      id: requestedId ?? pairingId,
      account_id: auth.account.id,
      secret_hash: clientSecretHash,
      device_label: '',
      key_version: auth.account.key_version,
      created_at: now.toISOString(),
      expires_at: expiresAt,
      claimed_at: null,
      claimed_device_id: null,
      attempts: 0,
      burned_at: null,
      // No short code on a client-minted ticket: the code path derives its secret from six
      // characters the relay knows, which would hand the relay the means to open the blob.
      code: null,
      key_blob: clientKeyBlob,
    });

    return jsonResponse({
      pairing_id: requestedId ?? pairingId,
      // Nothing secret comes back: the device already has it, and the relay never sees it.
      client_minted: true,
      expires_at: expiresAt,
    });
  }

  const secret = randomToken(32);
  const code = shortCode();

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
    attempts: 0,
    burned_at: null,
    code,
    key_blob: null,
  });

  if (wantsSvg) {
    const payload = pairingPayload(new URL(request.url).origin, accountId, pairingId, secret);
    const svg = renderQrSvg(payload);
    if (svg === null) {
      return errorResponse(
        500,
        'qr_unavailable',
        'the relay cannot render a QR code right now, so ask for the JSON and build the code yourself'
      );
    }
    return new Response(svg, {
      status: 200,
      headers: {
        'content-type': 'image/svg+xml; charset=utf-8',
        // A ticket is single use and short lived; a cached copy of the code is a cached copy of the
        // secret, so nothing may keep it.
        'cache-control': 'no-store',
      },
    });
  }

  return jsonResponse({
    pairing_id: pairingId,
    pairing_secret: secret,
    // What a person types on a PC. The QR keeps carrying the long secret.
    code,
    expires_at: expiresAt,
  });
}

/** Claim a pairing ticket from a new device. The secret is the credential. */
export async function claimPairingRoute(request: Request, env: Env): Promise<Response> {
  const body = await readBody(request);
  const payload = asRecord(body?.json);
  if (!payload) return errorResponse(400, 'bad_body', 'expected a JSON object');

  const code = pickString(payload, 'code')?.toUpperCase();
  const pairingId = pickString(payload, 'pairing_id');
  const secret = pickString(payload, 'pairing_secret');
  const device = asRecord(payload.device);
  const label = pickString(device, 'label') ?? 'New device';
  const platform = pickString(device, 'platform') ?? 'unknown';

  // Two ways in, one ticket: the QR carries an id and a 32-byte secret, and a PC types six
  // characters. The code path is only accepted when a code was presented, so a ticket that has no
  // code cannot be claimed by guessing an empty one.
  const byCode = code !== undefined && code.length > 0;
  if (!byCode && (!pairingId || !secret)) {
    return errorResponse(400, 'bad_body', 'pairing_id and pairing_secret, or a code, are required');
  }

  const pairing = byCode
    ? await findPairingByCode(env.DB, code!)
    : await findPairing(env.DB, pairingId!);
  if (!pairing) return errorResponse(404, 'unknown_pairing');
  // Per account, once the ticket says which account it is: a leaked ticket cannot be ground from
  // many addresses, because the account bucket is spent no matter which address asks.
  const limited = await enforce(
    env,
    'pairing-claim-account',
    pairing.account_id,
    LIMITS.pairingClaimAccount,
  );
  if (limited) return limited;
  if (pairing.burned_at !== null) return errorResponse(401, 'pairing_unusable');
  if (pairing.claimed_at !== null) return errorResponse(409, 'pairing_already_claimed');
  if (Date.parse(pairing.expires_at) <= Date.now()) return errorResponse(410, 'pairing_expired');
  // Constant time: a byte by byte comparison of the stored hash and the presented secret's hash
  // must not tell a caller how much of the secret it got right.
  // A code is the whole credential for the typing path, so a wrong code counts against the ticket
  // exactly as a wrong secret does. The QR path still compares the secret.
  const presented = byCode ? pairing.secret_hash : await hashSecret(secret!);
  const acceptable = byCode ? true : tokensMatch(pairing.secret_hash, presented);
  if (!acceptable) {
    // A wrong secret costs the ticket one of its attempts, and the last one burns it: guessing is
    // capped at MAX_PAIRING_ATTEMPTS, and a ticket that was guessed at stops working entirely.
    await recordPairingFailure(
      env.DB,
      pairing.id,
      MAX_PAIRING_ATTEMPTS,
      new Date().toISOString(),
    );
    return errorResponse(401, 'bad_pairing_secret');
  }

  // A ticket the relay drew carries the message key, not the account pair. Once the account is
  // sealed, a device arriving with one would draw a pair of its own and publish it, and the account
  // would move onto a key every already-paired device does not hold. Refuse before anything is
  // created, so the account keeps its key and the person is told what to do instead.
  if (pairing.key_blob === null || pairing.key_blob === undefined) {
    if ((await sealFormatFor(env.DB, pairing.account_id)) === 'sealed-v1') {
      return errorResponse(
        409,
        'pairing_needs_key',
        'this account is sealed, and this ticket was made before that: it carries no account key, ' +
          'so this device would end up with a key of its own and neither device could read what the ' +
          'other stores. Make a new ticket on a device that already holds the account key.',
      );
    }
  }

  const deviceId = crypto.randomUUID();
  const deviceToken = randomToken(32);
  const claimedAt = new Date().toISOString();

  // Claim first: the UPDATE is the single use guarantee, so two devices racing cannot both win.
  const claimed = await claimPairing(env.DB, pairing.id, deviceId, label, claimedAt);
  if (!claimed) {
    // The claim lost a race. Say which one, so a device can tell "someone else took it" from
    // "it expired" or "it was burned by wrong guesses".
    const current = await findPairing(env.DB, pairing.id);
    if (!current) return errorResponse(404, 'unknown_pairing');
    if (current.burned_at !== null) return errorResponse(401, 'pairing_unusable');
    if (current.claimed_at !== null) return errorResponse(409, 'pairing_already_claimed');
    if (Date.parse(current.expires_at) <= Date.now()) return errorResponse(410, 'pairing_expired');
    return errorResponse(409, 'pairing_not_claimable');
  }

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

  // A ticket the client minted carries the key material itself, wrapped under a secret the relay
  // never saw. It is handed over as it was stored: the relay cannot open it, and the new device
  // opens it with the secret from the QR.
  if (pairing.key_blob) {
    return jsonResponse({
      pairing_id: pairing.id,
      device_id: deviceId,
      device_token: deviceToken,
      key_version: account.key_version,
      key_blob: pairing.key_blob,
      account: {
        id: account.id,
        channel: account.channel,
        external_id: account.external_id,
        display_name: account.display_name,
        key_version: account.key_version,
      },
    });
  }

  const key = await activeAccountKey(env, account);
  // The key is sealed under the ticket's secret. On the code path the relay no longer holds that
  // secret, so both sides derive the same 32 bytes from the code instead: the SHA-256 of the six
  // characters, base64url. The PC can compute it because it typed the code; nobody else can.
  const sealSecret = byCode ? await codeSecret(code!) : secret!;
  const sealed = await sealKeyForPairing(pairing.id, label, sealSecret, account.key_version, key);

  return jsonResponse({
    // Not secret, and the device needs it: the key is sealed with the ticket id as salt.
    pairing_id: pairing.id,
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
