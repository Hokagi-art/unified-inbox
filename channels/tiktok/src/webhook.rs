//! TikTok webhook envelope and message parsing.
//!
//! TikTok sends an envelope whose `content` is a JSON string, not an object, so it has to be
//! parsed twice. Field names inside `content` have varied between versions of the API; each
//! field below lists the spellings it accepts.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use unified_core::domain::{Direction, Message, MessageKind};
use unified_core::ids::ConversationId;
use unified_core::{Error, Result, WebhookEvent};

use crate::channel::AccountBinding;

/// The outer webhook body.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TikTokWebhook {
    /// The app's client key, when TikTok includes it.
    pub client_key: Option<String>,
    /// Event name, for example `direct_message`.
    pub event: Option<String>,
    /// Unix seconds.
    pub create_time: Option<i64>,
    /// Open id of the business account that received the message, when included.
    pub user_openid: Option<String>,
    /// The event body: usually a JSON string, sometimes an object.
    pub content: Option<Value>,
}

/// One message inside `content`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TikTokMessage {
    /// Provider message id.
    #[serde(alias = "msg_id")]
    pub message_id: Option<String>,
    /// Conversation id.
    #[serde(alias = "chat_id")]
    pub conversation_id: Option<String>,
    /// Sender open id.
    #[serde(alias = "from_user_id", alias = "sender_id")]
    pub from: Option<String>,
    /// Recipient open id.
    #[serde(alias = "to_user_id")]
    pub to: Option<String>,
    /// Message type.
    #[serde(rename = "type", alias = "message_type")]
    pub kind: Option<String>,
    /// Text body.
    #[serde(alias = "content")]
    pub text: Option<String>,
    /// Unix seconds.
    pub create_time: Option<i64>,
}

impl TikTokWebhook {
    /// Parse `content`, whether it arrived as a string or as an object.
    pub fn content_value(&self) -> Result<Option<Value>> {
        match &self.content {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => serde_json::from_str(text).map(Some).map_err(|error| {
                Error::InvalidPayload(format!("TikTok content is not JSON: {error}"))
            }),
            Some(value) => Ok(Some(value.clone())),
        }
    }

    /// The message inside `content`, when the event carries one.
    pub fn message(&self) -> Result<Option<TikTokMessage>> {
        let Some(value) = self.content_value()? else {
            return Ok(None);
        };
        match serde_json::from_value::<TikTokMessage>(value) {
            Ok(message) => Ok(Some(message)),
            Err(_) => Ok(None),
        }
    }
}

/// Convert a verified webhook into events.
pub fn events(payload: &TikTokWebhook, bindings: &[AccountBinding]) -> Result<Vec<WebhookEvent>> {
    let binding = bindings.iter().find(|binding| {
        payload
            .user_openid
            .as_deref()
            .map(|open_id| open_id == binding.config.business_id)
            .unwrap_or(false)
            || payload
                .client_key
                .as_deref()
                .map(|key| key == binding.config.business_id)
                .unwrap_or(false)
    });

    let Some(binding) = binding else {
        return Ok(vec![WebhookEvent::Unknown {
            account_external_id: payload
                .user_openid
                .clone()
                .or_else(|| payload.client_key.clone()),
            kind: payload.event.clone().unwrap_or_else(|| "tiktok".to_owned()),
        }]);
    };

    let Some(message) = payload.message()? else {
        return Ok(vec![WebhookEvent::Unknown {
            account_external_id: Some(binding.config.business_id.clone()),
            kind: payload.event.clone().unwrap_or_else(|| "tiktok".to_owned()),
        }]);
    };

    let at = message
        .create_time
        .or(payload.create_time)
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .unwrap_or_else(Utc::now);

    let business_id = binding.config.business_id.clone();
    let from = message.from.clone().unwrap_or_default();
    let outbound = !from.is_empty() && from == business_id;
    let peer_id = if outbound {
        message.to.clone().unwrap_or_default()
    } else {
        from.clone()
    };
    if peer_id.is_empty() {
        return Err(Error::InvalidPayload(
            "TikTok message had no sender or recipient".to_owned(),
        ));
    }

    let conversation = ConversationId::new(
        message
            .conversation_id
            .clone()
            .unwrap_or_else(|| peer_id.clone()),
    );
    let raw = serde_json::to_value(&message)?;
    let mut built = if outbound {
        Message::outbound(binding.account.clone(), conversation, peer_id)
    } else {
        Message::inbound(binding.account.clone(), conversation, peer_id)
    }
    .with_provider_id(message.message_id.clone().unwrap_or_default())
    .at(at)
    .with_raw(raw);

    built = match &message.text {
        Some(text) if !text.is_empty() => built.with_text(text.clone()),
        _ => built.with_kind(MessageKind::Unsupported),
    };

    Ok(vec![WebhookEvent::Message(built)])
}

