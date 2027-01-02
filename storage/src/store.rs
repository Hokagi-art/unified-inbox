//! The device store: accounts, threads, messages, cursors and the outbox.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};

use unified_core::domain::Attachment;
use unified_core::{
    AccountId, AccountRef, ChannelId, DeliveryStatus, Direction, Error, Inbox, Message,
    MessageKind, Reaction, Result, StatusUpdate, SyncCursor, ThreadId, ThreadSummary,
};

use crate::at_rest::BodyCipher;
use crate::db::{map_sql, Database};

/// One configured account as stored on the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRecord {
    /// The app's own id.
    pub id: AccountId,
    /// The network.
    pub channel: ChannelId,
    /// The provider's id for this account.
    pub external_id: String,
    /// Label the user sees.
    pub display_name: String,
    /// Which account key version is active.
    pub key_version: u32,
    /// When it was added.
    pub created_at: DateTime<Utc>,
}

impl AccountRecord {
    /// The account reference used by messages and channels.
    pub fn as_account_ref(&self) -> AccountRef {
        AccountRef::new(self.channel, self.id.clone(), self.external_id.clone())
    }
}

/// One queued outbound message.
#[derive(Clone, Debug, PartialEq)]
pub struct OutboundRecord {
    /// Local id.
    pub id: String,
    /// Which account sends it.
    pub account: AccountRef,
    /// The thread it belongs to.
    pub thread_id: ThreadId,
    /// The recipient as the provider names it.
    pub peer_id: String,
    /// Serialized [`unified_core::OutboundBody`].
    pub body_json: Vec<u8>,
    /// Caller reference, echoed back when the send settles.
    pub client_ref: Option<String>,
    /// When it was queued.
    pub created_at: DateTime<Utc>,
    /// How many times sending has been attempted.
    pub attempts: u32,
}

/// A draft an agent proposed, waiting for this person to approve it.
///
/// It carries what produced it — the text model, the vision model when an image was involved, the
/// prompt version, the KB version and the product rows it used — because the card has to answer
/// "did this come from my price list or from the model's own head" at a glance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRecord {
    pub id: String,
    pub account_id: String,
    pub reply_to_seq: i64,
    pub thread_id: String,
    /// pending_approval, approved, sent, superseded or expired.
    pub status: String,
    /// text, media or template.
    pub reply_kind: String,
    pub body: String,
    pub model_id: String,
    pub model_sha256: String,
    pub vision_model: String,
    pub prompt_version: String,
    pub kb_version: String,
    /// The product codes and names the draft was built from, comma separated.
    pub used_rows: String,
    pub generated_at: String,
    pub expires_at: String,
}

/// One of the person's own folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRecord {
    /// Local id.
    pub id: String,
    /// The name the person gave it.
    pub name: String,
    /// Where it sits in the strip, after the two fixed views.
    pub position: i64,
}

/// One outbox row as the UI sees it: what it is doing and why it stopped, without its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboxRow {
    /// Local id.
    pub id: String,
    /// pending, sent or failed.
    pub state: String,
    /// How many times sending has been attempted.
    pub attempts: u32,
    /// The last error, when there was one.
    pub last_error: Option<String>,
}

/// Counts for the settings screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreStats {
    /// Configured accounts.
    pub accounts: u64,
    /// Threads.
    pub threads: u64,
    /// Stored messages.
    pub messages: u64,
    /// Outbound messages still waiting to be sent.
    pub pending_outbound: u64,
    /// Schema version of the file.
    pub schema_version: u32,
}

/// The device database.
pub struct Store {
    db: Database,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("db", &self.db).finish()
    }
}

impl Store {
    /// An empty in-memory store, already migrated.
    pub fn open_in_memory() -> Result<Self> {
        let mut db = Database::open_in_memory()?;
        db.migrate()?;
        Ok(Self { db })
    }

    /// Fold the write-ahead log back into the database file.
    ///
    /// Worth doing after a heavy sync and when the app goes idle: the WAL grows while messages are
    /// written, and a device left alone should not carry a large one.
    pub fn checkpoint(&self) -> Result<()> {
        self.db.checkpoint()
    }

