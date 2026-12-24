//! The thread model.
//!
//! [`Inbox`] is pure state plus `apply`: give it normalized events and it keeps threads
//! ordered, counts unread messages, and ignores duplicates. It has no database and no
//! clock of its own, which is what makes it testable and what lets the Android bridge and
//! the relay share the same rules.

use std::collections::{HashSet, VecDeque};
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::channel::WebhookEvent;
use crate::domain::{AccountRef, AttachmentKind, Direction, Message, MessageKind};
use crate::ids::{AccountId, MessageId, ThreadId};

/// How many message ids the inbox remembers for duplicate suppression.
const MAX_TRACKED_IDS: usize = 4096;

/// The row the inbox list shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadSummary {
    /// Stable thread id.
    pub id: ThreadId,
    /// Which account it belongs to.
    pub account: AccountRef,
    /// The other side of the conversation.
    pub peer_id: String,
    /// Display name, when known.
    pub peer_name: Option<String>,
    /// Time of the newest message.
    pub last_message_at: DateTime<Utc>,
    /// Text of the newest message, or a placeholder for media.
    pub last_text: Option<String>,
    /// Direction of the newest message.
    pub last_direction: Option<Direction>,
    /// Unread inbound messages.
    pub unread: u32,
    /// Pinned to the top by the user.
    pub pinned: bool,
    /// Hidden from the main list by the user.
    pub archived: bool,
}

impl ThreadSummary {
    /// A summary for a thread that has no messages yet.
    pub fn new(account: AccountRef, peer_id: impl Into<String>, at: DateTime<Utc>) -> Self {
        let peer_id = peer_id.into();
        let id = ThreadId::for_account_peer(&account, &peer_id);
        Self {
            id,
            account,
            peer_id,
            peer_name: None,
            last_message_at: at,
            last_text: None,
            last_direction: None,
            unread: 0,
            pinned: false,
            archived: false,
        }
    }
}

/// One thread: its summary plus the messages loaded for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    /// The list row.
    pub summary: ThreadSummary,
    /// Loaded messages, oldest first.
    pub messages: Vec<Message>,
}

impl Thread {
    /// An empty thread.
    pub fn new(summary: ThreadSummary) -> Self {
        Self {
            summary,
            messages: Vec::new(),
        }
    }

    /// Add a message. Returns `false` when the message is already in the thread.
    pub fn push(&mut self, message: Message) -> bool {
        let duplicate = self.messages.iter().any(|existing| {
            existing.id == message.id
                || (!message.provider_id.is_empty() && existing.provider_id == message.provider_id)
        });
        if duplicate {
            return false;
        }
        let position = self
            .messages
            .iter()
            .position(|existing| existing.sent_at > message.sent_at)
            .unwrap_or(self.messages.len());
        self.messages.insert(position, message);
        true
    }

    /// Look a message up by its provider id.
    pub fn by_provider_id(&self, provider_id: &str) -> Option<&Message> {
        self.messages
            .iter()
            .find(|message| message.provider_id == provider_id)
    }

    /// Number of messages held in memory for this thread.
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// True when no messages are loaded.
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

/// The whole inbox: threads, ordering, unread counts and duplicate suppression.
#[derive(Clone, Default)]
pub struct Inbox {
    threads: Vec<Thread>,
    seen: HashSet<MessageId>,
    seen_order: VecDeque<MessageId>,
}

impl fmt::Debug for Inbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inbox")
            .field("threads", &self.threads.len())
            .field("tracked_ids", &self.seen.len())
            .finish()
    }
}

impl Inbox {
    /// An empty inbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a view from stored thread summaries, for the first paint of the inbox list.
    pub fn from_summaries<I>(summaries: I) -> Self
    where
        I: IntoIterator<Item = ThreadSummary>,
    {
        let mut inbox = Self {
            threads: summaries.into_iter().map(Thread::new).collect(),
            ..Self::default()
        };
        inbox.sort();
        inbox
    }

    /// Apply one event. Returns whether anything changed.
    ///
    /// Status callbacks and reactions do not change thread ordering, so they return
    /// `false` here; the storage layer keeps them against the message they belong to.
    pub fn apply(&mut self, event: &WebhookEvent) -> bool {
        match event {
            WebhookEvent::Message(message) => self.apply_message(message),
            WebhookEvent::Status(_) | WebhookEvent::Reaction(_) | WebhookEvent::Unknown { .. } => {
                false
            }
        }
    }

