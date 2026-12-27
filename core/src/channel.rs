//! The [`Channel`] trait and the types that cross it.
//!
//! A channel adapter is a struct that implements this trait. It receives a
//! [`WebhookRequest`] from the relay or the app, turns it into [`WebhookEvent`]s, and can
//! send an outbound message. It never touches the database, the crypto layer or the UI.

use std::collections::BTreeMap;
use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::domain::{
    AccountRef, Attachment, ChannelId, DeliveryStatus, Message, Reaction, StatusUpdate,
};
use crate::error::{Error, Result};
use crate::ids::ConversationId;

/// One inbound HTTP request, provider agnostic.
///
/// The relay builds this from a Cloudflare `Request`, the app builds it from its local
/// HTTP server or from a test fixture. Header keys are stored lowercase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebhookRequest {
    /// HTTP method, uppercase.
    pub method: String,
    /// Path only, without the query string.
    pub path: String,
    /// Headers, keys lowercase.
    pub headers: BTreeMap<String, String>,
    /// Query parameters.
    pub query: BTreeMap<String, String>,
    /// Raw body bytes, exactly as received. Signatures cover these bytes.
    pub body: Vec<u8>,
}

impl WebhookRequest {
    /// Start a request with a method and path.
    pub fn new(method: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            method: method.into().to_ascii_uppercase(),
            path: path.into(),
            headers: BTreeMap::new(),
            query: BTreeMap::new(),
            body: Vec::new(),
        }
    }

    /// Add a header. The name is lowercased.
    pub fn with_header(mut self, name: impl AsRef<str>, value: impl Into<String>) -> Self {
        self.headers
            .insert(name.as_ref().to_ascii_lowercase(), value.into());
        self
    }

    /// Add a query parameter.
    pub fn with_query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.insert(name.into(), value.into());
        self
    }

    /// Set the raw body.
    pub fn with_body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Read a header by name, case insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// Read a query parameter.
    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }

    /// Parse the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(Error::from)
    }
}

/// What a channel wants done with a webhook request.
#[derive(Clone, Debug, PartialEq)]
pub enum WebhookOutcome {
    /// Reply 200 with this exact body, as text/plain. Meta's `hub.challenge` handshake
    /// works this way.
    Challenge(String),
    /// Normalized events, ready to be stored and pushed to devices.
    Events(Vec<WebhookEvent>),
    /// Nothing to do, with a reason for the log. Providers send plenty of these.
    Ignored {
        /// Why the request was ignored.
        reason: String,
    },
}

/// One normalized thing that happened on a channel.
///
/// Serialized as an adjacently tagged enum, `{"kind": "message", "event": { ... }}`, which is the
/// exact JSON the relay seals into a stored message. The Worker builds the same shape by hand in
/// `relay/src/events.ts`; both sides have a test over it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "event", rename_all = "snake_case")]
pub enum WebhookEvent {
    /// A message arrived, or the provider echoed one we sent.
    Message(Message),
    /// Delivery state changed for an outbound message.
    Status(StatusUpdate),
    /// A reaction was added or removed.
    Reaction(Reaction),
    /// A provider event this build does not model. Kept so the log shows it happened.
    Unknown {
        /// The provider's own id for the account, when it was readable.
        account_external_id: Option<String>,
        /// The provider's event name.
        kind: String,
    },
}

impl WebhookEvent {
    /// The account this event belongs to, when the adapter could work it out.
    pub fn account(&self) -> Option<&AccountRef> {
        match self {
            WebhookEvent::Message(message) => Some(&message.account),
            WebhookEvent::Status(status) => Some(&status.account),
            WebhookEvent::Reaction(reaction) => Some(&reaction.account),
            WebhookEvent::Unknown { .. } => None,
        }
    }
}

/// What a channel can do. The UI reads this to decide which buttons to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelCapabilities {
    /// The channel delivers messages by webhook.
    pub supports_webhooks: bool,
    /// The channel can send messages from this app.
    pub supports_outbound: bool,
    /// The channel carries attachments.
    pub supports_media: bool,
    /// The channel reports read receipts.
    pub supports_read_receipts: bool,
    /// The channel can send a reaction to a message. TikTok cannot: its outbound
    /// message types have no reaction, so the picker must not offer one there.
    pub supports_reactions: bool,
    /// The emoji the picker offers for this channel. Empty when it cannot react.
    /// For the Meta channels the provider accepts any emoji and this is the app's
    /// offer; for Telegram it is the set the provider accepts.
    pub reaction_emoji: &'static [&'static str],
    /// How many accounts one user may add. `None` means the app sets no limit; the
    /// provider still might.
    pub max_accounts: Option<u32>,
    /// Longest text body the provider accepts, in characters.
    pub max_text_chars: Option<usize>,
    /// A provider imposed outbound budget, when there is one.
    pub outbound_window: Option<OutboundWindow>,
    /// The provider requires an app review or an access request before this works.
    pub requires_app_review: bool,
    /// One line the setup screen shows.
    pub notes: &'static str,
}