    /// Whether this conversation sends read receipts, or `None` when it follows the global setting.
    ///
    /// The three states are distinct on purpose: `Some(false)` is a conversation he exempted,
    /// `Some(true)` one he opted in while the global default is off, and `None` one he never chose.
    pub fn thread_read_receipts(&self, thread_id: &ThreadId) -> Result<Option<bool>> {
        let stored = self
            .db
            .connection()
            .query_row(
                "SELECT read_receipts FROM threads WHERE id = ?1",
                params![thread_id.as_str()],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .map_err(map_sql)?
            .flatten();
        Ok(stored.map(|value| value != 0))
    }

    /// Set or clear this conversation's read-receipt override. `None` clears it back to the global.
    pub fn set_thread_read_receipts(
        &self,
        thread_id: &ThreadId,
        choice: Option<bool>,
    ) -> Result<()> {
        let changed = self
            .db
            .connection()
            .execute(
                "UPDATE threads SET read_receipts = ?2 WHERE id = ?1",
                params![thread_id.as_str(), choice.map(|on| if on { 1 } else { 0 })],
            )
            .map_err(map_sql)?;
        if changed == 0 {
            return Err(Error::InvalidPayload(format!(
                "no thread {} to set read receipts on",
                thread_id.as_str()
            )));
        }
        Ok(())
    }

    /// This platform's read-receipt choice, or `None` when it inherits the global setting.
    pub fn platform_read_receipts(&self, channel: &str) -> Result<Option<bool>> {
        let stored = self
            .db
            .connection()
            .query_row(
                "SELECT read_receipts FROM platform_read_receipts WHERE channel = ?1",
                params![channel],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(map_sql)?;
        Ok(stored.map(|value| value != 0))
    }

    /// Set or clear this platform's override. `None` removes the row, which means inherit.
    pub fn set_platform_read_receipts(&self, channel: &str, choice: Option<bool>) -> Result<()> {
        match choice {
            Some(on) => {
                self.db
                    .connection()
                    .execute(
                        "INSERT INTO platform_read_receipts (channel, read_receipts) VALUES (?1, ?2)
                         ON CONFLICT(channel) DO UPDATE SET read_receipts = excluded.read_receipts",
                        params![channel, if on { 1 } else { 0 }],
                    )
                    .map_err(map_sql)?;
            }
            None => {
                self.db
                    .connection()
                    .execute(
                        "DELETE FROM platform_read_receipts WHERE channel = ?1",
                        params![channel],
                    )
                    .map_err(map_sql)?;
            }
        }
        Ok(())
    }

    /// The receipt decision for one conversation: the most specific choice wins.
    ///
    /// Conversation override, then the conversation's platform, then the global setting.
    pub fn read_receipts_for_thread(&self, thread_id: &ThreadId, global: bool) -> Result<bool> {
        if let Some(choice) = self.thread_read_receipts(thread_id)? {
            return Ok(choice);
        }
        let channel: Option<String> = self
            .db
            .connection()
            .query_row(
                "SELECT a.channel FROM threads t JOIN accounts a ON a.id = t.account_id WHERE t.id = ?1",
                params![thread_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql)?;
        match channel {
            Some(channel) => Ok(self.platform_read_receipts(&channel)?.unwrap_or(global)),
            None => Ok(global),
        }
    }

    /// Read one value from the `meta` table.
    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        let found = self
            .db
            .connection()
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(map_sql)?;
        Ok(found)
    }

    /// Write one value to the `meta` table, replacing any earlier one.
    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db
            .connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// The UI settings, read from `meta` at startup.
    ///
    /// A key that is missing or holds something this build does not understand falls back to its
    /// default instead of failing: a store written by an older or newer build should still open.
    pub fn ui_settings(&self) -> Result<UiSettings> {
        let read = |key: &str| -> Result<Option<String>> { self.meta(key) };
        UiSettings::from_lookup(read)
    }

    /// Persist the UI settings. Every value is checked first; nothing is written if one is wrong.
    pub fn save_ui_settings(&self, settings: &UiSettings) -> Result<()> {
        settings.validate()?;
        for (key, value) in settings.pairs() {
            self.set_meta(key, &value)?;
        }
        Ok(())
    }

    /// Open a file, migrating it if needed.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let mut db = Database::open(path)?;
        db.migrate()?;
        Ok(Self { db })
    }

    /// Open an SQLCipher encrypted file, migrating it if needed.
    pub fn open_encrypted(path: impl AsRef<std::path::Path>, hex_key: &str) -> Result<Self> {
        let mut db = Database::open_encrypted(path, hex_key)?;
        db.migrate()?;
        Ok(Self { db })
    }

    /// Seal message bodies with `cipher` in addition to the file level protection.
    pub fn with_cipher(mut self, cipher: Arc<dyn BodyCipher>) -> Self {
        self.db = self.db.with_cipher(cipher);
        self
    }

    /// The connection, for a caller that needs a query this store does not expose.
    pub fn connection(&self) -> &Connection {
        self.db.connection()
    }

    /// Register or update an account.
    pub fn register_account(&self, account: &AccountRecord) -> Result<()> {
        self.db
            .connection()
            .execute(
                "INSERT INTO accounts (id, channel, external_id, display_name, key_version, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (id) DO UPDATE SET
                     channel = excluded.channel,
                     external_id = excluded.external_id,
                     display_name = excluded.display_name,
                     key_version = excluded.key_version",
                params![
                    account.id.as_str(),
                    account.channel.as_str(),
                    account.external_id,
                    account.display_name,
                    account.key_version,
                    enc_time(account.created_at),
                ],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Every account, oldest first.
    pub fn accounts(&self) -> Result<Vec<AccountRecord>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(
                "SELECT id, channel, external_id, display_name, key_version, created_at
                 FROM accounts ORDER BY created_at ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, u32>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(map_sql)?;

        let mut accounts = Vec::new();
        for row in rows {
            let (id, channel, external_id, display_name, key_version, created_at) =
                row.map_err(map_sql)?;
            accounts.push(AccountRecord {
                id: AccountId::new(id),
                channel: channel.parse()?,
                external_id,
                display_name,
                key_version,
                created_at: dec_time(&created_at)?,
            });
        }
        Ok(accounts)
    }

    /// One account.
    pub fn account(&self, id: &AccountId) -> Result<Option<AccountRecord>> {
        Ok(self
            .accounts()?
            .into_iter()
            .find(|account| &account.id == id))
    }

    /// Record a key rotation.
    pub fn set_account_key_version(&self, id: &AccountId, version: u32) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE accounts SET key_version = ?2 WHERE id = ?1",
                params![id.as_str(), version],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Remember which local message the relay called sequence `seq`.
    pub fn record_relay_seq(&self, account_id: &str, seq: u64, message_id: &str) -> Result<()> {
        let conn = self.db.connection();
        conn.execute(
            "INSERT INTO message_seqs (account_id, seq, message_id) VALUES (?1, ?2, ?3)
         ON CONFLICT (account_id, seq) DO UPDATE SET message_id = excluded.message_id",
            params![account_id, seq as i64, message_id],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// The conversation a relay sequence belongs to, or None when this device has not seen it.
    pub fn thread_for_seq(&self, account_id: &str, seq: u64) -> Result<Option<String>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(
                "SELECT m.thread_id FROM message_seqs s
             JOIN messages m ON m.id = s.message_id
             WHERE s.account_id = ?1 AND s.seq = ?2",
            )
            .map_err(map_sql)?;
        let row = stmt
            .query_row(params![account_id, seq as i64], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(map_sql)?;
        Ok(row)
    }

    /// Return drafts left in `approved` to `pending_approval`.
    ///
    /// `approved` means "a send was starting". A draft still in that state at boot means the process
    /// ended between marking it and recording the result, so the send either never happened or
    /// happened without being recorded. Either way the person should see it again rather than have
    /// it disappear into a state no screen shows.
    pub fn reopen_stranded_drafts(&self) -> Result<usize> {
        let conn = self.db.connection();
        let changed = conn
            .execute(
                "UPDATE drafts SET status = 'pending_approval' WHERE status = 'approved'",
                [],
            )
            .map_err(map_sql)?;
        Ok(changed)
    }

    /// Remove an account and everything under it.
    pub fn remove_account(&self, id: &AccountId) -> Result<usize> {
        self.db
            .connection()
            .execute("DELETE FROM accounts WHERE id = ?1", params![id.as_str()])
            .map_err(map_sql)
    }

    /// Store a message. Returns `false` when it is already stored.
    pub fn apply_message(&self, message: &Message) -> Result<bool> {
        let stored = self.account(&message.account.account_id)?.ok_or_else(|| {
            Error::Storage(format!(
                "account {} is not registered",
                message.account.account_id
            ))
        })?;
        let account = stored.as_account_ref();

        let thread_id = ThreadId::for_account_peer(&account, &message.peer_id);
        let (payload, encrypted, key_version) = self.encode_payload(message)?;
        let tx = self
            .db
            .connection()
            .unchecked_transaction()
            .map_err(map_sql)?;

        // Look for the duplicate before the thread row is created. The message insert below is
        // INSERT OR IGNORE and the duplicate exit used to come after the thread insert, so a
        // provider that redelivered a message could leave an empty thread behind.
        if !message.provider_id.is_empty() {
            let seen: Option<String> = tx
                .query_row(
                    "SELECT id FROM messages WHERE account_id = ?1 AND provider_id = ?2",
                    params![account.account_id.as_str(), message.provider_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sql)?;
            if seen.is_some() {
                tx.commit().map_err(map_sql)?;
                return Ok(false);
            }
        }

        // The foreign key needs the thread row before the message row.
        tx.execute(
            "INSERT OR IGNORE INTO threads
                (id, account_id, peer_id, peer_name, last_message_at, last_text, last_direction,
                 unread, pinned, archived)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, 0, 0, 0)",
            params![
                thread_id.as_str(),
                account.account_id.as_str(),
                message.peer_id,
                message.peer_name,
                enc_time(message.sent_at),
            ],
        )
        .map_err(map_sql)?;

        tx.execute(
            "INSERT OR IGNORE INTO messages
                (id, thread_id, account_id, provider_id, conversation_id, peer_id, direction,
                 kind, payload, encrypted, key_version, sent_at, received_at, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                message.id.as_str(),
                thread_id.as_str(),
                account.account_id.as_str(),
                message.provider_id,
                message.conversation_id.as_str(),
                message.peer_id,
                enc_direction(message.direction),
                enc_kind(message.kind),
                payload,
                encrypted as i64,
                key_version,
                enc_time(message.sent_at),
                enc_time(Utc::now()),
                message.status.map(enc_status),
            ],
        )
        .map_err(map_sql)?;

        if tx.changes() == 0 {
            // Second line of defence for the duplicate check above: if the row already existed,
            // the thread insert just above must not survive on its own.
            tx.execute(
                "DELETE FROM threads WHERE id = ?1
                   AND NOT EXISTS (SELECT 1 FROM messages WHERE thread_id = ?1)",
                params![thread_id.as_str()],
            )
            .map_err(map_sql)?;
            tx.commit().map_err(map_sql)?;
            return Ok(false);
        }

        self.write_attachments(&tx, message)?;

        tx.execute(
            "UPDATE threads SET
                 peer_name = COALESCE(?2, peer_name),
                 unread = unread + CASE WHEN ?3 = 1 AND ?4 >= last_message_at THEN 1 ELSE 0 END,
                 last_text = CASE WHEN ?4 >= last_message_at THEN ?5 ELSE last_text END,
                 last_direction = CASE WHEN ?4 >= last_message_at THEN ?6 ELSE last_direction END,
                 last_message_at = CASE WHEN ?4 >= last_message_at THEN ?4 ELSE last_message_at END
             WHERE id = ?1",
            params![
                thread_id.as_str(),
                message.peer_name,
                if message.direction == Direction::Inbound {
                    1
                } else {
                    0
                },
                enc_time(message.sent_at),
                preview(message),
                enc_direction(message.direction),
            ],
        )
        .map_err(map_sql)?;

        tx.commit().map_err(map_sql)?;
        Ok(true)
    }

    /// Apply a delivery status callback. Returns whether a message matched.
    pub fn apply_status(&self, update: &StatusUpdate) -> Result<bool> {
        let changed = self
            .db
            .connection()
            .execute(
                "UPDATE messages SET status = ?3 WHERE account_id = ?1 AND provider_id = ?2",
                params![
                    update.account.account_id.as_str(),
                    update.provider_message_id,
                    enc_status(update.status),
                ],
            )
            .map_err(map_sql)?;
        Ok(changed > 0)
    }

    /// Give a message this device already wrote the provider's id and the status the send ended in.
    ///
    /// The row is not inserted again: it was written before the network call so the conversation
    /// could show it, and its id does not change. An empty provider id means the send failed, and
    /// there is nothing to record from the provider's side.
    pub fn finish_outbound(
        &self,
        id: &unified_core::MessageId,
        provider_id: &str,
        status: DeliveryStatus,
    ) -> Result<()> {
        let provider = if provider_id.trim().is_empty() {
            None
        } else {
            Some(provider_id)
        };
        self.db
            .connection()
            .execute(
                "UPDATE messages SET provider_id = COALESCE(?2, provider_id), status = ?3 \
                 WHERE id = ?1",
                params![id.as_str(), provider, enc_status(status)],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Merge a reaction into the target message's raw payload.
    ///
    /// Reactions live inside the sealed message payload, so they are covered by the same key
    /// and the same at-rest protection as the message itself.
    pub fn apply_reaction(&self, reaction: &Reaction) -> Result<bool> {
        self.apply_reaction_from(reaction, false)
    }

    /// Merge a reaction, saying whether this device sent it.
    ///
    /// A reaction this device sends is written before the provider answers, so the row can show
    /// it while it is still pending. When the provider echoes the same reaction back, the echo
    /// confirms that entry instead of being counted as a second person reacting: the envelope
    /// does not say who reacted, so an unconfirmed local entry and its echo would otherwise read
    /// as two.
    pub fn apply_reaction_from(&self, reaction: &Reaction, local: bool) -> Result<bool> {
        let found = self.find_message_by_provider_id(
            &reaction.account.account_id,
            &reaction.provider_message_id,
        )?;
        let Some(mut message) = found else {
            return Ok(false);
        };

        let mut raw = match message.raw.take() {
            Some(serde_json::Value::Object(map)) => serde_json::Value::Object(map),
            _ => serde_json::json!({}),
        };
        let emoji = reaction.emoji.clone().unwrap_or_default();
        // The reaction model, in one place.
        //
        // The provider's envelope carries an emoji and whether it was taken away. It does not
        // carry who reacted, so the stored list cannot say "this entry is his". What it can hold
        // is his own reaction in one named slot and everybody else's in the list:
        //
        //   "mine":      { "emoji": "\u{1f44d}", "echo_seen": false }   or absent
        //   "reactions": [ { "emoji", "removed", "at" }, ... ]            everybody else
        //
        // He reacted once, so he is counted once, however many times he taps: a tap replaces the
        // slot, it never appends to the list. Tapping the emoji he already has clears the slot.
        //
        // The one place the missing identity costs something: the provider echoes his own tap
        // back as an ordinary reaction, indistinguishable from somebody else's. The first entry
        // that matches his slot is taken to be that echo and skipped (`echo_seen`), so a single
        // tap cannot count as two. A second person using the same emoji still counts.
        if local {
            // His reaction is one slot, and it is not a list entry. Anything this device wrote
            // into the list under the old model is retired here: those entries are what made
            // three taps read as six.
            let taking_it_back = reaction.removed || emoji.is_empty();
            if let Some(object) = raw.as_object_mut() {
                if taking_it_back {
                    // Taking it back clears his slot and the echoes of his own taps in this emoji.
                    // Other emojis, and other people, are not his to remove.
                    if let Some(array) = object.get_mut("reactions").and_then(|v| v.as_array_mut()) {
                        array.retain(|entry| {
                            entry.get("emoji").and_then(|value| value.as_str())
                                != Some(emoji.as_str())
                        });
                    }
                } else if let Some(array) = object.get_mut("reactions").and_then(|v| v.as_array_mut())
                {
                    // Anything the old model wrote carries "local": true. A list holding one was
                    // built by counting his taps, so it is rebuilt rather than trusted; a list
                    // without one is other people's and is left alone.
                    let legacy = array.iter().any(|entry| {
                        entry.get("local").and_then(|value| value.as_bool()).unwrap_or(false)
                    });
                    if legacy {
                        array.clear();
                    } else {
                        // His own echoes of the emoji he is now choosing are still his one tap.
                        array.retain(|entry| {
                            entry.get("emoji").and_then(|value| value.as_str())
                                != Some(emoji.as_str())
                        });
                    }
                }
            }
            let mine = if taking_it_back {
                serde_json::Value::Null
            } else {
                serde_json::json!({
                    "emoji": emoji.clone(),
                    "at": enc_time(reaction.at),
                    "echo_seen": false,
                })
            };
            if let Some(object) = raw.as_object_mut() {
                if mine.is_null() {
                    object.remove("mine");
                } else {
                    object.insert("mine".to_owned(), mine);
                }
            }
        } else {
            let mine_emoji = raw
                .get("mine")
                .and_then(|value| value.get("emoji"))
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_owned();
            let echo_seen = raw
                .get("mine")
                .and_then(|value| value.get("echo_seen"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if !reaction.removed && !mine_emoji.is_empty() && mine_emoji == emoji && !echo_seen {
                // This is the provider handing back the tap he just made.
                if let Some(object) = raw.as_object_mut() {
                    if let Some(mine) = object.get_mut("mine").and_then(|value| value.as_object_mut())
                    {
                        mine.insert("echo_seen".to_owned(), serde_json::Value::Bool(true));
                    }
                }
            } else {
                let entry = serde_json::json!({
                    "emoji": reaction.emoji,
                    "removed": reaction.removed,
                    "at": enc_time(reaction.at),
                });
                if let Some(object) = raw.as_object_mut() {
                    let list = object
                        .entry("reactions".to_owned())
                        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                    if let Some(array) = list.as_array_mut() {
                        array.push(entry);
                    }
                }
            }
        }
        message.raw = Some(raw);
        self.rewrite_payload(&message)?;
        Ok(true)
    }

    /// Find a message by the provider's id.
    pub fn find_message_by_provider_id(
        &self,
        account: &AccountId,
        provider_id: &str,
    ) -> Result<Option<Message>> {
        let conn = self.db.connection();
        let raw = conn
            .query_row(
                &format!("{MESSAGE_SELECT} WHERE m.account_id = ?1 AND m.provider_id = ?2"),
                params![account.as_str(), provider_id],
                raw_from_row,
            )
            .optional()
            .map_err(map_sql)?;
        match raw {
            Some(raw) => Ok(Some(self.decode_payload(raw)?)),
            None => Ok(None),
        }
    }

    /// One message by local id.
    pub fn message(&self, id: &unified_core::MessageId) -> Result<Option<Message>> {
        let conn = self.db.connection();
        let raw = conn
            .query_row(
                &format!("{MESSAGE_SELECT} WHERE m.id = ?1"),
                params![id.as_str()],
                raw_from_row,
            )
            .optional()
            .map_err(map_sql)?;
        match raw {
            Some(raw) => Ok(Some(self.decode_payload(raw)?)),
            None => Ok(None),
        }
    }

    /// The newest messages in a thread, oldest first.
    pub fn thread_messages(&self, thread: &ThreadId, limit: usize) -> Result<Vec<Message>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(&format!(
                "{MESSAGE_SELECT} WHERE m.thread_id = ?1 ORDER BY m.sent_at DESC LIMIT ?2"
            ))
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![thread.as_str(), limit as i64], raw_from_row)
            .map_err(map_sql)?;

        let mut messages = Vec::new();
        for row in rows {
            messages.push(self.decode_payload(row.map_err(map_sql)?)?);
        }
        messages.reverse();
        Ok(messages)
    }

    /// Thread summaries, newest first.
    pub fn threads(&self, account: Option<&AccountId>) -> Result<Vec<ThreadSummary>> {
        let conn = self.db.connection();
        let sql = "SELECT t.id, t.peer_id, t.peer_name, t.last_message_at, t.last_text,
                          t.last_direction, t.unread, t.pinned, t.archived,
                          a.id AS account_id, a.channel AS channel, a.external_id AS external_id
                   FROM threads t JOIN accounts a ON a.id = t.account_id
                   WHERE (?1 IS NULL OR t.account_id = ?1)
                   ORDER BY t.pinned DESC, t.last_message_at DESC";
        let mut stmt = conn.prepare(sql).map_err(map_sql)?;
        let rows = stmt
            .query_map(params![account.map(|id| id.as_str())], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, u32>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                ))
            })
            .map_err(map_sql)?;

        let mut threads = Vec::new();
        for row in rows {
            let (
                id,
                peer_id,
                peer_name,
                last_message_at,
                last_text,
                last_direction,
                unread,
                pinned,
                archived,
                account_id,
                channel,
                external_id,
            ) = row.map_err(map_sql)?;
            threads.push(ThreadSummary {
                id: ThreadId::new(id),
                account: AccountRef::new(channel.parse()?, AccountId::new(account_id), external_id),
                peer_id,
                peer_name,
                last_message_at: dec_time(&last_message_at)?,
                last_text,
                last_direction: match last_direction.as_deref() {
                    Some(value) => Some(dec_direction(value)?),
                    None => None,
                },
                unread,
                pinned: pinned != 0,
                archived: archived != 0,
            });
        }
        Ok(threads)
    }

    /// One thread summary.
    pub fn thread(&self, id: &ThreadId) -> Result<Option<ThreadSummary>> {
        Ok(self
            .threads(None)?
            .into_iter()
            .find(|summary| &summary.id == id))
    }

    /// Load a thread list into an [`Inbox`] view.
    pub fn inbox(&self, account: Option<&AccountId>) -> Result<Inbox> {
        Ok(Inbox::from_summaries(self.threads(account)?))
    }

    /// Clear the unread count on a thread.
    pub fn mark_read(&self, id: &ThreadId) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE threads SET unread = 0 WHERE id = ?1",
                params![id.as_str()],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Pin or unpin a thread.
    pub fn set_pinned(&self, id: &ThreadId, pinned: bool) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE threads SET pinned = ?2 WHERE id = ?1",
                params![id.as_str(), pinned as i64],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Archive or unarchive a thread.
    pub fn set_archived(&self, id: &ThreadId, archived: bool) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE threads SET archived = ?2 WHERE id = ?1",
                params![id.as_str(), archived as i64],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// The sync cursor for an account on this device.
    pub fn cursor(&self, account: &AccountId) -> Result<SyncCursor> {
        let conn = self.db.connection();
        let row: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT seq, updated_at FROM cursors WHERE account_id = ?1",
                params![account.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_sql)?;

        let mut cursor = SyncCursor::initial(account.clone());
        if let Some((seq, updated_at)) = row {
            cursor.seq = seq.max(0) as u64;
            cursor.updated_at = match updated_at {
                Some(value) => Some(dec_time(&value)?),
                None => None,
            };
        }
        Ok(cursor)
    }

    /// Write a cursor.
    pub fn store_cursor(&self, cursor: &SyncCursor) -> Result<()> {
        self.db
            .connection()
            .execute(
                "INSERT INTO cursors (account_id, seq, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account_id) DO UPDATE SET seq = excluded.seq, updated_at = excluded.updated_at",
                params![
                    cursor.account_id.as_str(),
                    cursor.seq as i64,
                    cursor.updated_at.map(enc_time),
                ],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Queue an outbound message for sending.
    pub fn enqueue_outbound(
        &self,
        account: &AccountRef,
        thread: &ThreadId,
        peer_id: &str,
        body_json: Vec<u8>,
        client_ref: Option<&str>,
    ) -> Result<String> {
        let id = outbox_id();
        let now = enc_time(Utc::now());
        let (payload, encrypted, key_version) = self.seal(&body_json)?;
        self.db
            .connection()
            .execute(
                "INSERT INTO outbox (id, account_id, thread_id, peer_id, payload, encrypted,
                                     key_version, client_ref, state, attempts, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', 0, ?9, ?9)",
                params![
                    id,
                    account.account_id.as_str(),
                    thread.as_str(),
                    peer_id,
                    payload,
                    encrypted as i64,
                    key_version,
                    client_ref,
                    now,
                ],
            )
            .map_err(map_sql)?;
        Ok(id)
    }

    /// Outbound messages waiting to be sent, oldest first.
    pub fn pending_outbound(&self, limit: usize) -> Result<Vec<OutboundRecord>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(
                "SELECT o.id, o.thread_id, o.peer_id, o.payload, o.encrypted, o.key_version,
                        o.client_ref, o.created_at, o.attempts,
                        a.id AS account_id, a.channel AS channel, a.external_id AS external_id
                 FROM outbox o JOIN accounts a ON a.id = o.account_id
                 WHERE o.state = 'pending' ORDER BY o.created_at ASC LIMIT ?1",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<u32>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, u32>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                ))
            })
            .map_err(map_sql)?;

        let mut records = Vec::new();
        for row in rows {
            let (
                id,
                thread_id,
                peer_id,
                payload,
                encrypted,
                key_version,
                client_ref,
                created_at,
                attempts,
                account_id,
                channel,
                external_id,
            ) = row.map_err(map_sql)?;
            let body_json = if encrypted != 0 {
                let cipher = self.db.cipher().ok_or_else(|| {
                    Error::Storage("outbox row is sealed but no cipher is configured".to_owned())
                })?;
                cipher.open(&payload, key_version.unwrap_or_default())?
            } else {
                payload
            };
            records.push(OutboundRecord {
                id,
                account: AccountRef::new(channel.parse()?, AccountId::new(account_id), external_id),
                thread_id: ThreadId::new(thread_id),
                peer_id,
                body_json,
                client_ref,
                created_at: dec_time(&created_at)?,
                attempts,
            });
        }
        Ok(records)
    }

    /// Mark an outbound message as sent.
    pub fn mark_outbound_sent(&self, id: &str) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE outbox SET state = 'sent', updated_at = ?2 WHERE id = ?1",
                params![id, enc_time(Utc::now())],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Record a failed send attempt and put it back in the queue.
    pub fn mark_outbound_failed(&self, id: &str, error: &str) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE outbox SET state = 'pending', attempts = attempts + 1, last_error = ?2,
                                   updated_at = ?3
                 WHERE id = ?1",
                params![id, error, enc_time(Utc::now())],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Set a queued message aside so nothing tries it again.
    ///
    /// This is for a failure that will not change: a refused token, a payload the provider rejects,
    /// or an attempt count that has run out. The row stays in the database with its last error, so
    /// the UI can show what happened instead of a message that quietly vanished.
    pub fn abandon_outbound(&self, id: &str, error: &str) -> Result<()> {
        self.db
            .connection()
            .execute(
                "UPDATE outbox SET state = 'failed', last_error = ?2, updated_at = ?3
                 WHERE id = ?1",
                params![id, error, enc_time(Utc::now())],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// The outbox, newest first, for the conversation screen and for tests.
    ///
    /// Returns id, state, attempts and the last error. Bodies are left out on purpose: they are
    /// sealed, and a caller that wants one asks [`Store::pending_outbound`] for it.
    pub fn outbox_rows(&self, limit: usize) -> Result<Vec<OutboxRow>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(
                "SELECT id, state, attempts, last_error FROM outbox
                 ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(OutboxRow {
                    id: row.get(0)?,
                    state: row.get(1)?,
                    attempts: row.get(2)?,
                    last_error: row.get(3)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// The state of one outbox row: its state, how many attempts it has had, and its last error.
    pub fn outbound_status(&self, id: &str) -> Result<Option<(String, u32, Option<String>)>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare("SELECT state, attempts, last_error FROM outbox WHERE id = ?1")
            .map_err(map_sql)?;
        let mut rows = stmt.query(params![id]).map_err(map_sql)?;
        match rows.next().map_err(map_sql)? {
            Some(row) => Ok(Some((
                row.get::<_, String>(0).map_err(map_sql)?,
                row.get::<_, u32>(1).map_err(map_sql)?,
                row.get::<_, Option<String>>(2).map_err(map_sql)?,
            ))),
            None => Ok(None),
        }
    }

    /// Every outbox row still waiting, for the settings screen and for tests.
    pub fn outbound_queue_len(&self) -> Result<u64> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare("SELECT count(*) FROM outbox WHERE state = 'pending'")
            .map_err(map_sql)?;
        stmt.query_row([], |row| row.get::<_, u64>(0))
            .map_err(map_sql)
    }

    /// Delete messages older than `cutoff`. Returns how many rows went away.
    pub fn purge_older_than(&self, cutoff: DateTime<Utc>) -> Result<usize> {
        let deleted = self
            .db
            .connection()
            .execute(
                "DELETE FROM messages WHERE sent_at < ?1",
                params![enc_time(cutoff)],
            )
            .map_err(map_sql)?;
        self.db
            .connection()
            .execute(
                "DELETE FROM threads WHERE id NOT IN (SELECT DISTINCT thread_id FROM messages)",
                [],
            )
            .map_err(map_sql)?;
        Ok(deleted)
    }

    /// The person's own folders, in strip order.
    ///
    /// The two fixed views (All and Unread) are not rows here: they are not editable or deletable,
    /// so they live in code and never in the database.
    pub fn folders(&self) -> Result<Vec<FolderRecord>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare("SELECT id, name, position FROM folders ORDER BY position ASC, created_at ASC")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(FolderRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    position: row.get(2)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_sql)
    }

    /// Create a folder at the end of the strip.
    pub fn create_folder(&self, name: &str) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::InvalidPayload("a folder needs a name".to_owned()));
        }
        let id = format!("folder-{}", uuid::Uuid::new_v4());
        let now = enc_time(Utc::now());
        let position: i64 = self
            .db
            .connection()
            .query_row(
                "SELECT COALESCE(MAX(position), 0) + 1 FROM folders",
                [],
                |row| row.get(0),
            )
            .map_err(map_sql)?;
        self.db
            .connection()
            .execute(
                "INSERT INTO folders (id, name, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, name, position, now],
            )
            .map_err(map_sql)?;
        Ok(id)
    }

    /// Rename a folder.
    pub fn rename_folder(&self, id: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::InvalidPayload("a folder needs a name".to_owned()));
        }
        self.db
            .connection()
            .execute(
                "UPDATE folders SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, name, enc_time(Utc::now())],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Delete a folder. Its memberships go with it; the conversations do not.
    pub fn delete_folder(&self, id: &str) -> Result<()> {
        self.db
            .connection()
            .execute("DELETE FROM folders WHERE id = ?1", params![id])
            .map_err(map_sql)?;
        Ok(())
    }

    /// Put a conversation in a folder, or leave it where it is when it is already there.
    pub fn assign_thread(&self, folder_id: &str, thread: &ThreadId) -> Result<()> {
        self.db
            .connection()
            .execute(
                "INSERT INTO thread_folders (folder_id, thread_id, added_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (folder_id, thread_id) DO NOTHING",
                params![folder_id, thread.as_str(), enc_time(Utc::now())],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Take a conversation out of a folder.
    pub fn unassign_thread(&self, folder_id: &str, thread: &ThreadId) -> Result<()> {
        self.db
            .connection()
            .execute(
                "DELETE FROM thread_folders WHERE folder_id = ?1 AND thread_id = ?2",
                params![folder_id, thread.as_str()],
            )
            .map_err(map_sql)?;
        Ok(())
    }

    /// Which folders each conversation is in, keyed by thread id.
    ///
    /// One query rather than one per row: the strip needs every conversation's memberships at once
    /// to count them, and a query per thread is what makes a list slow.
    pub fn folder_memberships(&self) -> Result<std::collections::HashMap<String, Vec<String>>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare("SELECT thread_id, folder_id FROM thread_folders")
            .map_err(map_sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(map_sql)?;
        let mut out: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for row in rows {
            let (thread, folder) = row.map_err(map_sql)?;
            out.entry(thread).or_default().push(folder);
        }
        Ok(out)
    }

    /// Counts for the settings screen.
    pub fn stats(&self) -> Result<StoreStats> {
        let conn = self.db.connection();
        let count = |sql: &str| -> Result<u64> {
            conn.query_row(sql, [], |row| row.get::<_, i64>(0))
                .map(|value| value.max(0) as u64)
                .map_err(map_sql)
        };
        Ok(StoreStats {
            accounts: count("SELECT count(*) FROM accounts")?,
            threads: count("SELECT count(*) FROM threads")?,
            messages: count("SELECT count(*) FROM messages")?,
            pending_outbound: count("SELECT count(*) FROM outbox WHERE state = 'pending'")?,
            schema_version: self.db.schema_version()?,
        })
    }

    /// Every attachment recorded for a message.
    pub fn attachments(&self, message: &unified_core::MessageId) -> Result<Vec<Attachment>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(
                "SELECT kind, mime_type, file_name, size_bytes, provider_id, url
                 FROM attachments WHERE message_id = ?1 ORDER BY position ASC",
            )
            .map_err(map_sql)?;
        let rows = stmt
            .query_map(params![message.as_str()], |row| {
                Ok(Attachment {
                    kind: dec_attachment_kind(&row.get::<_, String>(0)?),
                    mime_type: row.get(1)?,
                    file_name: row.get(2)?,
                    size_bytes: row.get::<_, Option<i64>>(3)?.map(|size| size as u64),
                    provider_id: row.get(4)?,
                    preview_provider_id: row.get(6)?,
                    url: row.get(5)?,
                })
            })
            .map_err(map_sql)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(map_sql)
    }

    fn seal(&self, plaintext: &[u8]) -> Result<(Vec<u8>, bool, Option<u32>)> {
        match self.db.cipher() {
            Some(cipher) => {
                let (ciphertext, version) = cipher.seal(plaintext)?;
                Ok((ciphertext, true, Some(version)))
            }
            None => Ok((plaintext.to_vec(), false, None)),
        }
    }

    fn encode_payload(&self, message: &Message) -> Result<(Vec<u8>, bool, Option<u32>)> {
        let json = serde_json::to_vec(message)?;
        self.seal(&json)
    }

    fn decode_payload(&self, raw: RawMessage) -> Result<Message> {
        let bytes = if raw.encrypted {
            let cipher = self.db.cipher().ok_or_else(|| {
                Error::Storage("message is sealed but no cipher is configured".to_owned())
            })?;
            cipher.open(&raw.payload, raw.key_version.unwrap_or_default())?
        } else {
            raw.payload
        };
        let mut message: Message = serde_json::from_slice(&bytes)?;
        // The status column is authoritative. `apply_status` writes the column and never rewrites
        // the stored payload, so a read that trusted the payload would keep returning the status
        // the message had when it was first stored.
        if let Some(status) = raw.status.as_deref().and_then(dec_status) {
            message.status = Some(status);
        }
        Ok(message)
    }

    /// Record a message's attachments.
    ///
    /// The payload keeps the whole message, but the `attachments` table is what the UI queries, so
    /// it has to be written as well. Re-applying a message replaces the previous set.
    fn write_attachments(&self, tx: &rusqlite::Transaction<'_>, message: &Message) -> Result<()> {
        tx.execute(
            "DELETE FROM attachments WHERE message_id = ?1",
            params![message.id.as_str()],
        )
        .map_err(map_sql)?;
        for (position, attachment) in message.attachments.iter().enumerate() {
            tx.execute(
                "INSERT INTO attachments
                    (message_id, position, kind, mime_type, file_name, size_bytes, provider_id,
                     preview_provider_id, url)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    message.id.as_str(),
                    position as i64,
                    enc_attachment_kind(attachment.kind),
                    attachment.mime_type,
                    attachment.file_name,
                    attachment.size_bytes.map(|size| size as i64),
                    attachment.provider_id,
                    attachment.preview_provider_id,
                    attachment.url,
                ],
            )
            .map_err(map_sql)?;
        }
        Ok(())
    }

    fn rewrite_payload(&self, message: &Message) -> Result<()> {
        let (payload, encrypted, key_version) = self.encode_payload(message)?;
        self.db
            .connection()
            .execute(
                "UPDATE messages SET payload = ?2, encrypted = ?3, key_version = ?4 WHERE id = ?1",
                params![message.id.as_str(), payload, encrypted as i64, key_version],
            )
            .map_err(map_sql)?;
        Ok(())
    }
}

const MESSAGE_SELECT: &str = "SELECT m.id, m.provider_id, m.conversation_id, m.peer_id,
        m.direction, m.kind, m.payload, m.encrypted, m.key_version, m.sent_at, m.status,
        m.account_id, a.channel AS channel, a.external_id AS external_id
   FROM messages m JOIN accounts a ON a.id = m.account_id";

#[allow(dead_code)] // row shape mirrors the SQL columns
struct RawMessage {
    id: String,
    provider_id: String,
    conversation_id: String,
    peer_id: String,
    direction: String,
    kind: String,
    payload: Vec<u8>,
    encrypted: bool,
    key_version: Option<u32>,
    sent_at: String,
    status: Option<String>,
    account_id: String,
    channel: String,
    external_id: String,
}

fn raw_from_row(row: &Row<'_>) -> rusqlite::Result<RawMessage> {
    Ok(RawMessage {
        id: row.get("id")?,
        provider_id: row
            .get::<_, Option<String>>("provider_id")?
            .unwrap_or_default(),
        conversation_id: row.get("conversation_id")?,
        peer_id: row.get("peer_id")?,
        direction: row.get("direction")?,
        kind: row.get("kind")?,
        payload: row.get("payload")?,
        encrypted: row.get::<_, i64>("encrypted")? != 0,
        key_version: row.get("key_version")?,
        sent_at: row.get("sent_at")?,
        status: row.get("status")?,
        account_id: row.get("account_id")?,
        channel: row.get("channel")?,
        external_id: row.get("external_id")?,
    })
}

fn enc_time(value: DateTime<Utc>) -> String {
    value.to_rfc3339()
}

fn dec_time(value: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| parsed.with_timezone(&Utc))
        .map_err(|error| Error::Storage(format!("bad timestamp {value:?}: {error}")))
}

fn enc_direction(direction: Direction) -> &'static str {
    match direction {
        Direction::Inbound => "inbound",
        Direction::Outbound => "outbound",
    }
}

fn dec_direction(value: &str) -> Result<Direction> {
    match value {
        "inbound" => Ok(Direction::Inbound),
        "outbound" => Ok(Direction::Outbound),
        other => Err(Error::Storage(format!("unknown direction {other:?}"))),
    }
}

fn enc_kind(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Text => "text",
        MessageKind::Media => "media",
        MessageKind::Reaction => "reaction",
        MessageKind::System => "system",
        MessageKind::Unsupported => "unsupported",
    }
}