    /// Apply a message. Returns `false` for a duplicate.
    pub fn apply_message(&mut self, message: &Message) -> bool {
        if !self.remember(&message.id) {
            return false;
        }

        let thread_id = message.thread_id();
        let index = match self.threads.iter().position(|t| t.summary.id == thread_id) {
            Some(index) => index,
            None => {
                let summary = ThreadSummary::new(
                    message.account.clone(),
                    message.peer_id.clone(),
                    message.sent_at,
                );
                self.threads.push(Thread::new(summary));
                self.threads.len() - 1
            }
        };

        let thread = &mut self.threads[index];
        if !thread.push(message.clone()) {
            return false;
        }

        if message.sent_at >= thread.summary.last_message_at {
            thread.summary.last_message_at = message.sent_at;
            thread.summary.last_text = preview(message);
            thread.summary.last_direction = Some(message.direction);
        }
        if let Some(name) = &message.peer_name {
            thread.summary.peer_name = Some(name.clone());
        }
        if message.direction == Direction::Inbound {
            thread.summary.unread = thread.summary.unread.saturating_add(1);
        }

        self.sort();
        true
    }

    /// Threads, pinned first then newest first.
    pub fn threads(&self) -> &[Thread] {
        &self.threads
    }

    /// The thread summaries without their messages.
    pub fn summaries(&self) -> Vec<ThreadSummary> {
        self.threads
            .iter()
            .map(|thread| thread.summary.clone())
            .collect()
    }

    /// One thread by id.
    pub fn thread(&self, id: &ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|thread| &thread.summary.id == id)
    }

    /// Threads that belong to one account.
    pub fn threads_for_account(&self, account: &AccountId) -> Vec<&Thread> {
        self.threads
            .iter()
            .filter(|thread| &thread.summary.account.account_id == account)
            .collect()
    }

    /// Clear the unread count on one thread. Returns whether the thread exists.
    pub fn mark_read(&mut self, id: &ThreadId) -> bool {
        match self
            .threads
            .iter_mut()
            .find(|thread| &thread.summary.id == id)
        {
            Some(thread) => {
                thread.summary.unread = 0;
                true
            }
            None => false,
        }
    }

    /// Pin or unpin a thread.
    pub fn set_pinned(&mut self, id: &ThreadId, pinned: bool) -> bool {
        let mut found = false;
        for thread in self.threads.iter_mut() {
            if &thread.summary.id == id {
                thread.summary.pinned = pinned;
                found = true;
            }
        }
        if found {
            self.sort();
        }
        found
    }

    /// Archive or unarchive a thread.
    pub fn set_archived(&mut self, id: &ThreadId, archived: bool) -> bool {
        match self
            .threads
            .iter_mut()
            .find(|thread| &thread.summary.id == id)
        {
            Some(thread) => {
                thread.summary.archived = archived;
                true
            }
            None => false,
        }
    }

    /// Total unread across every thread.
    pub fn total_unread(&self) -> u32 {
        self.threads
            .iter()
            .map(|thread| thread.summary.unread)
            .fold(0u32, u32::saturating_add)
    }

    fn sort(&mut self) {
        self.threads.sort_by(|left, right| {
            right
                .summary
                .pinned
                .cmp(&left.summary.pinned)
                .then_with(|| {
                    right
                        .summary
                        .last_message_at
                        .cmp(&left.summary.last_message_at)
                })
                .then_with(|| left.summary.id.cmp(&right.summary.id))
        });
    }

    fn remember(&mut self, id: &MessageId) -> bool {
        if !self.seen.insert(id.clone()) {
            return false;
        }
        self.seen_order.push_back(id.clone());
        while self.seen_order.len() > MAX_TRACKED_IDS {
            if let Some(oldest) = self.seen_order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
        true
    }
}

