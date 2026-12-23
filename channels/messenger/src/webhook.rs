//! Messenger webhook payloads and conversion to normalized events.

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
    /// Always `page` for Messenger.
    pub object: String,
    /// One entry per Page.
    #[serde(default)]
    pub entry: Vec<Entry>,
}

/// One Page's events.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    /// Page id.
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
    /// Delivery receipts.
    pub delivery: Option<Delivery>,
    /// Read receipts.
    pub read: Option<Read>,
    /// A reaction.
    pub reaction: Option<ReactionPayload>,
    /// A postback from a button.
    pub postback: Option<Postback>,
}

/// One side of a conversation.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Party {
    /// Page scoped id (PSID) or Page id.
    pub id: String,
}

/// A message.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InboundMessage {
    /// Message id, used for de-duplication.
    pub mid: String,
    /// Text body.
    pub text: Option<String>,
    /// True when this is the Page's own message coming back.
    pub is_echo: Option<bool>,
    /// Attachments.
    #[serde(default)]
    pub attachments: Vec<AttachmentPayload>,
    /// Quick reply payload.
    pub quick_reply: Option<QuickReply>,
}

/// One attachment.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AttachmentPayload {
    /// `image`, `video`, `audio`, `file`, `fallback`, ...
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
    /// Sticker id, when it is a sticker.
    pub sticker_id: Option<i64>,
}

/// A quick reply choice.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct QuickReply {
    /// Developer payload.
    pub payload: Option<String>,
}

/// Delivery receipts.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Delivery {
    /// Message ids that were delivered.
    #[serde(default)]
    pub mids: Vec<String>,
    /// High water mark, unix milliseconds.
    pub watermark: Option<i64>,
}

/// Read receipts. Messenger reports a watermark, not message ids.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Read {
    /// High water mark, unix milliseconds.
    pub watermark: Option<i64>,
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
    /// The message the reaction applies to, on newer payloads.
    pub react: Option<String>,
}

/// A postback button press.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Postback {
    /// Message id.
    pub mid: Option<String>,
    /// Button title.
    pub title: Option<String>,
    /// Developer payload.
    pub payload: Option<String>,
}