fn enc_status(status: DeliveryStatus) -> &'static str {
    match status {
        DeliveryStatus::Queued => "queued",
        DeliveryStatus::Sent => "sent",
        DeliveryStatus::Delivered => "delivered",
        DeliveryStatus::Read => "read",
        DeliveryStatus::Failed => "failed",
    }
}

fn dec_status(value: &str) -> Option<DeliveryStatus> {
    match value {
        "queued" => Some(DeliveryStatus::Queued),
        "sent" => Some(DeliveryStatus::Sent),
        "delivered" => Some(DeliveryStatus::Delivered),
        "read" => Some(DeliveryStatus::Read),
        "failed" => Some(DeliveryStatus::Failed),
        _ => None,
    }
}

fn enc_attachment_kind(kind: unified_core::AttachmentKind) -> &'static str {
    use unified_core::AttachmentKind;
    match kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Video => "video",
        AttachmentKind::Audio => "audio",
        AttachmentKind::Voice => "voice",
        AttachmentKind::Document => "document",
        AttachmentKind::Sticker => "sticker",
        AttachmentKind::Location => "location",
        AttachmentKind::Contact => "contact",
        AttachmentKind::Unknown => "unknown",
    }
}

fn dec_attachment_kind(value: &str) -> unified_core::AttachmentKind {
    match value {
        "image" => unified_core::AttachmentKind::Image,
        "video" => unified_core::AttachmentKind::Video,
        "audio" => unified_core::AttachmentKind::Audio,
        "voice" => unified_core::AttachmentKind::Voice,
        "document" => unified_core::AttachmentKind::Document,
        "sticker" => unified_core::AttachmentKind::Sticker,
        "location" => unified_core::AttachmentKind::Location,
        "contact" => unified_core::AttachmentKind::Contact,
        _ => unified_core::AttachmentKind::Unknown,
    }
}

