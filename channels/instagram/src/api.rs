//! Graph API endpoints and request bodies for Instagram messaging.

use std::fmt;

use serde_json::{json, Value};

use unified_core::domain::{Attachment, AttachmentKind};
use unified_core::{Error, Result};

/// Host for every Graph API call.
pub const GRAPH_API_BASE: &str = "https://graph.facebook.com";

/// Graph API version this build pins. Verify against the current changelog before release.
pub const GRAPH_API_VERSION: &str = "v21.0";

/// An Instagram professional account and its credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct InstagramConfig {
    /// Instagram user id of the professional account, which is `entry[].id` in webhooks.
    pub ig_user_id: String,
    /// Access token with `instagram_business_manage_messages`.
    pub access_token: String,
    /// Meta app secret, for webhook signature checks.
    pub app_secret: String,
    /// Webhook handshake token.
    pub verify_token: String,
    /// Graph API version.
    pub graph_version: String,
}

impl InstagramConfig {
    /// Build a config pinned to [`GRAPH_API_VERSION`].
    pub fn new(
        ig_user_id: impl Into<String>,
        access_token: impl Into<String>,
        app_secret: impl Into<String>,
        verify_token: impl Into<String>,
    ) -> Self {
        Self {
            ig_user_id: ig_user_id.into(),
            access_token: access_token.into(),
            app_secret: app_secret.into(),
            verify_token: verify_token.into(),
            graph_version: GRAPH_API_VERSION.to_owned(),
        }
    }

    /// Pin a different Graph API version.
    pub fn with_graph_version(mut self, version: impl Into<String>) -> Self {
        self.graph_version = version.into();
        self
    }

    /// Where messages are posted.
    pub fn messages_url(&self) -> String {
        format!(
            "{GRAPH_API_BASE}/{}/{}/messages",
            self.graph_version, self.ig_user_id
        )
    }

    /// Where an IGSID's public profile lives.
    pub fn profile_url(&self, igsid: &str) -> String {
        format!(
            "{GRAPH_API_BASE}/{}/{igsid}?fields=name,username,profile_pic",
            self.graph_version
        )
    }
}

impl fmt::Debug for InstagramConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstagramConfig")
            .field("ig_user_id", &self.ig_user_id)
            .field("graph_version", &self.graph_version)
            .field("access_token", &"<redacted>")
            .field("app_secret", &"<redacted>")
            .field("verify_token", &"<redacted>")
            .finish()
    }
}

/// Request body for a text message.
///
/// Instagram messaging has no `messaging_type` field; the recipient and message are enough.
pub fn text_payload(igsid: &str, text: &str) -> Value {
    json!({
        "recipient": { "id": igsid },
        "message": { "text": text },
    })
}

/// Request body for a media message.
pub fn media_payload(igsid: &str, attachment: &Attachment, caption: Option<&str>) -> Result<Value> {
    let kind = match attachment.kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Video => "video",
        AttachmentKind::Audio | AttachmentKind::Voice => "audio",
        AttachmentKind::Document => "file",
        other => {
            return Err(Error::Unsupported(format!(
                "Instagram cannot send {other:?} attachments"
            )))
        }
    };
    let url = attachment.url.as_deref().ok_or_else(|| {
        Error::InvalidPayload("Instagram media sends need a public url".to_owned())
    })?;

    let mut body = json!({
        "recipient": { "id": igsid },
        "message": { "attachment": { "type": kind, "payload": { "url": url } } },
    });
    if let Some(caption) = caption {
        if let Some(message) = body
            .get_mut("message")
            .and_then(|value| value.as_object_mut())
        {
            message.insert("text".to_owned(), Value::String(caption.to_owned()));
        }
    }
    Ok(body)
}

/// The emoji the picker offers on this channel. The provider accepts any emoji;
/// this list is the app's offer, not a provider limit.
pub const REACTIONS: &[&str] = &[
    "\u{1F44D}",
    "\u{2764}\u{FE0F}",
    "\u{1F602}",
    "\u{1F389}",
    "\u{1F622}",
    "\u{1F914}",
];

/// Request body that reacts to a message, or takes the reaction away.
///
/// The Send API reacts to one message at a time inside a conversation, so the body
/// carries the provider message id, and `unreact` needs the same id.
pub fn reaction_payload(psid: &str, message_id: &str, emoji: Option<&str>) -> Value {
    json!({
        "recipient": { "id": psid },
        "sender_action": if emoji.is_some() { "react" } else { "unreact" },
        "payload": { "message_id": message_id, "reaction": emoji.unwrap_or("") }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_use_the_pinned_version() {
        let config = InstagramConfig::new("ig-1", "token", "secret", "verify");
        assert_eq!(
            config.messages_url(),
            "https://graph.facebook.com/v21.0/ig-1/messages"
        );
        assert!(config.profile_url("igsid-1").contains("username"));
    }

    #[test]
    fn debug_hides_secrets() {
        // Field names legitimately contain "token"/"secret"/"verify", so assert on the
        // values themselves rather than on the rendered string as a whole.
        let rendered = format!(
            "{:?}",
            InstagramConfig::new("ig-1", "tok-value-1", "sec-value-2", "ver-value-3")
        );
        assert!(!rendered.contains("tok-value-1"));
        assert!(!rendered.contains("sec-value-2"));
        assert!(!rendered.contains("ver-value-3"));
        assert_eq!(rendered.matches("<redacted>").count(), 3);
    }

    #[test]
    fn text_body_has_no_messaging_type() {
        let payload = text_payload("igsid-1", "hi");
        assert_eq!(payload["recipient"]["id"], "igsid-1");
        assert_eq!(payload["message"]["text"], "hi");
        assert!(payload.get("messaging_type").is_none());
    }

    #[test]
    fn media_needs_a_url() {
        assert!(media_payload("igsid-1", &Attachment::new(AttachmentKind::Image), None).is_err());
        let payload = media_payload(
            "igsid-1",
            &Attachment::new(AttachmentKind::Image).with_url("https://example.invalid/a.jpg"),
            Some("caption"),
        )
        .unwrap();
        assert_eq!(
            payload["message"]["attachment"]["payload"]["url"],
            "https://example.invalid/a.jpg"
        );
        assert_eq!(payload["message"]["text"], "caption");
    }
}
