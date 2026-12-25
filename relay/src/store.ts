/**
 * Every SQL statement the relay runs.
 *
 * D1 has no transactions across statements, so each write here is a single statement or a
 * `batch`, and the sequence number for a message is assigned inside the INSERT itself.
 */

import type { ChannelName } from './events.js';

/** One account. */
export interface AccountRow {
  id: string;
  channel: ChannelName;
  external_id: string;
  display_name: string;
  key_version: number;
  retention_hours: number;
  created_at: string;
}

/** One account key version, wrapped under the master key. */
export interface AccountKeyRow {
  account_id: string;
  key_version: number;
  key_envelope: string;
  created_at: string;
  retire_at: string | null;
}

/** One paired device. */
export interface DeviceRow {
  id: string;
  account_id: string;
  label: string;
  platform: string;
  token_hash: string;
  key_version: number;
  last_seq: number;
  revoked: number;
  created_at: string;
  last_seen_at: string | null;
}

/** One pairing ticket. */
export interface PairingRow {
  id: string;
  account_id: string;
  secret_hash: string;
  device_label: string;
  key_version: number;
  created_at: string;
  expires_at: string;
  claimed_at: string | null;
  claimed_device_id: string | null;
  /** Wrong secrets presented for this ticket. */
  attempts: number;
  /** Set when too many attempts burned the ticket; it never works again. */
  burned_at: string | null;
  /** Six characters a person can type on a PC. Null on tickets created before this existed. */
  code?: string | null;
  /**
   * Key material wrapped by the device that holds the account pair, for a sealed account.
   *
   * The relay never opens this. Null on the old flow, where the relay seals the account key itself
   * at claim time.
   */
  key_blob?: string | null;
}

/** One stored message. */
export interface MessageRow {
  account_id: string;
  seq: number;
  kind: string;
  dedupe_key: string;
  provider_message_id: string;
  conversation_id: string;
  direction: string;
  key_version: number;
  envelope: string;
  received_at: string;
  expires_at: string;
}

/** Find an account by the provider's own id for it. */
export async function findAccountByExternalId(
  db: D1Database,
  channel: ChannelName,
  externalId: string,
): Promise<AccountRow | null> {
  return db
    .prepare('SELECT * FROM accounts WHERE channel = ?1 AND external_id = ?2')
    .bind(channel, externalId)
    .first<AccountRow>();
}

/** Every account on one channel, for webhooks that do not name the account. */
export async function listAccountsByChannel(
  db: D1Database,
  channel: ChannelName,
): Promise<AccountRow[]> {
  const result = await db
    .prepare('SELECT * FROM accounts WHERE channel = ?1 ORDER BY created_at ASC')
    .bind(channel)
    .all<AccountRow>();
  return result.results ?? [];
}

/** Find an account by the app's id. */
export async function findAccount(db: D1Database, id: string): Promise<AccountRow | null> {
  return db.prepare('SELECT * FROM accounts WHERE id = ?1').bind(id).first<AccountRow>();
}

/** Create an account. */
export async function insertAccount(db: D1Database, account: AccountRow): Promise<void> {
  await db
    .prepare(
      `INSERT INTO accounts (id, channel, external_id, display_name, key_version, retention_hours, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)`,
    )
    .bind(
      account.id,
      account.channel,
      account.external_id,
      account.display_name,
      account.key_version,
      account.retention_hours,
      account.created_at,
    )
    .run();
}

/** Store a wrapped account key version. */
export async function insertAccountKey(db: D1Database, key: AccountKeyRow): Promise<void> {
  await db
    .prepare(
      `INSERT INTO account_keys (account_id, key_version, key_envelope, created_at, retire_at)
       VALUES (?1, ?2, ?3, ?4, ?5)`,
    )
    .bind(key.account_id, key.key_version, key.key_envelope, key.created_at, key.retire_at)
    .run();
}

/** One key version. */
export async function findAccountKey(
  db: D1Database,
  accountId: string,
  version: number,
): Promise<AccountKeyRow | null> {
  return db
    .prepare('SELECT * FROM account_keys WHERE account_id = ?1 AND key_version = ?2')
    .bind(accountId, version)
    .first<AccountKeyRow>();
}