fn preview(message: &Message) -> Option<String> {
    match (&message.text, message.kind) {
        (Some(text), _) => Some(text.chars().take(160).collect()),
        (None, MessageKind::Media) => Some("[media]".to_owned()),
        (None, _) => None,
    }
}

fn outbox_id() -> String {
    // A real UUID: the old time-plus-pid form was unique only as long as two sends never landed
    // in the same nanosecond on the same process, which a retry loop can do.
    format!("ob-{}", uuid::Uuid::new_v4())
}

/// The UI settings the user can change, kept in the `meta` table.
///
/// Keys and defaults are the ones named in the design spec: `ui.theme` system, `ui.accent` green,
/// `ui.navigation` bottom, `ui.shape` round, `ui.font` Roboto, `ui.font_scale` 1.0 in 0.85 to 1.2.
#[derive(Clone, Debug, PartialEq)]
pub struct UiSettings {
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// One of the eight accents: green, blue, indigo, purple, orange, teal, rose, amber.
    pub accent: String,
    /// `bottom`, `tabs` or `drawer`.
    pub navigation: String,
    /// `round` (soft) or `sharp` (dense).
    pub shape: String,
    /// Font family name.
    pub font: String,
    /// Text size multiplier, 0.85 to 1.2.
    pub font_scale: f64,
    /// Interface language: `ar` is Modern Standard Arabic and the default, `ar-EG` is Egyptian,
    /// `en` is English.
    pub language: String,
    /// Show the platform badge on the avatar corner in the conversation list. On by default: this
    /// app aggregates several networks, so where a conversation came from is the first thing a row
    /// has to say.
    pub platform_badge: bool,
    /// `24` or `12`, for every time the app prints. Twelve is the default: a person reading a
    /// conversation list at a glance reads "٣:٤٠ م" faster than "15:40", and the settings screen
    /// keeps twenty-four available for anyone who wants it.
    pub time_format: String,
    /// `gregorian`, `hijri`, or `both`.
    pub calendar: String,
    /// Send read receipts. A conversation can override this either way, and so can a platform; see
    /// `Store::read_receipts_for_thread`, which resolves the three levels in that order.
    ///
    /// Off until the person turns it on. The design note for this setting had it on, on the
    /// reasoning that suppressing a receipt is the social decision and so should be the opt-in.
    /// The app, however, has never sent one - there was no code for it - so shipping this build with
    /// it on would start telling his contacts "read" the first time he opened a conversation, a
    /// change in how he appears to other people that he never asked for. The switch is on the
    /// settings screen and one tap away; the default waits for him.
    pub read_receipts: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: "system".to_owned(),
            accent: "green".to_owned(),
            navigation: "bottom".to_owned(),
            shape: "round".to_owned(),
            font: "Roboto".to_owned(),
            font_scale: 1.0,
            language: "ar".to_owned(),
            platform_badge: true,
            time_format: "12".to_owned(),
            calendar: "gregorian".to_owned(),
            read_receipts: false,
        }
    }
}

