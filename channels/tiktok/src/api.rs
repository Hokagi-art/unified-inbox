//! Request shapes for TikTok Business Messaging.
//!
//! The endpoint is configuration, not a constant: see the crate docs. The body shape below
//! follows the documented `business_id` plus `recipient` plus `message` structure; confirm it
//! against your app's documentation page before shipping, and if it differs, change it here
//! and in `docs/channels/tiktok.md` together.

use std::fmt;

use serde_json::{json, Value};

use unified_core::domain::{Attachment, AttachmentKind};
use unified_core::{Error, Result};

/// A TikTok business account and its credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct TikTokConfig {
    /// The business account id, as TikTok names it for this app.
    pub business_id: String,
    /// Access token for the Business Messaging API.
    pub access_token: String,
    /// App secret used to verify webhook signatures.
    pub app_secret: String,
    /// Full URL of the send call, copied from the app's documentation.
    pub send_message_url: String,
}

impl TikTokConfig {
    /// Build a config, refusing a non-HTTPS endpoint.
    ///
    /// The access token travels in the request, so a plain HTTP endpoint would leak it.
    pub fn new(
        business_id: impl Into<String>,
        access_token: impl Into<String>,
        app_secret: impl Into<String>,
        send_message_url: impl Into<String>,
    ) -> Result<Self> {
        let send_message_url = send_message_url.into();
        if !send_message_url.starts_with("https://") {
            return Err(Error::InvalidPayload(
                "the TikTok send endpoint must be an https URL".to_owned(),
            ));
        }
        Ok(Self {
            business_id: business_id.into(),
            access_token: access_token.into(),
            app_secret: app_secret.into(),
            send_message_url,
        })
    }
}

impl fmt::Debug for TikTokConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TikTokConfig")
            .field("business_id", &self.business_id)
            .field("send_message_url", &self.send_message_url)
            .field("access_token", &"<redacted>")
            .field("app_secret", &"<redacted>")
            .finish()
    }
}

/// Request body for a text message.
pub fn text_payload(business_id: &str, peer_id: &str, text: &str) -> Value {
    json!({
        "business_id": business_id,
        "recipient": { "open_id": peer_id },
        "message": { "type": "text", "text": text },
    })
}

/// Request body for a media message.
///
/// TikTok media messages are sent by URL that TikTok fetches, so an attachment without a
/// public URL cannot be sent.
pub fn media_payload(
    business_id: &str,
    peer_id: &str,
    attachment: &Attachment,
    caption: Option<&str>,
) -> Result<Value> {
    let kind = match attachment.kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Video => "video",
        other => {
            return Err(Error::Unsupported(format!(
                "TikTok cannot send {other:?} attachments"
            )))
        }
    };
    let url = attachment
        .url
        .as_deref()
        .ok_or_else(|| Error::InvalidPayload("TikTok media sends need a public url".to_owned()))?;

    Ok(json!({
        "business_id": business_id,
        "recipient": { "open_id": peer_id },
        "message": {
            "type": kind,
            "media_url": url,
            "text": caption,
        },
    }))
}

/// Pull the provider message id out of a send response.
///
/// TikTok wraps responses in `data`, and the id has appeared as `message_id` and as a nested
/// object, so both shapes are accepted.
pub fn extract_message_id(response: &Value) -> Option<String> {
    let data = response.get("data").unwrap_or(response);
    for path in [
        vec!["message_id"],
        vec!["message", "message_id"],
        vec!["id"],
    ] {
        let mut cursor = data;
        let mut found = true;
        for key in &path {
            match cursor.get(key) {
                Some(value) => cursor = value,
                None => {
                    found = false;
                    break;
                }
            }
        }
        if found {
            if let Some(id) = cursor.as_str() {
                return Some(id.to_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_endpoint_must_be_https() {
        assert!(
            TikTokConfig::new("biz", "token", "secret", "http://example.invalid/send").is_err()
        );
        assert!(
            TikTokConfig::new("biz", "token", "secret", "https://example.invalid/send").is_ok()
        );
    }

    #[test]
    fn debug_hides_secrets() {
        let config = TikTokConfig::new(
            "biz",
            "tok-value-1",
            "sec-value-2",
            "https://example.invalid/send",
        )
        .unwrap();
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("tok-value-1"));
        assert!(!rendered.contains("sec-value-2"));
        assert!(rendered.contains("example.invalid"));
    }

    #[test]
    fn message_ids_are_found_in_both_shapes() {
        assert_eq!(
            extract_message_id(&json!({ "data": { "message_id": "tt-1" } })),
            Some("tt-1".to_owned())
        );
        assert_eq!(
            extract_message_id(&json!({ "data": { "message": { "message_id": "tt-2" } } })),
            Some("tt-2".to_owned())
        );
        assert_eq!(
            extract_message_id(&json!({ "message_id": "tt-3" })),
            Some("tt-3".to_owned())
        );
        assert_eq!(extract_message_id(&json!({})), None);
    }

    #[test]
    fn payloads_carry_the_recipient() {
        let text = text_payload("biz", "open-1", "hi");
        assert_eq!(text["business_id"], "biz");
        assert_eq!(text["recipient"]["open_id"], "open-1");
        assert_eq!(text["message"]["text"], "hi");

        let media = media_payload(
            "biz",
            "open-1",
            &Attachment::new(AttachmentKind::Image).with_url("https://example.invalid/a.jpg"),
            Some("caption"),
        )
        .unwrap();
        assert_eq!(media["message"]["type"], "image");
        assert_eq!(
            media["message"]["media_url"],
            "https://example.invalid/a.jpg"
        );
    }
}