/** The active key version of an account. */
export async function findActiveAccountKey(
  db: D1Database,
  account: AccountRow,
): Promise<AccountKeyRow | null> {
  return findAccountKey(db, account.id, account.key_version);
}

/** Point the account at a new key version. */
export async function setAccountKeyVersion(
  db: D1Database,
  accountId: string,
  version: number,
): Promise<void> {
  await db
    .prepare('UPDATE accounts SET key_version = ?2 WHERE id = ?1')
    .bind(accountId, version)
    .run();
}

/** Store a device. */
export async function insertDevice(db: D1Database, device: DeviceRow): Promise<void> {
  await db
    .prepare(
      `INSERT INTO devices (id, account_id, label, platform, token_hash, key_version, last_seq,
                            revoked, created_at, last_seen_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)`,
    )
    .bind(
      device.id,
      device.account_id,
      device.label,
      device.platform,
      device.token_hash,
      device.key_version,
      device.last_seq,
      device.revoked,
      device.created_at,
      device.last_seen_at,
    )
    .run();
}

/** A device by the hash of its bearer token. */
export async function findDeviceByTokenHash(
  db: D1Database,
  tokenHash: string,
): Promise<DeviceRow | null> {
  return db
    .prepare('SELECT * FROM devices WHERE token_hash = ?1')
    .bind(tokenHash)
    .first<DeviceRow>();
}

/** One device by id. */
export async function findDevice(db: D1Database, id: string): Promise<DeviceRow | null> {
  return db.prepare('SELECT * FROM devices WHERE id = ?1').bind(id).first<DeviceRow>();
}

/** Every device of an account, including revoked ones so the UI can show them. */
export async function listDevices(db: D1Database, accountId: string): Promise<DeviceRow[]> {
  const result = await db
    .prepare('SELECT * FROM devices WHERE account_id = ?1 ORDER BY created_at ASC')
    .bind(accountId)
    .all<DeviceRow>();
  return result.results ?? [];
}