/// The interface languages: Modern Standard Arabic (the default), Egyptian Arabic, English.
pub const LANGUAGES: [&str; 3] = ["ar", "ar-EG", "en"];

/// How the app prints a time.
pub const TIME_FORMATS: [&str; 2] = ["24", "12"];

/// Which calendar dates are shown in. `both` shows the Hijri date under the Gregorian one.
pub const CALENDARS: [&str; 3] = ["gregorian", "hijri", "both"];

/// The accents, in the order the picker shows them.
pub const ACCENTS: [&str; 8] = [
    "green", "blue", "indigo", "purple", "orange", "teal", "rose", "amber",
];

impl UiSettings {
    /// The stored key and string form of each setting.
    pub fn pairs(&self) -> [(&'static str, String); 11] {
        [
            ("ui.theme", self.theme.clone()),
            ("ui.accent", self.accent.clone()),
            ("ui.navigation", self.navigation.clone()),
            ("ui.shape", self.shape.clone()),
            ("ui.font", self.font.clone()),
            ("ui.font_scale", self.font_scale.to_string()),
            ("ui.language", self.language.clone()),
            (
                "ui.platform_badge",
                if self.platform_badge { "on" } else { "off" }.to_owned(),
            ),
            ("ui.time_format", self.time_format.clone()),
            ("ui.calendar", self.calendar.clone()),
            (
                "ui.read_receipts",
                if self.read_receipts { "on" } else { "off" }.to_owned(),
            ),
        ]
    }

    /// Read settings through a lookup, keeping the default wherever the stored value is missing or
    /// not one of the values this build knows.
    pub fn from_lookup(mut lookup: impl FnMut(&str) -> Result<Option<String>>) -> Result<Self> {
        let mut settings = UiSettings::default();
        if let Some(value) = lookup("ui.theme")? {
            if matches!(value.as_str(), "system" | "light" | "dark") {
                settings.theme = value;
            }
        }
        if let Some(value) = lookup("ui.accent")? {
            if ACCENTS.contains(&value.as_str()) {
                settings.accent = value;
            }
        }
        if let Some(value) = lookup("ui.navigation")? {
            if matches!(value.as_str(), "bottom" | "tabs" | "drawer") {
                settings.navigation = value;
            }
        }
        if let Some(value) = lookup("ui.shape")? {
            if matches!(value.as_str(), "round" | "sharp") {
                settings.shape = value;
            }
        }
        if let Some(value) = lookup("ui.font")? {
            if !value.trim().is_empty() {
                settings.font = value;
            }
        }
        if let Some(value) = lookup("ui.language")? {
            if LANGUAGES.contains(&value.as_str()) {
                settings.language = value;
            }
        }
        if let Some(value) = lookup("ui.platform_badge")? {
            match value.as_str() {
                "on" => settings.platform_badge = true,
                "off" => settings.platform_badge = false,
                _ => {}
            }
        }
        if let Some(value) = lookup("ui.time_format")? {
            if TIME_FORMATS.contains(&value.as_str()) {
                settings.time_format = value;
            }
        }
        if let Some(value) = lookup("ui.calendar")? {
            if CALENDARS.contains(&value.as_str()) {
                settings.calendar = value;
            }
        }
        if let Some(value) = lookup("ui.read_receipts")? {
            match value.as_str() {
                "on" => settings.read_receipts = true,
                "off" => settings.read_receipts = false,
                _ => {}
            }
        }
        if let Some(value) = lookup("ui.font_scale")? {
            if let Ok(scale) = value.parse::<f64>() {
                if (0.85..=1.2).contains(&scale) {
                    settings.font_scale = scale;
                }
            }
        }
        Ok(settings)
    }

    /// Reject a value the app must not store.
    pub fn validate(&self) -> Result<()> {
        let bad = |what: &str, value: String| {
            Error::InvalidPayload(format!("{what} is not a valid setting: {value}"))
        };
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            return Err(bad("ui.theme", self.theme.clone()));
        }
        if !ACCENTS.contains(&self.accent.as_str()) {
            return Err(bad("ui.accent", self.accent.clone()));
        }
        if !matches!(self.navigation.as_str(), "bottom" | "tabs" | "drawer") {
            return Err(bad("ui.navigation", self.navigation.clone()));
        }
        if !matches!(self.shape.as_str(), "round" | "sharp") {
            return Err(bad("ui.shape", self.shape.clone()));
        }
        if self.font.trim().is_empty() {
            return Err(bad("ui.font", self.font.clone()));
        }
        if !(0.85..=1.2).contains(&self.font_scale) {
            return Err(bad("ui.font_scale", self.font_scale.to_string()));
        }
        if !LANGUAGES.contains(&self.language.as_str()) {
            return Err(bad("ui.language", self.language.clone()));
        }
        if !TIME_FORMATS.contains(&self.time_format.as_str()) {
            return Err(bad("ui.time_format", self.time_format.clone()));
        }
        if !CALENDARS.contains(&self.calendar.as_str()) {
            return Err(bad("ui.calendar", self.calendar.clone()));
        }
        Ok(())
    }

