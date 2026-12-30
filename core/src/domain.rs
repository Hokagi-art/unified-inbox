//! Normalized domain types.
//!
//! Every channel adapter converts its provider payload into these types, and everything
//! downstream (inbox, storage, crypto, relay, UI) only ever sees these types.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::ids::{AccountId, ConversationId, MessageId, ThreadId};

/// The messaging networks this project supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ChannelId {
    /// WhatsApp Cloud API.
    #[serde(rename = "whatsapp")]
    WhatsApp,
    /// Facebook Messenger, Page conversations.
    #[serde(rename = "messenger")]
    Messenger,
    /// Instagram professional account messaging.
    #[serde(rename = "instagram")]
    Instagram,
    /// TikTok Business Messaging.
    #[serde(rename = "tiktok")]
    TikTok,
    /// Telegram, through the Bot API or TDLib.
    #[serde(rename = "telegram")]
    Telegram,
}

impl ChannelId {
    /// Every channel, in the order the app shows them.
    pub const ALL: [ChannelId; 5] = [
        ChannelId::WhatsApp,
        ChannelId::Messenger,
        ChannelId::Instagram,
        ChannelId::TikTok,
        ChannelId::Telegram,
    ];

    /// Stable lowercase name, used in URLs, database rows and JSON.
    pub fn as_str(&self) -> &'static str {
        match self {
            ChannelId::WhatsApp => "whatsapp",
            ChannelId::Messenger => "messenger",
            ChannelId::Instagram => "instagram",
            ChannelId::TikTok => "tiktok",
            ChannelId::Telegram => "telegram",
        }
    }

    /// Human readable name.
    pub fn display_name(&self) -> &'static str {
        match self {
            ChannelId::WhatsApp => "WhatsApp",
            ChannelId::Messenger => "Messenger",
            ChannelId::Instagram => "Instagram",
            ChannelId::TikTok => "TikTok",
            ChannelId::Telegram => "Telegram",
        }
    }
}

impl fmt::Display for ChannelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ChannelId {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "whatsapp" => Ok(ChannelId::WhatsApp),
            "messenger" => Ok(ChannelId::Messenger),
            "instagram" => Ok(ChannelId::Instagram),
            "tiktok" => Ok(ChannelId::TikTok),
            "telegram" => Ok(ChannelId::Telegram),
            other => Err(Error::InvalidPayload(format!("unknown channel: {other}"))),
        }
    }
}

/// One configured account: the channel, the app's own id for it, and the provider's id.
///
/// `external_id` is what the provider uses: the WhatsApp phone number id, the Page id, the
/// Instagram user id, the TikTok business account id, or the Telegram bot user id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AccountRef {
    /// Which network this account belongs to.
    pub channel: ChannelId,
    /// The app's own identifier for the account.
    pub account_id: AccountId,
    /// The identifier the provider uses.
    pub external_id: String,
}

impl AccountRef {
    /// Build an account reference.
    pub fn new(channel: ChannelId, account_id: AccountId, external_id: impl Into<String>) -> Self {
        Self {
            channel,
            account_id,
            external_id: external_id.into(),
        }
    }
}

impl fmt::Display for AccountRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.channel, self.account_id)
    }
}

/// Which way a message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// The peer wrote to us.
    Inbound,
    /// We wrote to the peer.
    Outbound,
}

/// Coarse message kind. The precise provider type is kept in `Message::raw`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// Plain text, including captions.
    Text,
    /// One or more attachments.
    Media,
    /// A reaction to an earlier message.
    Reaction,
    /// A provider notice, such as a number change or a group event.
    System,
    /// A provider type this build does not model yet.
    Unsupported,
}

/// Attachment family, normalized across providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    /// Still image.
    Image,
    /// Video file.
    Video,
    /// Music or other audio file.
    Audio,
    /// Voice note.
    Voice,
    /// Document or archive.
    Document,
    /// Sticker or animated sticker.
    Sticker,
    /// Shared location.
    Location,
    /// Shared contact card.
    Contact,
    /// Anything else.
    Unknown,
}