fn preview(message: &Message) -> Option<String> {
    match (&message.text, message.kind) {
        (Some(text), _) => Some(text.chars().take(160).collect()),
        (None, MessageKind::Media) => {
            if message
                .attachments
                .iter()
                .any(|a| a.kind == AttachmentKind::Sticker)
            {
                Some("[sticker]".to_owned())
            } else {
                Some("[media]".to_owned())
            }
        }
        (None, MessageKind::Reaction) => Some("reacted to a message".to_owned()),
        (None, MessageKind::System) => Some("[system]".to_owned()),
        (None, _) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Attachment, AttachmentKind, ChannelId};
    use crate::ids::ConversationId;
    use chrono::TimeZone;

    fn account() -> AccountRef {
        AccountRef::new(ChannelId::Telegram, AccountId::new("acc"), "bot")
    }

    fn at(second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, second).unwrap()
    }

    fn inbound(peer: &str, text: &str, second: u32) -> Message {
        Message::inbound(account(), ConversationId::new(peer), peer)
            .with_text(text)
            .at(at(second))
    }

    #[test]
    fn view_can_be_built_from_stored_summaries() {
        let older = ThreadSummary::new(account(), "1", at(1));
        let newer = ThreadSummary::new(account(), "2", at(5));
        let inbox = Inbox::from_summaries(vec![older, newer]);
        assert_eq!(inbox.threads().len(), 2);
        assert_eq!(inbox.threads()[0].summary.peer_id, "2");
    }

    #[test]
    fn inbound_message_creates_thread_and_counts_unread() {
        let mut inbox = Inbox::new();
        assert!(inbox.apply(&WebhookEvent::Message(inbound("1", "hi", 1))));
        assert_eq!(inbox.threads().len(), 1);
        assert_eq!(inbox.total_unread(), 1);
        assert_eq!(inbox.threads()[0].summary.last_text.as_deref(), Some("hi"));
        assert_eq!(inbox.threads()[0].len(), 1);
    }

    #[test]
    fn duplicates_are_ignored() {
        let mut inbox = Inbox::new();
        let message = inbound("1", "hi", 1);
        assert!(inbox.apply(&WebhookEvent::Message(message.clone())));
        assert!(!inbox.apply(&WebhookEvent::Message(message)));
        assert_eq!(inbox.total_unread(), 1);
        assert_eq!(inbox.threads()[0].len(), 1);
    }

    #[test]
    fn outbound_messages_do_not_count_as_unread() {
        let mut inbox = Inbox::new();
        let reply = Message::outbound(account(), ConversationId::new("1"), "1")
            .with_text("hello back")
            .at(at(2));
        assert!(inbox.apply(&WebhookEvent::Message(reply)));
        assert_eq!(inbox.total_unread(), 0);
        assert_eq!(
            inbox.threads()[0].summary.last_direction,
            Some(Direction::Outbound)
        );
    }

    #[test]
    fn threads_sort_by_newest_then_pinned() {
        let mut inbox = Inbox::new();
        inbox.apply(&WebhookEvent::Message(inbound("1", "first", 1)));
        inbox.apply(&WebhookEvent::Message(inbound("2", "second", 2)));
        assert_eq!(inbox.threads()[0].summary.peer_id, "2");

        let oldest = inbox.threads()[1].summary.id.clone();
        assert!(inbox.set_pinned(&oldest, true));
        assert_eq!(inbox.threads()[0].summary.id, oldest);
    }

    #[test]
    fn mark_read_clears_only_one_thread() {
        let mut inbox = Inbox::new();
        inbox.apply(&WebhookEvent::Message(inbound("1", "a", 1)));
        inbox.apply(&WebhookEvent::Message(inbound("2", "b", 2)));
        let id = inbox.threads()[0].summary.id.clone();
        assert!(inbox.mark_read(&id));
        assert_eq!(inbox.total_unread(), 1);
        assert!(!inbox.mark_read(&ThreadId::new("nope")));
    }

    #[test]
    fn media_without_text_gets_a_placeholder() {
        let mut inbox = Inbox::new();
        let media = Message::inbound(account(), ConversationId::new("1"), "1")
            .with_attachment(Attachment::new(AttachmentKind::Image))
            .at(at(1));
        inbox.apply(&WebhookEvent::Message(media));
        assert_eq!(
            inbox.threads()[0].summary.last_text.as_deref(),
            Some("[media]")
        );
        assert_eq!(inbox.threads()[0].messages[0].kind, MessageKind::Media);
    }

    #[test]
    fn threads_for_account_filters() {
        let mut inbox = Inbox::new();
        inbox.apply(&WebhookEvent::Message(inbound("1", "a", 1)));
        let other = Message::inbound(
            AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc2"), "999"),
            ConversationId::new("5"),
            "5",
        )
        .with_text("b")
        .at(at(2));
        inbox.apply(&WebhookEvent::Message(other));

        assert_eq!(inbox.threads_for_account(&AccountId::new("acc")).len(), 1);
        assert_eq!(inbox.threads_for_account(&AccountId::new("acc2")).len(), 1);
        assert_eq!(inbox.threads_for_account(&AccountId::new("nope")).len(), 0);
    }
}