    /// The accent's position in the picker, for the theme global.
    pub fn accent_index(&self) -> i32 {
        ACCENTS
            .iter()
            .position(|name| *name == self.accent)
            .map(|index| index as i32)
            .unwrap_or(0)
    }

    /// Whether the dense density is selected.
    pub fn is_sharp(&self) -> bool {
        self.shape == "sharp"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use unified_core::domain::{AttachmentKind, ChannelId};
    use unified_core::{ConversationId, MessageId, OutboundBody};

    /// A body cipher that is obviously not real crypto, for testing the storage path only.
    #[derive(Debug)]
    struct XorCipher {
        version: u32,
    }

    impl BodyCipher for XorCipher {
        fn seal(&self, plaintext: &[u8]) -> Result<(Vec<u8>, u32)> {
            Ok((
                plaintext.iter().map(|byte| byte ^ 0x5a).collect(),
                self.version,
            ))
        }

        fn open(&self, ciphertext: &[u8], _key_version: u32) -> Result<Vec<u8>> {
            Ok(ciphertext.iter().map(|byte| byte ^ 0x5a).collect())
        }
    }

    fn at(second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, second).unwrap()
    }

    fn store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .register_account(&AccountRecord {
                id: AccountId::new("acc"),
                channel: ChannelId::Telegram,
                external_id: "bot-1".to_owned(),
                display_name: "Telegram".to_owned(),
                key_version: 1,
                created_at: at(0),
            })
            .unwrap();
        store
    }

    fn account() -> AccountRef {
        AccountRef::new(ChannelId::Telegram, AccountId::new("acc"), "bot-1")
    }

    fn inbound(text: &str, second: u32) -> Message {
        Message::inbound(account(), ConversationId::new("chat-1"), "peer-1")
            .with_text(text)
            .with_provider_id(format!("tg-{second}"))
            .at(at(second))
    }

    #[test]
    fn schema_migrates_to_the_latest_version() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(
            store.stats().unwrap().schema_version,
            crate::latest_version()
        );
    }

    #[test]
    fn messages_are_stored_once_and_counted() {
        let store = store();
        let message = inbound("hello", 1);
        assert!(store.apply_message(&message).unwrap());
        assert!(!store.apply_message(&message).unwrap());

        let stats = store.stats().unwrap();
        assert_eq!(stats.messages, 1);
        assert_eq!(stats.threads, 1);

        let threads = store.threads(None).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].unread, 1);
        assert_eq!(threads[0].last_text.as_deref(), Some("hello"));

        let loaded = store.thread_messages(&threads[0].id, 10).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].text.as_deref(), Some("hello"));
        assert_eq!(loaded[0].account.external_id, "bot-1");
    }

    #[test]
    fn outbound_messages_do_not_bump_unread() {
        let store = store();
        store.apply_message(&inbound("in", 1)).unwrap();
        let reply = Message::outbound(account(), ConversationId::new("chat-1"), "peer-1")
            .with_text("out")
            .with_provider_id("tg-out")
            .at(at(2));
        store.apply_message(&reply).unwrap();

        let thread = store.threads(None).unwrap().remove(0);
        assert_eq!(thread.unread, 1);
        assert_eq!(thread.last_text.as_deref(), Some("out"));

        store.mark_read(&thread.id).unwrap();
        assert_eq!(store.threads(None).unwrap()[0].unread, 0);
    }

    #[test]
    fn unregistered_accounts_are_refused() {
        let store = Store::open_in_memory().unwrap();
        let err = store.apply_message(&inbound("hi", 1)).unwrap_err();
        assert!(matches!(err, Error::Storage(_)));
    }

    #[test]
    fn sealed_bodies_are_not_readable_in_the_file() {
        let store = Store::open_in_memory()
            .unwrap()
            .with_cipher(Arc::new(XorCipher { version: 3 }));
        store
            .register_account(&AccountRecord {
                id: AccountId::new("acc"),
                channel: ChannelId::Telegram,
                external_id: "bot-1".to_owned(),
                display_name: "Telegram".to_owned(),
                key_version: 3,
                created_at: at(0),
            })
            .unwrap();
        store
            .apply_message(&inbound("very secret text", 1))
            .unwrap();

        let (encrypted, payload): (i64, Vec<u8>) = store
            .connection()
            .query_row(
                "SELECT encrypted, payload FROM messages LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(encrypted, 1);
        assert!(!String::from_utf8_lossy(&payload).contains("very secret"));

        let loaded = store
            .thread_messages(&store.threads(None).unwrap()[0].id, 10)
            .unwrap();
        assert_eq!(loaded[0].text.as_deref(), Some("very secret text"));
    }

    #[test]
    fn status_and_reactions_land_on_the_right_message() {
        let store = store();
        store.apply_message(&inbound("hello", 1)).unwrap();

        let update = StatusUpdate {
            account: account(),
            provider_message_id: "tg-1".to_owned(),
            status: DeliveryStatus::Delivered,
            at: at(5),
            error: None,
        };
        assert!(store.apply_status(&update).unwrap());
        assert!(!store
            .apply_status(&StatusUpdate {
                provider_message_id: "missing".to_owned(),
                ..update
            })
            .unwrap());

        let reaction = Reaction {
            account: account(),
            conversation_id: ConversationId::new("chat-1"),
            provider_message_id: "tg-1".to_owned(),
            emoji: Some("👍".to_owned()),
            removed: false,
            at: at(6),
        };
        assert!(store.apply_reaction(&reaction).unwrap());
        let message = store
            .find_message_by_provider_id(&AccountId::new("acc"), "tg-1")
            .unwrap()
            .unwrap();
        let reactions = message.raw.unwrap()["reactions"].clone();
        assert_eq!(reactions.as_array().unwrap().len(), 1);
        assert_eq!(reactions[0]["emoji"], "👍");
    }

    #[test]
    fn the_echo_of_our_own_reaction_confirms_it_instead_of_counting_twice() {
        let store = store();
        store.apply_message(&inbound("hello", 1)).unwrap();

        let local = Reaction {
            account: account(),
            conversation_id: ConversationId::new("chat-1"),
            provider_message_id: "tg-1".to_owned(),
            emoji: Some("\u{1F44D}".to_owned()),
            removed: false,
            at: at(6),
        };
        assert!(store.apply_reaction_from(&local, true).unwrap());

        // The provider echoes the same reaction back. It is the same reaction, not a second one.
        assert!(store.apply_reaction(&local).unwrap());

        let message = store
            .find_message_by_provider_id(&AccountId::new("acc"), "tg-1")
            .unwrap()
            .unwrap();
        let reactions = message.raw.unwrap()["reactions"].clone();
        assert_eq!(reactions.as_array().unwrap().len(), 1);
        assert_eq!(reactions[0]["confirmed"], true);

        // A repeated echo is not de-duplicated: the envelope cannot tell a repeat of our own
        // reaction from a second person using the same emoji, and guessing would lose a real
        // reaction. Providers echo once per reaction, which is what this relies on.
    }

    #[test]
    fn two_people_reacting_with_the_same_emoji_still_count_twice() {
        let store = store();
        store.apply_message(&inbound("hello", 1)).unwrap();

        let one = Reaction {
            account: account(),
            conversation_id: ConversationId::new("chat-1"),
            provider_message_id: "tg-1".to_owned(),
            emoji: Some("\u{1F44D}".to_owned()),
            removed: false,
            at: at(6),
        };
        assert!(store.apply_reaction(&one).unwrap());
        assert!(store.apply_reaction(&one).unwrap());

        let message = store
            .find_message_by_provider_id(&AccountId::new("acc"), "tg-1")
            .unwrap()
            .unwrap();
        assert_eq!(
            message.raw.unwrap()["reactions"].as_array().unwrap().len(),
            2
        );
    }

    #[test]
    fn a_local_reaction_for_a_message_we_do_not_have_is_not_written() {
        let store = store();
        let local = Reaction {
            account: account(),
            conversation_id: ConversationId::new("chat-1"),
            provider_message_id: "tg-missing".to_owned(),
            emoji: Some("\u{1F44D}".to_owned()),
            removed: false,
            at: at(6),
        };
        assert!(!store.apply_reaction_from(&local, true).unwrap());
    }

    #[test]
    fn cursor_round_trips_through_the_database() {
        let store = store();
        let account_id = AccountId::new("acc");
        let mut cursor = store.cursor(&account_id).unwrap();
        assert_eq!(cursor.seq, 0);
        cursor.advance(12, at(1)).unwrap();
        store.store_cursor(&cursor).unwrap();
        assert_eq!(store.cursor(&account_id).unwrap().seq, 12);
    }

    #[test]
    fn outbox_queues_and_settles() {
        let store = store();
        let thread = ThreadId::for_account_peer(&account(), "peer-1");
        let body = serde_json::to_vec(&OutboundBody::Text("queued".to_owned())).unwrap();
        let id = store
            .enqueue_outbound(&account(), &thread, "peer-1", body, Some("ref-1"))
            .unwrap();

        let pending = store.pending_outbound(10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].client_ref.as_deref(), Some("ref-1"));
        assert_eq!(pending[0].attempts, 0);
        let decoded: OutboundBody = serde_json::from_slice(&pending[0].body_json).unwrap();
        assert_eq!(decoded.text(), Some("queued"));

        store.mark_outbound_failed(&id, "network down").unwrap();
        assert_eq!(store.pending_outbound(10).unwrap()[0].attempts, 1);

        store.mark_outbound_sent(&id).unwrap();
        assert!(store.pending_outbound(10).unwrap().is_empty());
        assert_eq!(store.stats().unwrap().pending_outbound, 0);
    }

    #[test]
    fn purge_drops_old_messages_and_empty_threads() {
        let store = store();
        store.apply_message(&inbound("old", 1)).unwrap();
        let deleted = store.purge_older_than(at(2)).unwrap();
        assert_eq!(deleted, 1);
        assert_eq!(store.stats().unwrap().messages, 0);
        assert_eq!(store.stats().unwrap().threads, 0);
    }

    #[test]
    fn apply_message_records_attachments() {
        let store = store();
        let message = Message::inbound(account(), ConversationId::new("chat-1"), "peer-1")
            .with_attachment(
                Attachment::new(AttachmentKind::Image)
                    .with_mime_type("image/jpeg")
                    .with_size(2048),
            )
            .with_attachment(
                Attachment::new(AttachmentKind::Document).with_mime_type("application/pdf"),
            )
            .at(at(1));
        store.apply_message(&message).unwrap();
        let attachments = store.attachments(&message.id).unwrap();
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0].mime_type.as_deref(), Some("image/jpeg"));
        assert_eq!(attachments[0].size_bytes, Some(2048));
        assert_eq!(attachments[1].mime_type.as_deref(), Some("application/pdf"));
    }

    #[test]
    fn the_status_column_wins_over_the_stored_payload() {
        let store = store();
        let message = Message::inbound(account(), ConversationId::new("chat-1"), "peer-1")
            .with_text("hello")
            .with_provider_id("tg-1")
            .at(at(1))
            .with_status(DeliveryStatus::Queued);
        store.apply_message(&message).unwrap();
        store
            .apply_status(&StatusUpdate {
                account: account(),
                provider_message_id: "tg-1".to_owned(),
                status: DeliveryStatus::Read,
                at: at(2),
                error: None,
            })
            .unwrap();
        let read_back = store.message(&message.id).unwrap().unwrap();
        assert_eq!(read_back.status, Some(DeliveryStatus::Read));
    }

    #[test]
    fn backfill_does_not_mark_old_messages_unread() {
        let store = store();
        // Newest first, the way a history pull arrives: only the newest message is new to the
        // thread, so only that one may count as unread.
        store.apply_message(&inbound("newest", 30)).unwrap();
        store.apply_message(&inbound("older", 20)).unwrap();
        store.apply_message(&inbound("oldest", 10)).unwrap();
        let thread = &store.threads(None).unwrap()[0];
        assert_eq!(thread.unread, 1);
    }

    #[test]
    fn a_duplicate_message_leaves_no_empty_thread() {
        let store = store();
        let message = Message::inbound(account(), ConversationId::new("chat-1"), "peer-1")
            .with_text("hello")
            .with_provider_id("tg-1")
            .at(at(1));
        assert!(store.apply_message(&message).unwrap());
        assert!(!store.apply_message(&message).unwrap());
        let threads = store.threads(None).unwrap();
        assert_eq!(threads.len(), 1);
        let counts = store.stats().unwrap();
        assert_eq!(counts.messages, 1);
    }

    #[test]
    fn outbox_ids_are_unique_and_client_refs_cannot_repeat() {
        let store = store();
        let thread = ThreadId::new("thread-1");
        let first = store
            .enqueue_outbound(&account(), &thread, "peer-1", b"{}".to_vec(), Some("ref-1"))
            .unwrap();
        let second = store
            .enqueue_outbound(&account(), &thread, "peer-1", b"{}".to_vec(), None)
            .unwrap();
        assert_ne!(first, second);
        assert!(first.starts_with("ob-"));
        let repeated =
            store.enqueue_outbound(&account(), &thread, "peer-1", b"{}".to_vec(), Some("ref-1"));
        assert!(
            repeated.is_err(),
            "a repeated client reference must be rejected"
        );
    }

    #[test]
    fn unknown_ids_return_none() {
        let store = store();
        assert!(store.message(&MessageId::new("nope")).unwrap().is_none());
        assert!(store
            .find_message_by_provider_id(&AccountId::new("acc"), "nope")
            .unwrap()
            .is_none());
        assert!(store.thread(&ThreadId::new("nope")).unwrap().is_none());
    }
}

