//! Bot API endpoints and request bodies.
//!
//! The bot token is part of the URL, which is how the Bot API works. That means the token
//! ends up in any access log that records URLs, so this crate never logs a request URL and
//! `Debug` redacts the token.

use std::fmt;

use serde_json::{json, Value};

/// Bot API host.
pub const BOT_API_BASE: &str = "https://api.telegram.org";

/// A bot and its credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct BotConfig {
    /// Bot token from BotFather.
    pub token: String,
    /// The `secret_token` passed to `setWebhook`, checked on every delivery.
    pub secret_token: String,
    /// The bot's own user id, when known.
    pub bot_user_id: Option<i64>,
}

impl BotConfig {
    /// Build a config.
    pub fn new(token: impl Into<String>, secret_token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            secret_token: secret_token.into(),
            bot_user_id: None,
        }
    }

    /// Record the bot's own user id.
    pub fn with_bot_user_id(mut self, id: i64) -> Self {
        self.bot_user_id = Some(id);
        self
    }

    /// Where `sendMessage` lives.
    pub fn send_message_url(&self) -> String {
        format!("{BOT_API_BASE}/bot{}/sendMessage", self.token)
    }

    /// Where `sendDocument` lives.
    pub fn send_document_url(&self) -> String {
        format!("{BOT_API_BASE}/bot{}/sendDocument", self.token)
    }

    /// Where `getFile` lives.
    pub fn get_file_url(&self) -> String {
        format!("{BOT_API_BASE}/bot{}/getFile", self.token)
    }

    /// Where `setMessageReaction` lives.
    pub fn set_message_reaction_url(&self) -> String {
        format!("{BOT_API_BASE}/bot{}/setMessageReaction", self.token)
    }

    /// Where `setWebhook` lives.
    pub fn set_webhook_url(&self) -> String {
        format!("{BOT_API_BASE}/bot{}/setWebhook", self.token)
    }

    /// Where file bytes are downloaded from, once `getFile` returned a path.
    pub fn file_url(&self, file_path: &str) -> String {
        format!("{BOT_API_BASE}/file/bot{}/{file_path}", self.token)
    }
}

impl fmt::Debug for BotConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BotConfig")
            .field("token", &"<redacted>")
            .field("secret_token", &"<redacted>")
            .field("bot_user_id", &self.bot_user_id)
            .finish()
    }
}

/// Request body for `sendMessage`.
pub fn text_payload(chat_id: &str, text: &str) -> Value {
    json!({
        "chat_id": chat_id,
        "text": text,
    })
}

/// Request body for `sendDocument`.
pub fn document_payload(chat_id: &str, file_id: &str, caption: Option<&str>) -> Value {
    let mut body = json!({
        "chat_id": chat_id,
        "document": file_id,
    });
    if let Some(caption) = caption {
        body["caption"] = Value::String(caption.to_owned());
    }
    body
}

/// Request body for `setWebhook`, including the secret token Telegram echoes back.
pub fn set_webhook_payload(url: &str, secret_token: &str) -> Value {
    json!({
        "url": url,
        "secret_token": secret_token,
        "allowed_updates": ["message", "edited_message", "callback_query"],
        "drop_pending_updates": false,
    })
}

/// The emoji Telegram accepts as a reaction in this build. The Bot API answers
/// REACTION_INVALID for anything outside the set a chat allows, so the picker offers
/// these and the adapter refuses the rest before making a request.
pub const REACTIONS: &[&str] = &[
    "\u{1F44D}",
    "\u{1F44E}",
    "\u{2764}\u{FE0F}",
    "\u{1F525}",
    "\u{1F389}",
    "\u{1F602}",
    "\u{1F622}",
    "\u{1F62E}",
    "\u{1F914}",
];

/// Request body for `setMessageReaction`. An empty list takes the reaction away.
pub fn reaction_payload(chat_id: &str, message_id: i64, emoji: Option<&str>) -> Value {
    let reaction = match emoji {
        Some(emoji) => json!([{ "type": "emoji", "emoji": emoji }]),
        None => json!([]),
    };
    json!({ "chat_id": chat_id, "message_id": message_id, "reaction": reaction })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_carry_the_token_but_debug_does_not() {
        // Field names legitimately contain "token"/"secret", so assert on the values.
        let config = BotConfig::new("123:abc", "shh-value-2").with_bot_user_id(42);
        assert!(config.send_message_url().ends_with("/sendMessage"));
        assert!(config.send_message_url().contains("123:abc"));
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("123:abc"));
        assert!(!rendered.contains("shh-value-2"));
        assert!(rendered.contains("42"));
    }

    #[test]
    fn payloads_match_the_bot_api() {
        let text = text_payload("12345", "hi");
        assert_eq!(text["chat_id"], "12345");
        assert_eq!(text["text"], "hi");

        let document = document_payload("12345", "file-id", Some("report"));
        assert_eq!(document["document"], "file-id");
        assert_eq!(document["caption"], "report");

        let hook = set_webhook_payload("https://example.invalid/hook", "s3cret");
        assert_eq!(hook["secret_token"], "s3cret");
        assert_eq!(hook["allowed_updates"][0], "message");
    }
}
