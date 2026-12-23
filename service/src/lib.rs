//! The send path, in one place.
//!
//! Sending has three parts that must agree: what goes into the outbox, what the channel is asked
//! to do, and what the row says afterwards. They used to live in the app only, where nothing could
//! test them without a phone. They live here so the app and the end-to-end harness run the same
//! code.
//!
//! The rules this module keeps:
//!   - a message is queued before it is sent, so a process that dies mid-send still has it;
//!   - a message that is too long for the channel is refused before it is queued, because queueing
//!     something that can never be sent would keep it in the outbox forever;
//!   - a transient failure leaves the row pending with its attempt count raised, so the next drain
//!     tries again;
//!   - a permanent failure (a refused token, a payload the provider will never accept) sets the row
//!     aside as failed instead of retrying it until the attempt cap;
//!   - nothing here holds the store across an await. The store is a SQLite connection, which is
//!     `Send` but not `Sync`, so a caller that must not block its UI thread queues, sends, then
//!     settles in three separate steps. [`send_text`] and [`drain_pending`] do those three steps
//!     back to back for callers that do not need to split them.

use std::sync::Arc;

use unified_core::channel::{Channel, OutboundBody, SendReceipt, SendRequest};
use unified_core::domain::AccountRef;
use unified_core::{ConversationId, Error, Result, ThreadId};
use unified_storage::Store;

/// How many failed attempts a queued message gets before it is set aside.
pub const MAX_ATTEMPTS: u32 = 8;

/// What a successful send left behind.
#[derive(Clone, Debug)]
pub struct Queued {
    /// The outbox row.
    pub outbox_id: String,
    /// What the provider answered.
    pub receipt: SendReceipt,
}

/// A failure, with whether trying again could ever help.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The error as the provider or the adapter worded it.
    pub message: String,
    /// True when the same request would fail again: a refused token, a payload the provider
    /// rejects, or something this channel cannot do at all.
    pub permanent: bool,
}

impl Failure {
    fn from_error(error: &Error) -> Self {
        Self {
            message: error.to_string(),
            permanent: matches!(
                error,
                Error::Auth(_) | Error::InvalidPayload(_) | Error::Unsupported(_)
            ),
        }
    }
}

/// A message that is queued and ready to go out.
#[derive(Clone, Debug)]
pub struct Prepared {
    /// The outbox row.
    pub outbox_id: String,
    /// The account that sends it.
    pub account: AccountRef,
    /// The thread it belongs to.
    pub thread_id: ThreadId,
    /// The recipient as the provider names it.
    pub peer_id: String,
    /// What is being sent.
    pub body: OutboundBody,
    /// The caller's reference, when it had one.
    pub client_ref: Option<String>,
}

impl Prepared {
    /// The request the channel should send.
    pub fn request(&self) -> SendRequest {
        SendRequest {
            account: self.account.clone(),
            conversation_id: ConversationId::new(self.peer_id.clone()),
            peer_id: self.peer_id.clone(),
            body: self.body.clone(),
            client_ref: Some(self.outbox_id.clone()),
        }
    }
}

/// One row that a drain looked at.
#[derive(Clone, Debug)]
pub struct Drained {
    /// What was being sent.
    pub prepared: Prepared,
    /// The receipt, or why it did not go.
    pub outcome: std::result::Result<SendReceipt, Failure>,
}

/// A row the drain could not even attempt.
#[derive(Clone, Debug)]
pub struct Skipped {
    /// The outbox row.
    pub outbox_id: String,
    /// Why it was left alone.
    pub reason: String,
}

/// What one drain did.
#[derive(Clone, Debug, Default)]
pub struct DrainReport {
    /// Rows that were sent.
    pub sent: Vec<Drained>,
    /// Rows that failed this time.
    pub failed: Vec<Drained>,
    /// Rows that were not attempted.
    pub skipped: Vec<Skipped>,
}

impl DrainReport {
    /// Rows this drain looked at, in the order it looked at them.
    pub fn attempted(&self) -> usize {
        self.sent.len() + self.failed.len()
    }
}

/// Check a message against what the channel accepts, and queue it.
///
/// Nothing is written when the message cannot be sent at all, so a refusal does not leave a row in
/// the outbox that would be retried until the attempt cap.
pub fn queue_text(
    store: &Store,
    channel: &dyn Channel,
    account: &AccountRef,
    thread: &ThreadId,
    peer_id: &str,
    text: &str,
) -> Result<Prepared> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::InvalidPayload("there is nothing to send".to_owned()));
    }
    if let Some(max) = channel.capabilities().max_text_chars {
        let length = text.chars().count();
        if length > max {
            return Err(Error::InvalidPayload(format!(
                "this message is {length} characters and {} accepts at most {max}",
                channel.id()
            )));
        }
    }

    let body = OutboundBody::Text(text.to_owned());
    let body_json = serde_json::to_vec(&body)?;
    let outbox_id = store.enqueue_outbound(account, thread, peer_id, body_json, None)?;
    Ok(Prepared {
        outbox_id,
        account: account.clone(),
        thread_id: thread.clone(),
        peer_id: peer_id.to_owned(),
        body,
        client_ref: None,
    })
}