/// Convert a verified payload into events.
pub fn events(payload: &WebhookPayload, bindings: &[AccountBinding]) -> Result<Vec<WebhookEvent>> {
    let mut events = Vec::new();
    if payload.object != "page" {
        events.push(WebhookEvent::Unknown {
            account_external_id: None,
            kind: payload.object.clone(),
        });
        return Ok(events);
    }

    for entry in &payload.entry {
        let Some(binding) = bindings
            .iter()
            .find(|binding| binding.config.page_id == entry.id)
        else {
            events.push(WebhookEvent::Unknown {
                account_external_id: Some(entry.id.clone()),
                kind: "page".to_owned(),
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

            if let Some(delivery) = &messaging.delivery {
                for mid in &delivery.mids {
                    events.push(WebhookEvent::Status(StatusUpdate {
                        account: account.clone(),
                        provider_message_id: mid.clone(),
                        status: DeliveryStatus::Delivered,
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
                    provider_message_id: reaction
                        .react
                        .clone()
                        .unwrap_or_else(|| reaction.mid.clone()),
                    emoji: reaction.emoji.clone(),
                    removed: reaction.action == "unreact",
                    at,
                }));
                continue;
            }

            if let Some(postback) = &messaging.postback {
                let mut message = Message::inbound(
                    account.clone(),
                    ConversationId::new(messaging.sender.id.clone()),
                    messaging.sender.id.clone(),
                )
                .with_provider_id(postback.mid.clone().unwrap_or_default())
                .at(at)
                .with_raw(serde_json::to_value(postback)?);
                if let Some(title) = &postback.title {
                    message = message.with_text(title.clone());
                } else {
                    message = message.with_kind(MessageKind::System);
                }
                events.push(WebhookEvent::Message(message));
                continue;
            }

            // Read receipts carry a watermark instead of message ids, so there is nothing to
            // mark here; the UI can still clear the thread locally.
            if messaging.read.is_some() {
                events.push(WebhookEvent::Unknown {
                    account_external_id: Some(entry.id.clone()),
                    kind: "read".to_owned(),
                });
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
            if let Some(sticker) = payload.sticker_id {
                normalized.provider_id = Some(sticker.to_string());
            }
        }
        built = built.with_attachment(normalized);
    }

    if let Some(text) = &message.text {
        built = built.with_text(text.clone());
    } else if let Some(quick_reply) = &message.quick_reply {
        built = built.with_text(
            quick_reply
                .payload
                .clone()
                .unwrap_or_else(|| "[quick reply]".to_owned()),
        );
    } else if built.attachments.is_empty() {
        built = built.with_kind(MessageKind::Unsupported);
    }

    Ok(WebhookEvent::Message(built))
}

fn attachment_kind(kind: &str) -> AttachmentKind {
    match kind {
        "image" => AttachmentKind::Image,
        "video" => AttachmentKind::Video,
        "audio" => AttachmentKind::Audio,
        "file" => AttachmentKind::Document,
        "sticker" => AttachmentKind::Sticker,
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
            account: AccountRef::new(ChannelId::Messenger, AccountId::new("acc"), "page-1"),
            config: crate::api::MessengerConfig::new("page-1", "token", "secret", "verify"),
        }
    }

    fn payload(json: &str) -> WebhookPayload {
        serde_json::from_str(json).expect("fixture parses")
    }

    #[test]
    fn inbound_text_becomes_a_message() {
        let events = events(
            &payload(include_str!("../tests/fixtures/messenger_text.json")),
            &[binding()],
        )
        .unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Inbound);
                assert_eq!(message.peer_id, "psid-1");
                assert_eq!(message.provider_id, "m_inbound_1");
                assert_eq!(message.text.as_deref(), Some("hi from messenger"));
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn echoes_become_outbound_messages_so_other_devices_see_them() {
        let events = events(
            &payload(include_str!("../tests/fixtures/messenger_echo.json")),
            &[binding()],
        )
        .unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Outbound);
                assert_eq!(message.peer_id, "psid-1");
                assert_eq!(message.text.as_deref(), Some("sent from the other phone"));
                assert_eq!(message.status, Some(DeliveryStatus::Queued));
            }
            other => panic!("expected an outbound message, got {other:?}"),
        }
    }

    #[test]
    fn delivery_receipts_map_to_statuses() {
        let events = events(
            &payload(include_str!("../tests/fixtures/messenger_delivery.json")),
            &[binding()],
        )
        .unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|event| matches!(
            event,
            WebhookEvent::Status(update) if update.status == DeliveryStatus::Delivered
        )));
    }

    #[test]
    fn attachments_are_kept_by_url() {
        let raw = r#"{
          "object": "page",
          "entry": [{ "id": "page-1", "time": 1766400000, "messaging": [{
            "sender": { "id": "psid-1" }, "recipient": { "id": "page-1" },
            "timestamp": 1766400000000,
            "message": { "mid": "m_img", "attachments": [
              { "type": "image", "payload": { "url": "https://example.invalid/x.jpg" } }
            ] }
          }] }]
        }"#;
        let events = events(&payload(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.kind, MessageKind::Media);
                assert_eq!(
                    message.attachments[0].url.as_deref(),
                    Some("https://example.invalid/x.jpg")
                );
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn unknown_pages_are_reported() {
        let mut other = binding();
        other.config.page_id = "page-2".to_owned();
        let events = events(
            &payload(include_str!("../tests/fixtures/messenger_text.json")),
            &[other],
        )
        .unwrap();
        assert!(matches!(events[0], WebhookEvent::Unknown { .. }));
    }
}
