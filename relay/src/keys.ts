/**
 * Account key handling on the relay.
 *
 * The relay holds each account key wrapped under `MASTER_KEY`. It unwraps one only while handling
 * a request that needs it: sealing an inbound event, or handing the key to a paired device. That
 * is the honest limit of this design, and `docs/security-model.md` says so.
 */

import { fromBase64Url, utf8 } from './bytes.js';
import { randomBytes } from './crypto.js';
import type { Env } from './env.js';
import {
  DEVICE_KEY_WRAP_INFO,
  MASTER_WRAP_INFO,
  PAIRING_WRAP_INFO,
  deviceContext,
  masterContext,
  pairingContext,
  parseEnvelope,
  sealWithAccountKey,
  unwrapSecret,
  wrapSecret,
  type SealedEnvelope,
} from './envelope.js';
import { masterKeyBytes } from './crypto.js';
import {
  findAccountKey,
  insertAccountKey,
  scheduleKeyRetirement,
  setAccountKeyVersion,
  type AccountRow,
} from './store.js';

/** Wrap an account key under the Worker's master key. */
export async function wrapAccountKey(
  env: Env,
  accountId: string,
  keyVersion: number,
  key: Uint8Array,
): Promise<string> {
  const envelope = await wrapSecret({
    secret: masterKeyBytes(env.MASTER_KEY),
    salt: accountId,
    info: MASTER_WRAP_INFO,
    context: masterContext(accountId, keyVersion),
    keyVersion,
    plaintext: key,
  });
  return JSON.stringify(envelope);
}

/** Unwrap an account key that was stored under the master key. */
export async function unwrapAccountKey(
  env: Env,
  accountId: string,
  keyVersion: number,
  stored: string,
): Promise<Uint8Array> {
  return unwrapSecret({
    secret: masterKeyBytes(env.MASTER_KEY),
    salt: accountId,
    info: MASTER_WRAP_INFO,
    context: masterContext(accountId, keyVersion),
    envelope: parseEnvelope(stored),
  });
}

/** Load and unwrap the active key of an account. */
export async function activeAccountKey(env: Env, account: AccountRow): Promise<Uint8Array> {
  const row = await findAccountKey(env.DB, account.id, account.key_version);
  if (!row) {
    throw new Error(`account ${account.id} has no key version ${account.key_version}`);
  }
  return unwrapAccountKey(env, account.id, row.key_version, row.key_envelope);
}

/**
 * Store the next key version the client derived, wrap it, and make it active.
 *
 * The relay does not mint this key. The client holds a master key that never rotates and derives
 * each version's message key from it with HKDF, so a recovery phrase that wraps the master keeps
 * working across every rotation. If the relay drew a random key here, the phrase would go stale on
 * the first revocation and a later restore would open a key nothing is written with any more.
 *
 * What this does not change: the relay still receives the key in order to wrap it for each device
 * and to seal inbound payloads, so it can still read messages. The split makes recovery correct; it
 * does not make the system end to end encrypted.
 */
export async function storeDerivedAccountKey(
  env: Env,
  account: AccountRow,
  key: Uint8Array,
  retentionHours: number,
): Promise<{ key: Uint8Array; version: number }> {
  if (key.length !== 32) {
    throw new Error(`a message key must be 32 bytes, got ${key.length}`);
  }
  const version = account.key_version + 1;
  const now = new Date();
  await insertAccountKey(env.DB, {
    account_id: account.id,
    key_version: version,
    key_envelope: await wrapAccountKey(env, account.id, version, key),
    created_at: now.toISOString(),
    retire_at: null,
  });
  // A new message key version must keep the account's public key, or ingest would find no key to
  // seal to on an account that is already sealed.
  await env.DB
    .prepare(
      `UPDATE account_keys SET public_key = (
         SELECT public_key FROM account_keys
          WHERE account_id = ?1 AND public_key IS NOT NULL
          ORDER BY key_version DESC LIMIT 1)
        WHERE account_id = ?1 AND key_version = ?2`,
    )
    .bind(account.id, version)
    .run();
  await setAccountKeyVersion(env.DB, account.id, version);
  await scheduleKeyRetirement(
    env.DB,
    account.id,
    version,
    new Date(now.getTime() + retentionHours * 3600 * 1000).toISOString(),
  );
  return { key, version };
}

/** Seal the account key for a device, under a key derived from that device's token. */
export async function sealKeyForDevice(
  accountId: string,
  deviceId: string,
  deviceToken: string,
  keyVersion: number,
  key: Uint8Array,
): Promise<SealedEnvelope> {
  return wrapSecret({
    secret: utf8(deviceToken),
    salt: accountId,
    info: DEVICE_KEY_WRAP_INFO,
    context: deviceContext(accountId, deviceId),
    keyVersion,
    plaintext: key,
  });
}

/**
 * Seal the account key for a device that is claiming a pairing ticket.
 *
 * The pairing secret is 32 random bytes carried base64url in the QR code. The KDF input is the
 * decoded bytes, which is what the Rust `unwrap_account_key` expects; using the base64 text would
 * produce a different subkey and the new device could not open it.
 */
export async function sealKeyForPairing(
  pairingId: string,
  deviceLabel: string,
  pairingSecret: string,
  keyVersion: number,
  key: Uint8Array,
): Promise<SealedEnvelope> {
  return wrapSecret({
    secret: fromBase64Url(pairingSecret),
    salt: pairingId,
    info: PAIRING_WRAP_INFO,
    context: pairingContext(pairingId, deviceLabel),
    keyVersion,
    plaintext: key,
  });
}

/** Seal one normalized event for storage. */
export async function sealEvent(
  accountKey: Uint8Array,
  keyVersion: number,
  context: string,
  payload: unknown,
): Promise<SealedEnvelope> {
  return sealWithAccountKey(accountKey, keyVersion, context, utf8(JSON.stringify(payload)));
}