/// One attachment on a message.
///
/// Media is referenced by provider id or URL, never embedded in the message row: provider
/// media URLs expire, so the device downloads and keeps the bytes itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Attachment family.
    pub kind: AttachmentKind,
    /// MIME type when the provider reports one.
    pub mime_type: Option<String>,
    /// File name when the provider reports one.
    pub file_name: Option<String>,
    /// Size in bytes when the provider reports one.
    pub size_bytes: Option<u64>,
    /// Provider-side media id, used to fetch the bytes.
    pub provider_id: Option<String>,
    /// A smaller version of the same media, when the provider offers one.
    ///
    /// Telegram sends every size of a photo as its own file id, and the app used to keep only the
    /// largest. This is the id of a size worth showing while the full one downloads: the picture is
    /// on screen in a fraction of the time, at a lower resolution, and is replaced when the full
    /// size lands. Absent for every other provider and for messages stored before this existed.
    #[serde(default)]
    pub preview_provider_id: Option<String>,
    /// Provider-side URL, when there is one and it is fetchable.
    pub url: Option<String>,
}

impl Attachment {
    /// An attachment of the given kind with everything else unset.
    pub fn new(kind: AttachmentKind) -> Self {
        Self {
            kind,
            mime_type: None,
            file_name: None,
            size_bytes: None,
            provider_id: None,
            preview_provider_id: None,
            url: None,
        }
    }

    /// Set the MIME type.
    pub fn with_mime_type(mut self, mime: impl Into<String>) -> Self {
        self.mime_type = Some(mime.into());
        self
    }

    /// Set the provider media id.
    pub fn with_provider_id(mut self, id: impl Into<String>) -> Self {
        self.provider_id = Some(id.into());
        self
    }

    /// Set the fetch URL.
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Set the file name.
    pub fn with_file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    /// Set the size in bytes.
    pub fn with_size(mut self, size: u64) -> Self {
        self.size_bytes = Some(size);
        self
    }
}

/// Delivery state reported by the provider for one outbound message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// Accepted locally, not yet handed to the provider.
    Queued,
    /// The provider accepted it.
    Sent,
    /// The provider reports it delivered.
    Delivered,
    /// The provider reports it read.
    Read,
    /// The provider reports it failed.
    Failed,
}

/// One message, normalized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Local identifier.
    pub id: MessageId,
    /// The provider's identifier for this message, when it has one.
    pub provider_id: String,
    /// Which account it belongs to.
    pub account: AccountRef,
    /// The provider conversation it belongs to.
    pub conversation_id: ConversationId,
    /// The other side of the conversation.
    pub peer_id: String,
    /// Display name of the other side, when the provider sends one.
    pub peer_name: Option<String>,
    /// Direction.
    pub direction: Direction,
    /// Coarse kind.
    pub kind: MessageKind,
    /// Text body or caption.
    pub text: Option<String>,
    /// Attachments.
    pub attachments: Vec<Attachment>,
    /// When the provider says it was sent.
    pub sent_at: DateTime<Utc>,
    /// Delivery state for outbound messages.
    pub status: Option<DeliveryStatus>,
    /// The provider payload as received, kept for debugging and for fields this build
    /// does not model. Stored encrypted like the rest of the message.
    pub raw: Option<serde_json::Value>,
}

impl Message {
    fn blank(
        account: AccountRef,
        conversation_id: ConversationId,
        peer_id: String,
        direction: Direction,
    ) -> Self {
        Self {
            id: MessageId::random(),
            provider_id: String::new(),
            account,
            conversation_id,
            peer_id,
            peer_name: None,
            direction,
            kind: MessageKind::Text,
            text: None,
            attachments: Vec::new(),
            sent_at: Utc::now(),
            status: None,
            raw: None,
        }
    }

    /// Start an inbound message from `peer_id`.
    pub fn inbound(
        account: AccountRef,
        conversation_id: ConversationId,
        peer_id: impl Into<String>,
    ) -> Self {
        Self::blank(account, conversation_id, peer_id.into(), Direction::Inbound)
    }

    /// Start an outbound message to `peer_id`.
    pub fn outbound(
        account: AccountRef,
        conversation_id: ConversationId,
        peer_id: impl Into<String>,
    ) -> Self {
        Self::blank(
            account,
            conversation_id,
            peer_id.into(),
            Direction::Outbound,
        )
        .with_status(DeliveryStatus::Queued)
    }