/// A provider imposed cap on outbound messages inside a rolling window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutboundWindow {
    /// Messages allowed per window.
    pub max_messages: u32,
    /// Window length in hours.
    pub window_hours: u32,
}

/// What to send.
#[derive(Clone, Debug, PartialEq)]
pub struct SendRequest {
    /// Which account sends it.
    pub account: AccountRef,
    /// The provider conversation.
    pub conversation_id: ConversationId,
    /// The recipient as the provider names it.
    pub peer_id: String,
    /// The body.
    pub body: OutboundBody,
    /// A caller supplied reference echoed back for matching.
    pub client_ref: Option<String>,
}

/// The body of an outbound message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum OutboundBody {
    /// Plain text.
    Text(String),
    /// One attachment with an optional caption.
    Media {
        /// The attachment to send.
        attachment: Attachment,
        /// Caption shown under it.
        caption: Option<String>,
    },
}

impl OutboundBody {
    /// The text of this body, or the caption for media.
    pub fn text(&self) -> Option<&str> {
        match self {
            OutboundBody::Text(text) => Some(text),
            OutboundBody::Media { caption, .. } => caption.as_deref(),
        }
    }
}

/// What the provider said after accepting a send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendReceipt {
    /// The provider's id for the sent message.
    pub provider_message_id: String,
    /// When the provider accepted it.
    pub sent_at: DateTime<Utc>,
    /// The state right after the call, usually [`DeliveryStatus::Sent`].
    pub status: DeliveryStatus,
}

/// A messaging network adapter.
///
/// Implementations are cheap to build and shared behind an `Arc`; every method takes
/// `&self`. Anything with state, such as a token cache, needs interior mutability.
/// One reaction to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionRequest {
    /// Which account sends it.
    pub account: AccountRef,
    /// The conversation the message is in.
    pub conversation_id: ConversationId,
    /// The recipient as the provider names it, where the provider needs it.
    pub peer_id: String,
    /// The provider's id for the message being reacted to.
    pub provider_message_id: String,
    /// The emoji, or `None` to take the reaction away.
    pub emoji: Option<String>,
}

/// What came back from a reaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionReceipt {
    /// When the provider accepted it.
    pub sent_at: DateTime<Utc>,
}

/// Where a provider keeps the bytes of one attachment.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaLocation {
    /// The URL the bytes are served from.
    pub url: String,
    /// A bearer token, when the URL needs one rather than carrying it.
    pub bearer: Option<String>,
}

#[async_trait]
pub trait Channel: Send + Sync + fmt::Debug {
    /// Which channel this adapter speaks for.
    fn id(&self) -> ChannelId;

    /// What it can do.
    fn capabilities(&self) -> ChannelCapabilities;

    /// Check the request and turn it into events.
    ///
    /// Implementations must verify the signature or secret token before parsing the body,
    /// and must return [`Error::SignatureMismatch`] when it does not check out.
    fn verify_webhook(&self, request: &WebhookRequest) -> Result<WebhookOutcome>;

    /// Send one message.
    async fn send(&self, request: SendRequest) -> Result<SendReceipt>;

    /// React to a message, where the provider allows it.
    ///
    /// `request.emoji` of `None` takes the reaction away. A channel that cannot send
    /// reactions says so with [`Error::Unsupported`] rather than pretending to.
    async fn send_reaction(&self, request: ReactionRequest) -> Result<ReactionReceipt> {
        let _ = request;
        Err(Error::Unsupported(format!(
            "{} cannot send reactions in this build",
            self.id()
        )))
    }

    /// Mark a message as read, where the provider supports it.
    /// Where an attachment's bytes can be fetched from, and with what credential.
    ///
    /// A provider that serves media as a file rather than inline names a file id in the message and
    /// needs a second call to turn it into a URL. The default refuses: a channel that cannot fetch
    /// media says so instead of returning an empty picture.
    async fn locate_media(
        &self,
        _account: &AccountRef,
        _provider_id: &str,
    ) -> Result<MediaLocation> {
        Err(Error::Auth("this channel cannot fetch media".to_owned()))
    }

    async fn mark_read(&self, account: &AccountRef, provider_message_id: &str) -> Result<()> {
        let _ = (account, provider_message_id);
        Err(Error::Unsupported(format!(
            "{} has no read receipts in this build",
            self.id()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_case_insensitive() {
        let request = WebhookRequest::new("post", "/v1/webhooks/whatsapp")
            .with_header("X-Hub-Signature-256", "sha256=abc")
            .with_query("hub.mode", "subscribe")
            .with_body(br#"{"ok":true}"#.to_vec());

        assert_eq!(request.method, "POST");
        assert_eq!(request.header("x-hub-signature-256"), Some("sha256=abc"));
        assert_eq!(request.query_param("hub.mode"), Some("subscribe"));
        assert_eq!(request.json::<serde_json::Value>().unwrap()["ok"], true);
    }

    #[test]
    fn unknown_events_carry_no_account() {
        let event = WebhookEvent::Unknown {
            account_external_id: Some("123".to_owned()),
            kind: "message_edited".to_owned(),
        };
        assert!(event.account().is_none());
    }
}
