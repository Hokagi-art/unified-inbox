//! Graph API endpoints and request bodies for WhatsApp.

use std::fmt;

use serde_json::{json, Value};

use unified_core::domain::{Attachment, AttachmentKind};
use unified_core::{Error, Result};

/// Host for every Graph API call.
pub const GRAPH_API_BASE: &str = "https://graph.facebook.com";

/// Graph API version this build pins.
///
/// Meta ships new versions on a rolling schedule and retires old ones, so treat this as a
/// value to check against the current Graph API changelog before shipping, not as a permanent
/// truth. It is one constant so the check is one edit.
pub const GRAPH_API_VERSION: &str = "v21.0";

/// One WhatsApp Business phone number and the credentials for it.
///
/// `phone_number_id` is the Graph API id of the number, not the phone number itself. The relay
/// receives it in every webhook under `value.metadata.phone_number_id`, which is how an inbound
/// event is matched to a configured account.
#[derive(Clone, PartialEq, Eq)]
pub struct WhatsAppConfig {
    /// Graph API id of the business phone number.
    pub phone_number_id: String,
    /// Permanent or system user access token for this number.
    pub access_token: String,
    /// Meta app secret, used only to verify webhook signatures.
    pub app_secret: String,
    /// The string the app was configured with for the webhook handshake.
    pub verify_token: String,
    /// Graph API version, for example `v21.0`.
    pub graph_version: String,
}

impl WhatsAppConfig {
    /// Build a config pinned to [`GRAPH_API_VERSION`].
    pub fn new(
        phone_number_id: impl Into<String>,
        access_token: impl Into<String>,
        app_secret: impl Into<String>,
        verify_token: impl Into<String>,
    ) -> Self {
        Self {
            phone_number_id: phone_number_id.into(),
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
            self.graph_version, self.phone_number_id
        )
    }

    /// Where media metadata lives, and where bytes are downloaded from.
    pub fn media_url(&self, media_id: &str) -> String {
        format!("{GRAPH_API_BASE}/{}/{media_id}", self.graph_version)
    }
}

impl fmt::Debug for WhatsAppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WhatsAppConfig")
            .field("phone_number_id", &self.phone_number_id)
            .field("graph_version", &self.graph_version)
            .field("access_token", &"<redacted>")
            .field("app_secret", &"<redacted>")
            .field("verify_token", &"<redacted>")
            .finish()
    }
}

/// Request body for a text message.
pub fn text_payload(to: &str, text: &str) -> Value {
    json!({
        "messaging_product": "whatsapp",
        "recipient_type": "individual",
        "to": to,
        "type": "text",
        "text": { "preview_url": false, "body": text },
    })
}

/// Request body for a read receipt.
///
/// The Cloud API marks read with a `status` of `read` and the id of the message that was read, on
/// the same `/messages` endpoint a send uses. Never calling it leaves the sender on delivered, which
/// is what the app did until now: it claimed the capability and sent nothing.
pub fn read_payload(message_id: &str) -> Value {
    json!({
        "messaging_product": "whatsapp",
        "status": "read",
        "message_id": message_id,
    })
}

/// Request body for one media message.
///
/// The attachment is sent by media id when the app has one (the usual case after an upload)
/// and by public link otherwise.
pub fn media_payload(to: &str, attachment: &Attachment, caption: Option<&str>) -> Result<Value> {
    let kind = match attachment.kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Video => "video",
        AttachmentKind::Audio | AttachmentKind::Voice => "audio",
        AttachmentKind::Document => "document",
        AttachmentKind::Sticker => "sticker",
        other => {
            return Err(Error::Unsupported(format!(
                "WhatsApp cannot send {other:?} attachments"
            )))
        }
    };

    let mut media = serde_json::Map::new();
    match (&attachment.provider_id, &attachment.url) {
        (Some(id), _) => {
            media.insert("id".to_owned(), Value::String(id.clone()));
        }
        (None, Some(url)) => {
            media.insert("link".to_owned(), Value::String(url.clone()));
        }
        (None, None) => {
            return Err(Error::InvalidPayload(
                "an attachment needs a provider media id or a public url".to_owned(),
            ))
        }
    }
    if let Some(caption) = caption {
        if kind != "audio" && kind != "sticker" {
            media.insert("caption".to_owned(), Value::String(caption.to_owned()));
        }
    }
    if let Some(name) = &attachment.file_name {
        media.insert("filename".to_owned(), Value::String(name.clone()));
    }

    Ok(json!({
        "messaging_product": "whatsapp",
        "recipient_type": "individual",
        "to": to,
        "type": kind,
        kind: Value::Object(media),
    }))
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

/// Request body that reacts to a message. The Cloud API removes a reaction when the
/// emoji is the empty string, which is why a removal is not a separate endpoint.
pub fn reaction_payload(to: &str, message_id: &str, emoji: Option<&str>) -> Value {
    json!({
        "messaging_product": "whatsapp",
        "recipient_type": "individual",
        "to": to,
        "type": "reaction",
        "reaction": { "message_id": message_id, "emoji": emoji.unwrap_or("") }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_use_the_pinned_version() {
        let config = WhatsAppConfig::new("123", "token", "secret", "verify");
        assert_eq!(
            config.messages_url(),
            "https://graph.facebook.com/v21.0/123/messages"
        );
        assert_eq!(
            config.media_url("media-1"),
            "https://graph.facebook.com/v21.0/media-1"
        );
    }

    #[test]
    fn debug_hides_credentials() {
        let config = WhatsAppConfig::new("123", "super-token", "app-secret", "verify-me");
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("super-token"));
        assert!(!rendered.contains("app-secret"));
        assert!(!rendered.contains("verify-me"));
        assert!(rendered.contains("123"));
    }

    #[test]
    fn text_payload_matches_the_cloud_api_shape() {
        let payload = text_payload("201000000000", "hello");
        assert_eq!(payload["messaging_product"], "whatsapp");
        assert_eq!(payload["to"], "201000000000");
        assert_eq!(payload["type"], "text");
        assert_eq!(payload["text"]["body"], "hello");
    }

    #[test]
    fn media_payload_prefers_ids_and_rejects_empty_attachments() {
        let by_id = Attachment::new(AttachmentKind::Image).with_provider_id("media-9");
        let payload = media_payload("201000000000", &by_id, Some("look")).unwrap();
        assert_eq!(payload["type"], "image");
        assert_eq!(payload["image"]["id"], "media-9");
        assert_eq!(payload["image"]["caption"], "look");

        let by_url = Attachment::new(AttachmentKind::Document)
            .with_url("https://example.invalid/file.pdf")
            .with_file_name("file.pdf");
        let payload = media_payload("201000000000", &by_url, None).unwrap();
        assert_eq!(
            payload["document"]["link"],
            "https://example.invalid/file.pdf"
        );
        assert_eq!(payload["document"]["filename"], "file.pdf");

        let empty = Attachment::new(AttachmentKind::Image);
        assert!(media_payload("201000000000", &empty, None).is_err());

        let location = Attachment::new(AttachmentKind::Location);
        assert!(media_payload("201000000000", &location, None).is_err());
    }
}