#[cfg(test)]
mod ui_settings_tests {
    use super::*;

    #[test]
    fn defaults_are_the_ones_the_spec_names() {
        let settings = UiSettings::default();
        assert_eq!(settings.theme, "system");
        assert_eq!(settings.accent, "green");
        assert_eq!(settings.navigation, "bottom");
        assert_eq!(settings.shape, "round");
        assert_eq!(settings.font, "Roboto");
        assert_eq!(settings.font_scale, 1.0);
        assert_eq!(
            settings.language, "ar",
            "Modern Standard Arabic is the default"
        );
        assert_eq!(settings.accent_index(), 0);
        assert!(!settings.is_sharp());
    }

    #[test]
    fn settings_round_trip_through_the_meta_table() {
        let store = Store::open_in_memory().expect("store");
        assert_eq!(store.ui_settings().expect("read"), UiSettings::default());

        let wanted = UiSettings {
            theme: "dark".to_owned(),
            accent: "purple".to_owned(),
            navigation: "drawer".to_owned(),
            shape: "sharp".to_owned(),
            font_scale: 1.15,
            ..UiSettings::default()
        };
        store.save_ui_settings(&wanted).expect("write");

        assert_eq!(store.ui_settings().expect("read"), wanted);
        assert_eq!(wanted.accent_index(), 3);
        assert!(wanted.is_sharp());
        // The raw keys are the ones the spec names.
        assert_eq!(
            store.meta("ui.theme").expect("meta").as_deref(),
            Some("dark")
        );
        assert_eq!(
            store.meta("ui.font").expect("meta").as_deref(),
            Some("Roboto")
        );
        assert_eq!(
            store.meta("ui.language").expect("meta").as_deref(),
            Some("ar")
        );
    }

    #[test]
    fn a_value_this_build_does_not_know_falls_back_to_its_default() {
        let store = Store::open_in_memory().expect("store");
        store.set_meta("ui.accent", "chartreuse").expect("write");
        store.set_meta("ui.font_scale", "4.0").expect("write");
        store.set_meta("ui.navigation", "sidebar").expect("write");
        let settings = store.ui_settings().expect("read");
        assert_eq!(settings.accent, "green");
        assert_eq!(settings.font_scale, 1.0);
        assert_eq!(settings.navigation, "bottom");
    }

    #[test]
    fn a_thread_override_has_three_states() {
        let store = Store::open_in_memory().expect("store");
        store
            .register_account(&AccountRecord {
                id: AccountId::new("a1"),
                channel: "telegram".parse().expect("channel"),
                external_id: "bot-1".to_owned(),
                display_name: "Bot".to_owned(),
                key_version: 1,
                created_at: Utc::now(),
            })
            .expect("account");
        store
            .db
            .connection()
            .execute(
                "INSERT INTO threads (id, account_id, peer_id, last_message_at, unread, pinned, archived)
                 VALUES ('t1', 'a1', 'p1', '2026-12-23T20:00:00Z', 0, 0, 0)",
                [],
            )
            .expect("thread");
        let thread = ThreadId::new("t1");

        // He has not chosen anything for this conversation, so it follows the global setting.
        assert_eq!(store.thread_read_receipts(&thread).expect("read"), None);

        // He exempts this one conversation.
        store
            .set_thread_read_receipts(&thread, Some(false))
            .expect("write");
        assert_eq!(
            store.thread_read_receipts(&thread).expect("read"),
            Some(false)
        );

        // Changing the global default must not disturb the choice he made here: a stored false is
        // his decision, not an empty slot.
        let settings = UiSettings {
            read_receipts: false,
            ..UiSettings::default()
        };
        store.save_ui_settings(&settings).expect("save");
        assert_eq!(
            store.thread_read_receipts(&thread).expect("read"),
            Some(false),
            "his choice for this conversation survives a change to the global default"
        );

        // Clearing the override returns the conversation to the global setting.
        store
            .set_thread_read_receipts(&thread, None)
            .expect("clear");
        assert_eq!(store.thread_read_receipts(&thread).expect("read"), None);

        // A conversation that is not there is an error, not a silent no-op.
        assert!(store
            .set_thread_read_receipts(&ThreadId::new("missing"), Some(true))
            .is_err());
    }

