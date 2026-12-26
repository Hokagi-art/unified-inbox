/**
 * Which envelope an account's messages are stored in, and the cutover rule around it.
 *
 * The plan's rule is that an account flips to the sealed format only when every active device has
 * published a public key, and never before. Two facts decide it, and both live in the database: the
 * account's `seal_format`, and whether any active device is still missing a public key.
 *
 * Nothing here seals anything. It answers the question "may this account's next message be sealed to
 * its public key", which is the decision the ingest path has to make before it touches the crypto.
 */

export type SealFormat = 'symmetric-v1' | 'sealed-v1';

/**
 * A key that would move a sealed account onto a pair that another device does not hold.
 *
 * Thrown rather than returned, so a caller cannot store it by accident: the account's key is what
 * every stored message is sealed to, and a second key silently leaves the other device able to read
 * nothing that arrives after it. The message is a sentence, because it is what the app logs and what
 * a person reads when their device is refused.
 */
export class DeviceKeyConflictError extends Error {
  readonly code = 'device_key_conflict';

  constructor() {
    super(
      'this device sent a different account key, and another device still holds the key this ' +
        'account is sealed to: storing it would leave that device unable to read what arrives next. ' +
        'This device does not hold the account key. Pair it again from a device that does, so it ' +
        'receives the account pair.',
    );
    this.name = 'DeviceKeyConflictError';
  }
}

interface FormatRow {
  seal_format: string | null;
}

interface CountRow {
  missing: number;
}

/**
 * The format an account is stored in.
 *
 * A missing row is treated as the symmetric format: an account that does not exist yet cannot have
 * published a key, and a wrong answer towards sealing would produce messages no device can open.
 */
export async function sealFormatFor(db: D1Database, accountId: string): Promise<SealFormat> {
  const row = await db
    .prepare('SELECT seal_format FROM accounts WHERE id = ?1')
    .bind(accountId)
    .first<FormatRow>();
  return row?.seal_format === 'sealed-v1' ? 'sealed-v1' : 'symmetric-v1';
}

/** The public key stored for an account at a key version, or null when none is published. */
export async function accountPublicKey(
  db: D1Database,
  accountId: string,
  keyVersion: number,
): Promise<string | null> {
  const row = await db
    .prepare('SELECT public_key FROM account_keys WHERE account_id = ?1 AND key_version = ?2')
    .bind(accountId, keyVersion)
    .first<{ public_key: string | null }>();
  return row?.public_key ?? null;
}

/** How many active devices of this account have not published a public key. */
export async function devicesWithoutPublicKey(db: D1Database, accountId: string): Promise<number> {
  const row = await db
    .prepare(
      `SELECT COUNT(*) AS missing FROM devices
        WHERE account_id = ?1 AND revoked = 0 AND public_key IS NULL`,
    )
    .bind(accountId)
    .first<CountRow>();
  return Number(row?.missing ?? 0);
}

/** The public key the account's stored messages are sealed to, or null when none is recorded. */
async function accountSealedPublicKey(db: D1Database, accountId: string): Promise<string | null> {
  const row = await db
    .prepare(
      'SELECT public_key FROM account_keys WHERE account_id = ?1 AND public_key IS NOT NULL LIMIT 1',
    )
    .bind(accountId)
    .first<{ public_key: string | null }>();
  return row?.public_key ?? null;
}

/**
 * Record the public half a device published, and flip the account when it was the last one missing.
 *
 * Returns the account's format after the call, so the caller can say what happened rather than
 * assume. A device that publishes again keeps the newest key: a device re-installs and draws a new
 * pair, and refusing the new one would leave it unable to open anything sealed after the change.
 *
 * Once the account is sealed, that freedom stops at the account's edge: a key that differs from the
 * one the account is sealed to is refused while another active device still holds the old key,
 * because storing it would move the account off that device without telling anyone. The single-device
 * case above still passes, because there is no other device to strand.
 */
export async function recordDevicePublicKey(
  db: D1Database,
  accountId: string,
  deviceId: string,
  publicKey: string,
  at: string,
): Promise<SealFormat> {
  if (publicKey.trim() === '') {
    throw new Error('a device public key cannot be empty');
  }

  if ((await sealFormatFor(db, accountId)) === 'sealed-v1') {
    const accountKey = await accountSealedPublicKey(db, accountId);
    if (accountKey !== null && accountKey !== publicKey) {
      const holder = await db
        .prepare(
          `SELECT id FROM devices
            WHERE account_id = ?1 AND revoked = 0 AND public_key = ?2 AND id <> ?3
            LIMIT 1`,
        )
        .bind(accountId, accountKey, deviceId)
        .first<{ id: string }>();
      if (holder) throw new DeviceKeyConflictError();
    }
  }

  await db
    .prepare('UPDATE devices SET public_key = ?3, public_key_at = ?4 WHERE account_id = ?1 AND id = ?2')
    .bind(accountId, deviceId, publicKey, at)
    .run();

  // The ingest path reads the key it seals to from the account's key row, so the key a device
  // publishes has to land there too. Every version carries it: the pair belongs to the account and
  // does not change when the message key rotates.
  await db
    .prepare('UPDATE account_keys SET public_key = ?2 WHERE account_id = ?1')
    .bind(accountId, publicKey)
    .run();

  const missing = await devicesWithoutPublicKey(db, accountId);
  if (missing > 0) {
    return sealFormatFor(db, accountId);
  }
  await db
    .prepare("UPDATE accounts SET seal_format = 'sealed-v1' WHERE id = ?1 AND seal_format IS NULL")
    .bind(accountId)
    .run();
  return sealFormatFor(db, accountId);
}

/**
 * Take the account back to the symmetric format, for a device that has to be added again.
 *
 * The cutover is one way in normal use, but not after a reset: the account keeps its id, the devices
 * re-pair, and the new devices publish new keys. Until they all have, nothing may be sealed to a key
 * that a current device cannot open.
 */
export async function resetSealFormat(db: D1Database, accountId: string): Promise<void> {
  await db.prepare('UPDATE accounts SET seal_format = NULL WHERE id = ?1').bind(accountId).run();
  // Tickets minted by a device that held the old pair are worthless once the pair is gone, and the
  // wrapped key on them is key material with nothing left to open it. Burn them and drop the blob.
  await db
    .prepare(
      `UPDATE pairings SET burned_at = ?2, key_blob = NULL
        WHERE account_id = ?1 AND claimed_at IS NULL AND burned_at IS NULL`,
    )
    .bind(accountId, new Date().toISOString())
    .run();
  await db
    .prepare('UPDATE devices SET public_key = NULL, public_key_at = NULL WHERE account_id = ?1')
    .bind(accountId)
    .run();
}