    /// Set the provider message id.
    pub fn with_provider_id(mut self, provider_id: impl Into<String>) -> Self {
        self.provider_id = provider_id.into();
        self
    }

    /// Set the text body and mark the message as text.
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self.kind = MessageKind::Text;
        self
    }

    /// Add an attachment, marking the message as media.
    pub fn with_attachment(mut self, attachment: Attachment) -> Self {
        self.kind = MessageKind::Media;
        self.attachments.push(attachment);
        self
    }

    /// Set the peer display name.
    pub fn with_peer_name(mut self, name: impl Into<String>) -> Self {
        self.peer_name = Some(name.into());
        self
    }

    /// Set the send time.
    pub fn at(mut self, sent_at: DateTime<Utc>) -> Self {
        self.sent_at = sent_at;
        self
    }

    /// Set the delivery state.
    pub fn with_status(mut self, status: DeliveryStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// Set the coarse kind explicitly, for provider types with no body.
    pub fn with_kind(mut self, kind: MessageKind) -> Self {
        self.kind = kind;
        self
    }

    /// Keep the raw provider payload.
    pub fn with_raw(mut self, raw: serde_json::Value) -> Self {
        self.raw = Some(raw);
        self
    }

    /// The thread this message belongs to.
    pub fn thread_id(&self) -> ThreadId {
        ThreadId::for_account_peer(&self.account, &self.peer_id)
    }
}

/// A provider status callback for an outbound message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusUpdate {
    /// Which account.
    pub account: AccountRef,
    /// The provider message id the update refers to.
    pub provider_message_id: String,
    /// The new state.
    pub status: DeliveryStatus,
    /// When the provider says it happened.
    pub at: DateTime<Utc>,
    /// Provider error text when the message failed.
    pub error: Option<String>,
}

/// A reaction to an earlier message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    /// Which account.
    pub account: AccountRef,
    /// The conversation it happened in.
    pub conversation_id: ConversationId,
    /// The provider message id that was reacted to.
    pub provider_message_id: String,
    /// The emoji, or `None` when the reaction was removed.
    pub emoji: Option<String>,
    /// True when the reaction was taken away.
    pub removed: bool,
    /// When it happened.
    pub at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountRef {
        AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), "1234")
    }

    #[test]
    fn channel_ids_round_trip_through_strings_and_json() {
        for channel in ChannelId::ALL {
            assert_eq!(channel.as_str().parse::<ChannelId>().unwrap(), channel);
            let json = serde_json::to_string(&channel).unwrap();
            assert_eq!(json, format!("\"{}\"", channel.as_str()));
            let back: ChannelId = serde_json::from_str(&json).unwrap();
            assert_eq!(back, channel);
        }
        assert!("signal".parse::<ChannelId>().is_err());
    }

    #[test]
    fn message_builder_sets_kind_and_thread() {
        let message = Message::inbound(account(), ConversationId::new("c1"), "201000000000")
            .with_text("hello")
            .with_provider_id("wamid.1");
        assert_eq!(message.kind, MessageKind::Text);
        assert_eq!(message.direction, Direction::Inbound);
        assert_eq!(
            message.thread_id(),
            ThreadId::for_account_peer(&account(), "201000000000")
        );

        let with_media = Message::inbound(account(), ConversationId::new("c1"), "201000000000")
            .with_attachment(Attachment::new(AttachmentKind::Image).with_mime_type("image/jpeg"));
        assert_eq!(with_media.kind, MessageKind::Media);
        assert_eq!(with_media.attachments.len(), 1);
    }

    #[test]
    fn outbound_messages_start_queued() {
        let message = Message::outbound(account(), ConversationId::new("c1"), "201000000000");
        assert_eq!(message.status, Some(DeliveryStatus::Queued));
    }

    #[test]
    fn messages_serialize_for_storage() {
        let message = Message::inbound(account(), ConversationId::new("c1"), "201000000000")
            .with_text("hi")
            .with_raw(serde_json::json!({"type": "text"}));
        let json = serde_json::to_string(&message).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(message, back);
    }
}
