//! Instagram webhook payloads and conversion to normalized events.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use unified_core::domain::{
    Attachment, AttachmentKind, DeliveryStatus, Direction, Message, MessageKind, Reaction,
    StatusUpdate,
};
use unified_core::ids::ConversationId;
use unified_core::{Result, WebhookEvent};

use crate::channel::AccountBinding;

/// Top level webhook body.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WebhookPayload {
    /// Always `instagram` for this channel.
    pub object: String,
    /// One entry per professional account.
    #[serde(default)]
    pub entry: Vec<Entry>,
}

/// One account's events.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    /// Instagram user id of the professional account.
    pub id: String,
    /// Unix seconds of the batch.
    pub time: Option<i64>,
    /// The events.
    #[serde(default)]
    pub messaging: Vec<Messaging>,
}

/// One messaging event.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Messaging {
    /// Who sent it.
    pub sender: Party,
    /// Who received it.
    pub recipient: Party,
    /// Unix milliseconds.
    pub timestamp: Option<i64>,
    /// A message.
    pub message: Option<InboundMessage>,
    /// A read receipt, which carries the message id.
    pub read: Option<Read>,
    /// A reaction.
    pub reaction: Option<ReactionPayload>,
}

/// One side of a conversation.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Party {
    /// IGSID for a person, or the professional account id.
    pub id: String,
}

/// A message.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InboundMessage {
    /// Message id.
    pub mid: String,
    /// Text body.
    pub text: Option<String>,
    /// True when this is the account's own message coming back.
    pub is_echo: Option<bool>,
    /// Attachments.
    #[serde(default)]
    pub attachments: Vec<AttachmentPayload>,
    /// True when the person shared a post or reel.
    pub is_deleted: Option<bool>,
}

/// One attachment.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AttachmentPayload {
    /// `image`, `video`, `audio`, `share`, ...
    #[serde(rename = "type")]
    pub kind: String,
    /// Where to fetch it.
    pub payload: Option<AttachmentBody>,
}

/// Attachment details.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AttachmentBody {
    /// Public URL, which expires.
    pub url: Option<String>,
}

/// A read receipt.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Read {
    /// The message that was read.
    pub mid: Option<String>,
}

/// A reaction.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReactionPayload {
    /// The message reacted to.
    pub mid: String,
    /// `react` or `unreact`.
    pub action: String,
    /// The emoji.
    pub emoji: Option<String>,
}

/// Convert a verified payload into events.
pub fn events(payload: &WebhookPayload, bindings: &[AccountBinding]) -> Result<Vec<WebhookEvent>> {
    let mut events = Vec::new();
    if payload.object != "instagram" {
        events.push(WebhookEvent::Unknown {
            account_external_id: None,
            kind: payload.object.clone(),
        });
        return Ok(events);
    }

    for entry in &payload.entry {
        let Some(binding) = bindings
            .iter()
            .find(|binding| binding.config.ig_user_id == entry.id)
        else {
            events.push(WebhookEvent::Unknown {
                account_external_id: Some(entry.id.clone()),
                kind: "instagram".to_owned(),
            });
            continue;
        };
        let account = &binding.account;

        for messaging in &entry.messaging {
            let at = messaging
                .timestamp
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or_else(Utc::now);

            if let Some(message) = &messaging.message {
                events.push(message_event(message, messaging, account, at)?);
                continue;
            }

            if let Some(read) = &messaging.read {
                if let Some(mid) = &read.mid {
                    events.push(WebhookEvent::Status(StatusUpdate {
                        account: account.clone(),
                        provider_message_id: mid.clone(),
                        status: DeliveryStatus::Read,
                        at,
                        error: None,
                    }));
                }
                continue;
            }

            if let Some(reaction) = &messaging.reaction {
                events.push(WebhookEvent::Reaction(Reaction {
                    account: account.clone(),
                    conversation_id: ConversationId::new(messaging.sender.id.clone()),
                    provider_message_id: reaction.mid.clone(),
                    emoji: reaction.emoji.clone(),
                    removed: reaction.action == "unreact",
                    at,
                }));
            }
        }
    }
    Ok(events)
}

