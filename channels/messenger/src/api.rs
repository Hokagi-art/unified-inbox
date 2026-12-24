//! Graph API endpoints and request bodies for Messenger.

use std::fmt;

use serde_json::{json, Value};

use unified_core::domain::{Attachment, AttachmentKind};
use unified_core::{Error, Result};

/// Host for every Graph API call.
pub const GRAPH_API_BASE: &str = "https://graph.facebook.com";

/// Graph API version this build pins. Verify against the current changelog before release.
pub const GRAPH_API_VERSION: &str = "v21.0";

/// A Page and its credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct MessengerConfig {
    /// The Page id, which is also `entry[].id` in every webhook.
    pub page_id: String,
    /// Page access token.
    pub access_token: String,
    /// Meta app secret, for webhook signature checks.
    pub app_secret: String,
    /// Webhook handshake token.
    pub verify_token: String,
    /// Graph API version.
    pub graph_version: String,
}

impl MessengerConfig {
    /// Build a config pinned to [`GRAPH_API_VERSION`].
    pub fn new(
        page_id: impl Into<String>,
        access_token: impl Into<String>,
        app_secret: impl Into<String>,
        verify_token: impl Into<String>,
    ) -> Self {
        Self {
            page_id: page_id.into(),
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
            self.graph_version, self.page_id
        )
    }

    /// Where a person's display name lives. Messenger does not include names in webhooks.
    pub fn profile_url(&self, psid: &str) -> String {
        format!(
            "{GRAPH_API_BASE}/{}/{psid}?fields=name,profile_pic",
            self.graph_version
        )
    }
}

impl fmt::Debug for MessengerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessengerConfig")
            .field("page_id", &self.page_id)
            .field("graph_version", &self.graph_version)
            .field("access_token", &"<redacted>")
            .field("app_secret", &"<redacted>")
            .field("verify_token", &"<redacted>")
            .finish()
    }
}

/// Request body for a text message.
pub fn text_payload(psid: &str, text: &str) -> Value {
    json!({
        "recipient": { "id": psid },
        "messaging_type": "RESPONSE",
        "message": { "text": text },
    })
}

/// Request body for a media message.
///
/// The Send API accepts a public URL or an attachment id that was uploaded earlier with the
/// attachment upload endpoint.
pub fn media_payload(psid: &str, attachment: &Attachment, caption: Option<&str>) -> Result<Value> {
    let kind = match attachment.kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Video => "video",
        AttachmentKind::Audio | AttachmentKind::Voice => "audio",
        AttachmentKind::Document => "file",
        AttachmentKind::Sticker => "image",
        other => {
            return Err(Error::Unsupported(format!(
                "Messenger cannot send {other:?} attachments"
            )))
        }
    };

    let payload = match (&attachment.url, &attachment.provider_id) {
        (Some(url), _) => json!({ "url": url, "is_reusable": true }),
        (None, Some(id)) => json!({ "attachment_id": id }),
        (None, None) => {
            return Err(Error::InvalidPayload(
                "an attachment needs a public url or an uploaded attachment id".to_owned(),
            ))
        }
    };

    Ok(json!({
        "recipient": { "id": psid },
        "messaging_type": "RESPONSE",
        "message": {
            "attachment": { "type": kind, "payload": payload },
        },
    }))
    .map(|mut body: Value| {
        if let Some(caption) = caption {
            if let Some(message) = body
                .get_mut("message")
                .and_then(|value| value.as_object_mut())
            {
                message.insert("text".to_owned(), Value::String(caption.to_owned()));
            }
        }
        body
    })
}

/// Request body that marks the conversation as seen.
pub fn mark_seen_payload(psid: &str) -> Value {
    json!({ "recipient": { "id": psid }, "sender_action": "mark_seen" })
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
        let config = MessengerConfig::new("page-1", "token", "secret", "verify");
        assert_eq!(
            config.messages_url(),
            "https://graph.facebook.com/v21.0/page-1/messages"
        );
        assert!(config.profile_url("psid-1").contains("fields=name"));
    }

    #[test]
    fn debug_hides_secrets() {
        // Field names legitimately contain "token"/"secret"/"verify", so assert on the
        // values themselves rather than on the rendered string as a whole.
        let config = MessengerConfig::new("page-1", "tok-value-1", "sec-value-2", "ver-value-3");
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("tok-value-1"));
        assert!(!rendered.contains("sec-value-2"));
        assert!(!rendered.contains("ver-value-3"));
        assert_eq!(rendered.matches("<redacted>").count(), 3);
    }

    #[test]
    fn text_and_media_bodies_match_the_send_api() {
        let text = text_payload("psid-1", "hi");
        assert_eq!(text["recipient"]["id"], "psid-1");
        assert_eq!(text["message"]["text"], "hi");

        let media = media_payload(
            "psid-1",
            &Attachment::new(AttachmentKind::Image).with_url("https://example.invalid/a.png"),
            Some("caption"),
        )
        .unwrap();
        assert_eq!(media["message"]["attachment"]["type"], "image");
        assert_eq!(
            media["message"]["attachment"]["payload"]["url"],
            "https://example.invalid/a.png"
        );
        assert_eq!(media["message"]["text"], "caption");

        assert!(media_payload("psid-1", &Attachment::new(AttachmentKind::Image), None).is_err());
        assert!(media_payload("psid-1", &Attachment::new(AttachmentKind::Location), None).is_err());
    }

    #[test]
    fn mark_seen_shape() {
        let payload = mark_seen_payload("psid-1");
        assert_eq!(payload["sender_action"], "mark_seen");
    }
}