/// Direction of a parsed message, for the UI and for tests.
pub fn direction_of(message: &TikTokMessage, business_id: &str) -> Direction {
    match &message.from {
        Some(from) if from == business_id => Direction::Outbound,
        _ => Direction::Inbound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unified_core::domain::ChannelId;
    use unified_core::ids::AccountId;
    use unified_core::AccountRef;

    fn binding() -> AccountBinding {
        AccountBinding {
            account: AccountRef::new(ChannelId::TikTok, AccountId::new("acc"), "biz-1"),
            config: crate::api::TikTokConfig::new(
                "biz-1",
                "token",
                "secret",
                "https://example.invalid/send",
            )
            .unwrap(),
        }
    }

    fn payload(json: &str) -> TikTokWebhook {
        serde_json::from_str(json).expect("fixture parses")
    }

    #[test]
    fn a_string_content_field_is_parsed_twice() {
        let events = events(
            &payload(include_str!("../tests/fixtures/tiktok_message.json")),
            &[binding()],
        )
        .unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Inbound);
                assert_eq!(message.peer_id, "open-sender-1");
                assert_eq!(message.provider_id, "tt-msg-1");
                assert_eq!(message.text.as_deref(), Some("hi from tiktok"));
                assert_eq!(message.conversation_id.as_str(), "conv-1");
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn an_object_content_field_also_works() {
        let raw = r#"{
          "event": "direct_message",
          "user_openid": "biz-1",
          "create_time": 1766400000,
          "content": {
            "message_id": "tt-msg-2",
            "conversation_id": "conv-2",
            "from_user_id": "open-sender-2",
            "type": "text",
            "text": "object form"
          }
        }"#;
        let events = events(&payload(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.text.as_deref(), Some("object form"));
                assert_eq!(message.peer_id, "open-sender-2");
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn our_own_messages_are_outbound() {
        let raw = r#"{
          "event": "direct_message",
          "user_openid": "biz-1",
          "content": "{\"message_id\":\"tt-3\",\"from\":\"biz-1\",\"to\":\"open-9\",\"text\":\"reply\"}"
        }"#;
        let events = events(&payload(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Outbound);
                assert_eq!(message.peer_id, "open-9");
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn other_businesses_are_reported() {
        let mut other = binding();
        other.config.business_id = "biz-2".to_owned();
        let events = events(
            &payload(include_str!("../tests/fixtures/tiktok_message.json")),
            &[other],
        )
        .unwrap();
        assert!(matches!(events[0], WebhookEvent::Unknown { .. }));
    }

    #[test]
    fn broken_content_is_an_error_not_a_panic() {
        // The account must resolve first, otherwise the payload is an unknown event before
        // content is ever parsed and the test would pass for the wrong reason.
        let raw =
            r#"{ "event": "direct_message", "user_openid": "biz-1", "content": "{not json" }"#;
        assert!(events(&payload(raw), &[binding()]).is_err());
    }
}