fn message_event(
    message: &InboundMessage,
    messaging: &Messaging,
    account: &unified_core::AccountRef,
    at: DateTime<Utc>,
) -> Result<WebhookEvent> {
    let is_echo = message.is_echo.unwrap_or(false);
    let (peer_id, direction) = if is_echo {
        (messaging.recipient.id.clone(), Direction::Outbound)
    } else {
        (messaging.sender.id.clone(), Direction::Inbound)
    };

    let conversation = ConversationId::new(peer_id.clone());
    let raw = serde_json::to_value(message)?;
    let mut built = if direction == Direction::Inbound {
        Message::inbound(account.clone(), conversation, peer_id)
    } else {
        Message::outbound(account.clone(), conversation, peer_id)
    }
    .with_provider_id(message.mid.clone())
    .at(at)
    .with_raw(raw);

    if let Some(attachment) = message.attachments.first() {
        let mut normalized = Attachment::new(attachment_kind(&attachment.kind));
        if let Some(payload) = &attachment.payload {
            normalized.url = payload.url.clone();
        }
        built = built.with_attachment(normalized);
    }

    match &message.text {
        Some(text) => Ok(WebhookEvent::Message(built.with_text(text.clone()))),
        None if !built.attachments.is_empty() => Ok(WebhookEvent::Message(built)),
        None => Ok(WebhookEvent::Message(
            built.with_kind(MessageKind::Unsupported),
        )),
    }
}

fn attachment_kind(kind: &str) -> AttachmentKind {
    match kind {
        "image" => AttachmentKind::Image,
        "video" => AttachmentKind::Video,
        "audio" => AttachmentKind::Audio,
        "share" => AttachmentKind::Unknown,
        _ => AttachmentKind::Unknown,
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
            account: AccountRef::new(ChannelId::Instagram, AccountId::new("acc"), "ig-1"),
            config: crate::api::InstagramConfig::new("ig-1", "token", "secret", "verify"),
        }
    }

    fn payload(json: &str) -> WebhookPayload {
        serde_json::from_str(json).expect("fixture parses")
    }

    #[test]
    fn inbound_text_becomes_a_message() {
        let events = events(
            &payload(include_str!("../tests/fixtures/instagram_text.json")),
            &[binding()],
        )
        .unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Inbound);
                assert_eq!(message.peer_id, "igsid-1");
                assert_eq!(message.text.as_deref(), Some("hi from instagram"));
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn read_receipts_carry_the_message_id() {
        let raw = r#"{
          "object": "instagram",
          "entry": [{ "id": "ig-1", "time": 1766400000, "messaging": [{
            "sender": { "id": "ig-1" }, "recipient": { "id": "igsid-1" },
            "timestamp": 1766400000000, "read": { "mid": "ig_msg_1" }
          }] }]
        }"#;
        let events = events(&payload(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Status(update) => {
                assert_eq!(update.status, DeliveryStatus::Read);
                assert_eq!(update.provider_message_id, "ig_msg_1");
            }
            other => panic!("expected a status, got {other:?}"),
        }
    }

    #[test]
    fn echoes_become_outbound() {
        let raw = r#"{
          "object": "instagram",
          "entry": [{ "id": "ig-1", "time": 1766400000, "messaging": [{
            "sender": { "id": "ig-1" }, "recipient": { "id": "igsid-1" },
            "timestamp": 1766400000000,
            "message": { "mid": "ig_echo_1", "text": "reply", "is_echo": true }
          }] }]
        }"#;
        let events = events(&payload(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Outbound);
                assert_eq!(message.peer_id, "igsid-1");
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn unknown_accounts_are_reported() {
        let mut other = binding();
        other.config.ig_user_id = "ig-2".to_owned();
        let events = events(
            &payload(include_str!("../tests/fixtures/instagram_text.json")),
            &[other],
        )
        .unwrap();
        assert!(matches!(events[0], WebhookEvent::Unknown { .. }));
    }
}