    #[test]
    fn read_receipts_resolve_from_the_most_specific_choice() {
        let store = Store::open_in_memory().expect("store");
        for (id, channel) in [("a1", "whatsapp"), ("a2", "telegram")] {
            store
                .register_account(&AccountRecord {
                    id: AccountId::new(id),
                    channel: channel.parse().expect("channel"),
                    external_id: format!("{channel}-1"),
                    display_name: channel.to_owned(),
                    key_version: 1,
                    created_at: Utc::now(),
                })
                .expect("account");
        }
        for (thread, account) in [("t-wa", "a1"), ("t-tg", "a2")] {
            store
                .db
                .connection()
                .execute(
                    "INSERT INTO threads (id, account_id, peer_id, last_message_at, unread, pinned, archived)
                     VALUES (?1, ?2, 'p1', '2026-12-23T20:00:00Z', 0, 0, 0)",
                    params![thread, account],
                )
                .expect("thread");
        }
        let whatsapp_thread = ThreadId::new("t-wa");
        let telegram_thread = ThreadId::new("t-tg");

        // Global only: off means off everywhere.
        assert!(!store
            .read_receipts_for_thread(&whatsapp_thread, false)
            .expect("resolve"));
        assert!(!store
            .read_receipts_for_thread(&telegram_thread, false)
            .expect("resolve"));

        // A platform rule overrides the global default for that platform alone.
        store
            .set_platform_read_receipts("whatsapp", Some(true))
            .expect("platform");
        assert!(store
            .read_receipts_for_thread(&whatsapp_thread, false)
            .expect("resolve"));
        assert!(!store
            .read_receipts_for_thread(&telegram_thread, false)
            .expect("resolve"));

        // A conversation rule overrides both, in either direction.
        store
            .set_thread_read_receipts(&whatsapp_thread, Some(false))
            .expect("thread off");
        assert!(!store
            .read_receipts_for_thread(&whatsapp_thread, true)
            .expect("resolve"));
        store
            .set_thread_read_receipts(&telegram_thread, Some(true))
            .expect("thread on");
        assert!(store
            .read_receipts_for_thread(&telegram_thread, false)
            .expect("resolve"));

        // Clearing the platform rule puts the platform back on the global default.
        store
            .set_platform_read_receipts("whatsapp", None)
            .expect("clear");
        assert_eq!(
            store.platform_read_receipts("whatsapp").expect("read"),
            None
        );
    }

    #[test]
    fn saving_rejects_values_outside_the_spec() {
        let store = Store::open_in_memory().expect("store");
        let scale = UiSettings {
            font_scale: 0.5,
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&scale).is_err());
        // Nothing was written by the rejected save.
        assert_eq!(store.meta("ui.theme").expect("meta"), None);

        let accent = UiSettings {
            accent: "chartreuse".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&accent).is_err());

        let shape = UiSettings {
            shape: "pill".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&shape).is_err());

        let language = UiSettings {
            language: "fr".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&language).is_err());

        let clock = UiSettings {
            time_format: "13".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&clock).is_err());

        let calendar = UiSettings {
            calendar: "julian".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&calendar).is_err());

        // The new choices are all storable when they are the real ones.
        let chosen = UiSettings {
            time_format: "12".to_owned(),
            calendar: "both".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&chosen).is_ok());
        assert_eq!(store.ui_settings().expect("read"), chosen);

        // Egyptian Arabic is a real choice, not the default.
        let egyptian = UiSettings {
            language: "ar-EG".to_owned(),
            ..UiSettings::default()
        };
        assert!(store.save_ui_settings(&egyptian).is_ok());
        assert_eq!(store.ui_settings().expect("read").language, "ar-EG");
    }
}

impl Store {
    /// Store a draft, superseding any other pending draft for the same inbound message.
    pub fn save_draft(&self, draft: &DraftRecord) -> Result<()> {
        let conn = self.db.connection();
        conn.execute(
            "UPDATE drafts SET status = 'superseded'
              WHERE account_id = ?1 AND reply_to_seq = ?2 AND status = 'pending_approval' AND id <> ?3",
            rusqlite::params![draft.account_id, draft.reply_to_seq, draft.id],
        )
        .map_err(map_sql)?;
        conn.execute(
            "INSERT INTO drafts (id, account_id, reply_to_seq, thread_id, status, reply_kind, body,
                                 model_id, model_sha256, vision_model, prompt_version, kb_version,
                                 used_rows, generated_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT (id) DO UPDATE SET
                 -- A draft this device already acted on is never made pending again by a pull.
                 -- The relay has no route to record an approval, so every sync hands back the
                 -- draft it still believes is waiting; without this the card came back after the
                 -- reply had gone and the same answer could be sent twice.
                 status = CASE
                     WHEN drafts.status IN ('approved', 'sent', 'rejected', 'dismissed')
                         THEN drafts.status
                     ELSE excluded.status
                 END,
                 body = excluded.body,
                 expires_at = excluded.expires_at",
            rusqlite::params![
                draft.id,
                draft.account_id,
                draft.reply_to_seq,
                draft.thread_id,
                draft.status,
                draft.reply_kind,
                draft.body,
                draft.model_id,
                draft.model_sha256,
                draft.vision_model,
                draft.prompt_version,
                draft.kb_version,
                draft.used_rows,
                draft.generated_at,
                draft.expires_at,
            ],
        )
        .map_err(map_sql)?;
        Ok(())
    }

    /// The pending draft for a conversation, if there is one.
    pub fn pending_draft(&self, thread_id: &str) -> Result<Option<DraftRecord>> {
        let conn = self.db.connection();
        let mut stmt = conn
            .prepare(
                "SELECT id, account_id, reply_to_seq, thread_id, status, reply_kind, body, model_id,
                        model_sha256, vision_model, prompt_version, kb_version, used_rows,
                        generated_at, expires_at
                   FROM drafts WHERE thread_id = ?1 AND status = 'pending_approval'
                   ORDER BY generated_at DESC LIMIT 1",
            )
            .map_err(map_sql)?;
        let draft = stmt
            .query_row([thread_id], |row| {
                Ok(DraftRecord {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    reply_to_seq: row.get(2)?,
                    thread_id: row.get(3)?,
                    status: row.get(4)?,
                    reply_kind: row.get(5)?,
                    body: row.get(6)?,
                    model_id: row.get(7)?,
                    model_sha256: row.get(8)?,
                    vision_model: row.get(9)?,
                    prompt_version: row.get(10)?,
                    kb_version: row.get(11)?,
                    used_rows: row.get(12)?,
                    generated_at: row.get(13)?,
                    expires_at: row.get(14)?,
                })
            })
            .optional()
            .map_err(map_sql)?;
        Ok(draft)
    }

    /// Mark a draft's status, for approve, reject or supersede.
    pub fn set_draft_status(&self, id: &str, status: &str) -> Result<()> {
        let conn = self.db.connection();
        conn.execute(
            "UPDATE drafts SET status = ?2 WHERE id = ?1",
            rusqlite::params![id, status],
        )
        .map_err(map_sql)?;
        Ok(())
    }
}

#[cfg(test)]
mod draft_tests {
    use super::*;

    fn draft(id: &str, reply_to_seq: i64) -> DraftRecord {
        DraftRecord {
            id: id.to_owned(),
            account_id: "acc-1".to_owned(),
            reply_to_seq,
            thread_id: "thread-1".to_owned(),
            status: "pending_approval".to_owned(),
            reply_kind: "text".to_owned(),
            body: "السعر ٤٧٠٠٠ جنيه".to_owned(),
            model_id: "qwen2.5-7b-instruct-q4_k_m".to_owned(),
            model_sha256: "a".repeat(64),
            vision_model: String::new(),
            prompt_version: "draft-v1".to_owned(),
            kb_version: "3f2a1c9d0e11".to_owned(),
            used_rows: "K-100 كنبة ثلاثية".to_owned(),
            generated_at: "2026-12-24T00:00:00Z".to_owned(),
            expires_at: "2026-12-24T00:15:00Z".to_owned(),
        }
    }

    fn store() -> Store {
        let dir = std::env::temp_dir().join(format!(
            "drafts-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Store::open(dir.join("inbox.sqlite")).unwrap()
    }

    #[test]
    fn a_draft_round_trips_with_its_provenance() {
        let store = store();
        store.save_draft(&draft("d-1", 7)).unwrap();
        let found = store.pending_draft("thread-1").unwrap().expect("stored");
        assert_eq!(found.id, "d-1");
        assert_eq!(found.kb_version, "3f2a1c9d0e11");
        assert_eq!(found.used_rows, "K-100 كنبة ثلاثية");
        assert_eq!(found.model_id, "qwen2.5-7b-instruct-q4_k_m");
    }

    #[test]
    fn a_second_draft_supersedes_the_first() {
        let store = store();
        store.save_draft(&draft("d-1", 7)).unwrap();
        store.save_draft(&draft("d-2", 7)).unwrap();
        let pending = store
            .pending_draft("thread-1")
            .unwrap()
            .expect("one pending");
        assert_eq!(pending.id, "d-2");
    }

    #[test]
    fn a_rejected_draft_is_no_longer_pending() {
        let store = store();
        store.save_draft(&draft("d-1", 7)).unwrap();
        store.set_draft_status("d-1", "rejected").unwrap();
        assert!(store.pending_draft("thread-1").unwrap().is_none());
    }

    #[test]
    fn a_draft_this_device_already_sent_is_not_made_pending_again_by_a_pull() {
        let store = store();
        store.save_draft(&draft("d-1", 7)).unwrap();
        store.set_draft_status("d-1", "sent").unwrap();

        // The next sync pulls the same draft, still pending on the relay, and saves it again.
        store.save_draft(&draft("d-1", 7)).unwrap();

        assert!(
            store.pending_draft("thread-1").unwrap().is_none(),
            "a sent draft must not come back as pending"
        );
    }
}