/// Record how a send ended.
///
/// A transient failure leaves the row pending and counts the attempt. A permanent failure, or the
/// attempt that reaches the cap, sets it aside so nothing tries it again.
pub fn settle(
    store: &Store,
    outbox_id: &str,
    attempts_before: u32,
    outcome: &std::result::Result<SendReceipt, Error>,
) -> Result<Option<Failure>> {
    match outcome {
        Ok(_) => {
            store.mark_outbound_sent(outbox_id)?;
            Ok(None)
        }
        Err(error) => {
            let failure = Failure::from_error(error);
            store.mark_outbound_failed(outbox_id, &failure.message)?;
            if failure.permanent || attempts_before + 1 >= MAX_ATTEMPTS {
                store.abandon_outbound(outbox_id, &failure.message)?;
            }
            Ok(Some(failure))
        }
    }
}

/// Queue a text message and try to send it once.
pub async fn send_text(
    store: &Store,
    channel: &dyn Channel,
    account: &AccountRef,
    thread: &ThreadId,
    peer_id: &str,
    text: &str,
) -> Result<Queued> {
    let prepared = queue_text(store, channel, account, thread, peer_id, text)?;
    let outcome = channel.send(prepared.request()).await;
    let failure = settle(store, &prepared.outbox_id, 0, &outcome)?;
    match outcome {
        Ok(receipt) => Ok(Queued {
            outbox_id: prepared.outbox_id,
            receipt,
        }),
        Err(error) => {
            debug_assert!(failure.is_some());
            Err(error)
        }
    }
}

/// The rows that are ready to be attempted, in the order they were queued.
///
/// Rows that cannot be attempted at all are settled here: an attempt count that has run out, or a
/// stored body this build cannot read. The returned rows are only queued, never sent.
pub fn prepare_pending(store: &Store, limit: usize) -> Result<(Vec<Prepared>, Vec<Skipped>)> {
    let mut prepared = Vec::new();
    let mut skipped = Vec::new();
    for record in store.pending_outbound(limit)? {
        if record.attempts >= MAX_ATTEMPTS {
            store.abandon_outbound(
                &record.id,
                &format!("gave up after {} attempts", record.attempts),
            )?;
            skipped.push(Skipped {
                outbox_id: record.id,
                reason: format!("{} attempts already", record.attempts),
            });
            continue;
        }
        let body: OutboundBody = match serde_json::from_slice(&record.body_json) {
            Ok(body) => body,
            Err(error) => {
                store.abandon_outbound(
                    &record.id,
                    &format!("the queued body is unreadable: {error}"),
                )?;
                skipped.push(Skipped {
                    outbox_id: record.id,
                    reason: "unreadable queued body".to_owned(),
                });
                continue;
            }
        };
        prepared.push(Prepared {
            outbox_id: record.id,
            account: record.account,
            thread_id: record.thread_id,
            peer_id: record.peer_id,
            body,
            client_ref: record.client_ref,
        });
    }
    Ok((prepared, skipped))
}

/// Try to send everything still queued.
///
/// `channel_for` answers which adapter sends for an account; an account with no adapter is skipped
/// and stays queued, which is what a device that paired but never got the provider token looks
/// like.
pub async fn drain_pending(
    store: &Store,
    channel_for: &dyn Fn(&AccountRef) -> Option<Arc<dyn Channel>>,
    limit: usize,
) -> Result<DrainReport> {
    let (prepared, skipped) = prepare_pending(store, limit)?;
    let mut report = DrainReport {
        skipped,
        ..DrainReport::default()
    };
    for row in prepared {
        let Some(channel) = channel_for(&row.account) else {
            report.skipped.push(Skipped {
                outbox_id: row.outbox_id,
                reason: "no adapter for this account on this device".to_owned(),
            });
            continue;
        };
        let attempts_before = store
            .outbound_status(&row.outbox_id)?
            .map(|status| status.1)
            .unwrap_or(0);
        let outcome = channel.send(row.request()).await;
        let failure = settle(store, &row.outbox_id, attempts_before, &outcome)?;
        let drained = Drained {
            prepared: row,
            outcome: match (outcome, failure) {
                (Ok(receipt), _) => Ok(receipt),
                (Err(_), Some(failure)) => Err(failure),
                (Err(error), None) => Err(Failure::from_error(&error)),
            },
        };
        if drained.outcome.is_ok() {
            report.sent.push(drained);
        } else {
            report.failed.push(drained);
        }
    }
    Ok(report)
}