/** Mark a device revoked. Its token stops working immediately. */
export async function revokeDevice(
  db: D1Database,
  accountId: string,
  deviceId: string,
): Promise<boolean> {
  const result = await db
    .prepare('UPDATE devices SET revoked = 1 WHERE account_id = ?1 AND id = ?2')
    .bind(accountId, deviceId)
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** Record how far a device has read. */
export async function setDeviceCursor(
  db: D1Database,
  deviceId: string,
  seq: number,
  seenAt: string,
): Promise<void> {
  await db
    // MAX, not overwrite: a late or out-of-order acknowledge must not walk this device's cursor
    // backwards and make it pull the same messages again.
    .prepare('UPDATE devices SET last_seq = MAX(last_seq, ?2), last_seen_at = ?3 WHERE id = ?1')
    .bind(deviceId, seq, seenAt)
    .run();
}

/**
 * Note that a device called in.
 *
 * The predicate makes the write itself conditional, so a caller that forgets to check first still
 * cannot spend a D1 write on every poll.
 */
export async function touchDevice(
  db: D1Database,
  deviceId: string,
  seenAt: string,
  staleBefore: string,
): Promise<void> {
  await db
    .prepare(
      'UPDATE devices SET last_seen_at = ?2 WHERE id = ?1 AND (last_seen_at IS NULL OR last_seen_at < ?3)',
    )
    .bind(deviceId, seenAt, staleBefore)
    .run();
}

/** Record the key version a device now holds. */
export async function setDeviceKeyVersion(
  db: D1Database,
  deviceId: string,
  version: number,
): Promise<void> {
  await db
    // MAX, like the cursor: a device that reports an older version must not move the relay's
    // record of it backwards.
    .prepare('UPDATE devices SET key_version = MAX(key_version, ?2) WHERE id = ?1')
    .bind(deviceId, version)
    .run();
}

/** Store a pairing ticket. */
export async function insertPairing(db: D1Database, pairing: PairingRow): Promise<void> {
  await db
    .prepare(
      `INSERT INTO pairings (id, account_id, secret_hash, device_label, key_version, created_at,
                             expires_at, claimed_at, claimed_device_id, code, key_blob)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9)`,
    )
    .bind(
      pairing.id,
      pairing.account_id,
      pairing.secret_hash,
      pairing.device_label,
      pairing.key_version,
      pairing.created_at,
      pairing.expires_at,
      pairing.code ?? null,
      pairing.key_blob ?? null,
    )
    .run();
}

/** One pairing ticket. */
export async function findPairing(db: D1Database, id: string): Promise<PairingRow | null> {
  return db.prepare('SELECT * FROM pairings WHERE id = ?1').bind(id).first<PairingRow>();
}

/** A pairing ticket by the short code a person typed on their PC. */
export async function findPairingByCode(
  db: D1Database,
  code: string,
): Promise<PairingRow | null> {
  return db
    .prepare('SELECT * FROM pairings WHERE code = ?1')
    .bind(code)
    .first<PairingRow>();
}

/**
 * Count one wrong secret against a ticket.
 *
 * The `attempts + 1 >= ?2` in the same statement is what burns the ticket: after the cap, the row
 * carries `burned_at` and the route refuses it even if the next secret is correct.
 */
export async function recordPairingFailure(
  db: D1Database,
  id: string,
  maxAttempts: number,
  now: string,
): Promise<void> {
  await db
    .prepare(
      `UPDATE pairings
          SET attempts = attempts + 1,
              burned_at = CASE WHEN attempts + 1 >= ?2 THEN ?3 ELSE burned_at END
        WHERE id = ?1 AND claimed_at IS NULL`,
    )
    .bind(id, maxAttempts, now)
    .run();
}

/**
 * Claim a pairing ticket.
 *
 * The `claimed_at IS NULL` predicate is what makes a ticket single use: two devices racing for
 * the same QR code produce one winner and one `changes = 0`.
 */
export async function claimPairing(
  db: D1Database,
  id: string,
  deviceId: string,
  deviceLabel: string,
  claimedAt: string,
): Promise<boolean> {
  const result = await db
    .prepare(
      // Every condition the route checked, repeated here: a ticket burned or expired between
      // the route's read and this update must not be consumable.
      // The wrapped key goes with the claim. A blob that outlives its ticket is key material sitting
      // in a database for no reason, and the ticket is single use: a claim whose response is lost
      // costs a re-pair, which is the safe direction to fail in.
      `UPDATE pairings SET claimed_at = ?2, claimed_device_id = ?3, device_label = ?4, key_blob = NULL
        WHERE id = ?1 AND claimed_at IS NULL AND burned_at IS NULL AND expires_at > ?2`,
    )
    .bind(id, claimedAt, deviceId, deviceLabel)
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** Append a sealed event to an account's stream. Returns the sequence, or 0 for a duplicate. */
export async function appendMessage(
  db: D1Database,
  message: Omit<MessageRow, 'seq'>,
): Promise<number> {
  const result = await db
    .prepare(
      `INSERT INTO messages (account_id, seq, kind, dedupe_key, provider_message_id,
                             conversation_id, direction, key_version, envelope, received_at, expires_at)
       SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
         FROM messages WHERE account_id = ?1
       ON CONFLICT (account_id, dedupe_key) DO NOTHING`,
    )
    .bind(
      message.account_id,
      message.kind,
      message.dedupe_key,
      message.provider_message_id,
      message.conversation_id,
      message.direction,
      message.key_version,
      message.envelope,
      message.received_at,
      message.expires_at,
    )
    .run();

  // A duplicate is reported by `changes = 0`, not by the seq lookup below, because a retried
  // delivery finds the row that is already there.
  if ((result.meta.changes ?? 0) === 0) return 0;

  const row = await db
    .prepare('SELECT seq FROM messages WHERE account_id = ?1 AND dedupe_key = ?2')
    .bind(message.account_id, message.dedupe_key)
    .first<{ seq: number }>();
  return row?.seq ?? 0;
}

/** Messages after a sequence, oldest first. */
export async function listMessages(
  db: D1Database,
  accountId: string,
  afterSeq: number,
  limit: number,
): Promise<MessageRow[]> {
  const result = await db
    .prepare(
      `SELECT * FROM messages WHERE account_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3`,
    )
    .bind(accountId, afterSeq, limit)
    .all<MessageRow>();
  return result.results ?? [];
}

/** The newest sequence an account has. */
export async function newestSeq(db: D1Database, accountId: string): Promise<number> {
  const row = await db
    .prepare('SELECT COALESCE(MAX(seq), 0) AS seq FROM messages WHERE account_id = ?1')
    .bind(accountId)
    .first<{ seq: number }>();
  return row?.seq ?? 0;
}

/** Delete expired messages. Returns how many rows went. */
export async function deleteExpiredMessages(db: D1Database, now: string): Promise<number> {
  const result = await db
    .prepare('DELETE FROM messages WHERE expires_at <= ?1')
    .bind(now)
    .run();
  return result.meta.changes ?? 0;
}

/** Delete rate limit windows that are over, so the table does not grow without bound. */
export async function deleteStaleRateLimits(db: D1Database, before: number): Promise<number> {
  const result = await db
    .prepare('DELETE FROM rate_limits WHERE window_start < ?1')
    .bind(before)
    .run();
  return result.meta.changes ?? 0;
}

/** Delete expired pairing tickets. */
export async function deleteExpiredPairings(db: D1Database, now: string): Promise<number> {
  const result = await db.prepare('DELETE FROM pairings WHERE expires_at <= ?1').bind(now).run();
  return result.meta.changes ?? 0;
}

/**
 * Drop key versions whose messages are all gone.
 *
 * A version is retired only when nothing is stored under it and it is not the active version,
 * which keeps a device that has not synced yet from losing the ability to read its backlog.
 */
export async function retireUnusedKeys(db: D1Database, now: string): Promise<number> {
  const result = await db
    .prepare(
      `DELETE FROM account_keys
        WHERE retire_at IS NOT NULL AND retire_at <= ?1
          AND key_version <> (SELECT key_version FROM accounts WHERE accounts.id = account_keys.account_id)
          AND NOT EXISTS (
            SELECT 1 FROM messages
             WHERE messages.account_id = account_keys.account_id
               AND messages.key_version = account_keys.key_version
          )`,
    )
    .bind(now)
    .run();
  return result.meta.changes ?? 0;
}

/** Mark old key versions as ready to retire once their messages expire. */
export async function scheduleKeyRetirement(
  db: D1Database,
  accountId: string,
  olderThan: number,
  retireAt: string,
): Promise<void> {
  await db
    .prepare(
      `UPDATE account_keys SET retire_at = ?3
        WHERE account_id = ?1 AND key_version < ?2 AND retire_at IS NULL`,
    )
    .bind(accountId, olderThan, retireAt)
    .run();
}

/// One lease row: who holds a piece of work, and until when.
export interface LeaseRow {
  account_id: string;
  seq: number;
  holder_device_id: string;
  lease_id: string;
  expires_at: string;
}

/**
 * Try to take the lease on one inbound message.
 *
 * One statement decides it: the insert either wins because nothing is there, or it does nothing
 * because someone holds it. A row whose lease has expired is replaced, which is how a device that
 * died mid-draft is recovered without asking it to release anything.
 *
 * Returns the lease when this device won, or the current holder when it did not.
 */
export async function claimLease(
  db: D1Database,
  accountId: string,
  seq: number,
  deviceId: string,
  leaseId: string,
  expiresAt: string,
  now: string,
): Promise<{ won: true; lease: LeaseRow } | { won: false; holder: LeaseRow }> {
  await db
    .prepare(
      `INSERT INTO leases (account_id, seq, holder_device_id, lease_id, expires_at)
       VALUES (?, ?, ?, ?, ?)
       ON CONFLICT (account_id, seq) DO UPDATE
         SET holder_device_id = excluded.holder_device_id,
             lease_id = excluded.lease_id,
             expires_at = excluded.expires_at
         WHERE leases.expires_at <= ? OR leases.holder_device_id = ?`,
    )
    .bind(accountId, seq, deviceId, leaseId, expiresAt, now, deviceId)
    .run();

  const row = await db
    .prepare('SELECT * FROM leases WHERE account_id = ? AND seq = ?')
    .bind(accountId, seq)
    .first<LeaseRow>();
  if (row && row.lease_id === leaseId && row.holder_device_id === deviceId) {
    return { won: true, lease: row };
  }
  return { won: false, holder: row ?? { account_id: accountId, seq, holder_device_id: '', lease_id: '', expires_at: '' } };
}

/** Extend a lease this device still holds. Returns false when it is gone or belongs to someone else. */
export async function renewLease(
  db: D1Database,
  accountId: string,
  seq: number,
  deviceId: string,
  leaseId: string,
  expiresAt: string,
  now: string,
): Promise<boolean> {
  const result = await db
    .prepare(
      `UPDATE leases SET expires_at = ?
       WHERE account_id = ? AND seq = ? AND holder_device_id = ? AND lease_id = ? AND expires_at > ?`,
    )
    .bind(expiresAt, accountId, seq, deviceId, leaseId, now)
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** Give a lease back. Only the holder can. */
export async function releaseLease(
  db: D1Database,
  accountId: string,
  seq: number,
  deviceId: string,
  leaseId: string,
): Promise<boolean> {
  const result = await db
    .prepare(
      'DELETE FROM leases WHERE account_id = ? AND seq = ? AND holder_device_id = ? AND lease_id = ?',
    )
    .bind(accountId, seq, deviceId, leaseId)
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** The lease on a piece of work, if there is one. */
export async function findLease(
  db: D1Database,
  accountId: string,
  seq: number,
): Promise<LeaseRow | null> {
  return db
    .prepare('SELECT * FROM leases WHERE account_id = ? AND seq = ?')
    .bind(accountId, seq)
    .first<LeaseRow>();
}

/** One stored message, by its seq. Used before leasing work on it. */
export async function findMessage(
  db: D1Database,
  accountId: string,
  seq: number,
): Promise<MessageRow | null> {
  return db
    .prepare('SELECT * FROM messages WHERE account_id = ?1 AND seq = ?2')
    .bind(accountId, seq)
    .first<MessageRow>();
}

/** One reply record: which inbound message was answered, by whom, and with which outbound row. */
export interface ReplyRow {
  account_id: string;
  reply_to_seq: number;
  answered_by: string;
  device_id: string;
  outbound_seq: number;
  lease_id: string | null;
  answered_at: string;
}

/**
 * Record that an inbound message has been answered.
 *
 * Returns true when this call wrote the row and false when one was already there. The caller decides
 * what that means: for a human send it is fine either way, for an agent send a false is a refusal.
 */
export async function recordReply(
  db: D1Database,
  reply: ReplyRow,
): Promise<boolean> {
  const result = await db
    .prepare(
      `INSERT INTO replies (account_id, reply_to_seq, answered_by, device_id, outbound_seq, lease_id, answered_at)
       VALUES (?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (account_id, reply_to_seq) DO NOTHING`,
    )
    .bind(
      reply.account_id,
      reply.reply_to_seq,
      reply.answered_by,
      reply.device_id,
      reply.outbound_seq,
      reply.lease_id,
      reply.answered_at,
    )
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** The reply already recorded for an inbound message, if any. */
export async function findReply(
  db: D1Database,
  accountId: string,
  replyToSeq: number,
): Promise<ReplyRow | null> {
  return db
    .prepare('SELECT * FROM replies WHERE account_id = ?1 AND reply_to_seq = ?2')
    .bind(accountId, replyToSeq)
    .first<ReplyRow>();
}

/** Fill in the outbound seq on a reply row that was written before the message was appended. */
export async function setReplyOutbound(
  db: D1Database,
  accountId: string,
  replyToSeq: number,
  outboundSeq: number,
): Promise<void> {
  await db
    .prepare('UPDATE replies SET outbound_seq = ?3 WHERE account_id = ?1 AND reply_to_seq = ?2')
    .bind(accountId, replyToSeq, outboundSeq)
    .run();
}

/** One draft: a reply an agent proposed, with what produced it and when it goes stale. */
export interface DraftRow {
  id: string;
  account_id: string;
  reply_to_seq: number;
  status: string;
  reply_kind: string;
  /** Always empty now: the words live in `envelope`. Kept for the column's sake. */
  body: string;
  /** The reply, sealed for the account. The relay cannot read it. */
  envelope: string;
  key_version: number;
  model_id: string;
  model_sha256: string;
  prompt_version: string;
  kb_version: string;
  generated_at: string;
  expires_at: string;
  created_at: string;
}

/**
 * Store a draft, superseding whatever pending draft the same inbound message already had.
 *
 * Two steps, and the order matters: the old pending draft is marked superseded first, so the
 * partial unique index never sees two pending rows even for a moment. A duplicate insert of the
 * same draft id is ignored rather than raising, so a device that retries after a timeout does not
 * have to distinguish "already stored" from "failed".
 */
export async function insertDraft(db: D1Database, draft: DraftRow): Promise<boolean> {
  await db
    .prepare(
      `UPDATE drafts SET status = 'superseded'
        WHERE account_id = ?1 AND reply_to_seq = ?2 AND status = 'pending_approval' AND id <> ?3`,
    )
    .bind(draft.account_id, draft.reply_to_seq, draft.id)
    .run();
  const result = await db
    .prepare(
      `INSERT INTO drafts (id, account_id, reply_to_seq, status, reply_kind, body, envelope,
                           key_version, model_id, model_sha256, prompt_version, kb_version,
                           generated_at, expires_at, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
       ON CONFLICT (id) DO NOTHING`,
    )
    .bind(
      draft.id,
      draft.account_id,
      draft.reply_to_seq,
      draft.status,
      draft.reply_kind,
      draft.body,
      draft.envelope,
      draft.key_version,
      draft.model_id,
      draft.model_sha256,
      draft.prompt_version,
      draft.kb_version,
      draft.generated_at,
      draft.expires_at,
      draft.created_at,
    )
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** Drafts after a cursor, newest last, so a device can pull them like messages. */
export async function listDrafts(
  db: D1Database,
  accountId: string,
  after: string,
  limit: number,
): Promise<DraftRow[]> {
  const result = await db
    .prepare(
      `SELECT * FROM drafts WHERE account_id = ?1 AND created_at > ?2
        ORDER BY created_at ASC LIMIT ?3`,
    )
    .bind(accountId, after, limit)
    .all<DraftRow>();
  return result.results ?? [];
}

/** One draft by id. */
export async function findDraft(db: D1Database, accountId: string, id: string): Promise<DraftRow | null> {
  return db
    .prepare('SELECT * FROM drafts WHERE account_id = ?1 AND id = ?2')
    .bind(accountId, id)
    .first<DraftRow>();
}

/** Mark any pending draft for an inbound message as superseded. Used when a human answers by hand. */
export async function supersedePendingDrafts(
  db: D1Database,
  accountId: string,
  replyToSeq: number,
): Promise<number> {
  const result = await db
    .prepare(
      `UPDATE drafts SET status = 'superseded'
        WHERE account_id = ?1 AND reply_to_seq = ?2 AND status = 'pending_approval'`,
    )
    .bind(accountId, replyToSeq)
    .run();
  return result.meta.changes ?? 0;
}

/** Mark a draft sent, once its reply has actually been stored. */
export async function markDraftSent(
  db: D1Database,
  accountId: string,
  draftId: string,
): Promise<boolean> {
  const result = await db
    .prepare(
      `UPDATE drafts SET status = 'sent'
        WHERE account_id = ?1 AND id = ?2 AND status IN ('pending_approval', 'approved')`,
    )
    .bind(accountId, draftId)
    .run();
  return (result.meta.changes ?? 0) > 0;
}

/** Where polling has read up to for one account, or null when it has never run. */
export async function getPollCursor(
  db: D1Database,
  channel: string,
  accountId: string,
): Promise<string | null> {
  const row = await db
    .prepare('SELECT cursor FROM poll_state WHERE channel = ?1 AND account_id = ?2')
    .bind(channel, accountId)
    .first<{ cursor: string }>();
  return row ? row.cursor : null;
}

/** Record where polling has read up to. Written after the batch is stored, never before. */
export async function setPollCursor(
  db: D1Database,
  channel: string,
  accountId: string,
  cursor: string,
): Promise<void> {
  await db
    .prepare(
      `INSERT INTO poll_state (channel, account_id, cursor, updated_at)
       VALUES (?1, ?2, ?3, ?4)
       ON CONFLICT (channel, account_id) DO UPDATE SET cursor = ?3, updated_at = ?4`,
    )
    .bind(channel, accountId, cursor, new Date().toISOString())
    .run();
}
