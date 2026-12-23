//! WhatsApp webhook payloads and the conversion to normalized events.
//!
//! Field names follow Meta's documented payloads exactly, including the ones that are not
//! camelCase. Anything this build does not model is kept in `Message::raw` rather than
//! dropped, so a newer provider field shows up in the debug view instead of vanishing.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use unified_core::domain::{
    Attachment, AttachmentKind, DeliveryStatus, Message, MessageKind, Reaction, StatusUpdate,
};
use unified_core::ids::ConversationId;
use unified_core::{Result, WebhookEvent};

use crate::channel::AccountBinding;

/// Top level webhook body.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WebhookPayload {
    /// Always `whatsapp_business_account` for this channel.
    pub object: String,
    /// One entry per business account.
    #[serde(default)]
    pub entry: Vec<Entry>,
}

/// One business account's changes.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    /// WhatsApp Business Account id.
    pub id: String,
    /// Changes in this delivery.
    #[serde(default)]
    pub changes: Vec<Change>,
}

/// One change.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Change {
    /// `messages` for everything this build handles.
    pub field: String,
    /// The change itself.
    pub value: ChangeValue,
}

/// The change body.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ChangeValue {
    /// `whatsapp` for the Cloud API.
    pub messaging_product: Option<String>,
    /// Which number received the traffic.
    pub metadata: Option<Metadata>,
    /// Sender profiles, when Meta includes them.
    #[serde(default)]
    pub contacts: Vec<Contact>,
    /// Inbound messages.
    #[serde(default)]
    pub messages: Vec<InboundMessage>,
    /// Delivery updates for messages we sent.
    #[serde(default)]
    pub statuses: Vec<StatusPayload>,
}

/// The receiving number.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    /// The number as a human types it.
    pub display_phone_number: Option<String>,
    /// Graph API id of the number.
    pub phone_number_id: String,
}

/// A sender profile.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Contact {
    /// The sender's WhatsApp id.
    pub wa_id: String,
    /// Profile block.
    pub profile: Option<Profile>,
}

/// A sender's display name.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    /// Display name.
    pub name: Option<String>,
}

/// One inbound message.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InboundMessage {
    /// Sender's WhatsApp id.
    pub from: String,
    /// Provider message id, used for de-duplication.
    pub id: String,
    /// Unix seconds as a string.
    pub timestamp: String,
    /// Provider type: `text`, `image`, `reaction`, ...
    #[serde(rename = "type")]
    pub kind: String,
    /// Text body.
    pub text: Option<TextBody>,
    /// Image.
    pub image: Option<MediaObject>,
    /// Video.
    pub video: Option<MediaObject>,
    /// Audio, including voice notes.
    pub audio: Option<MediaObject>,
    /// Document.
    pub document: Option<MediaObject>,
    /// Sticker.
    pub sticker: Option<MediaObject>,
    /// Shared location.
    pub location: Option<LocationBody>,
    /// Reaction to an earlier message.
    pub reaction: Option<ReactionBody>,
    /// Quick reply button press.
    pub button: Option<ButtonBody>,
    /// Interactive reply.
    pub interactive: Option<InteractiveBody>,
    /// Provider errors attached to the message.
    #[serde(default)]
    pub errors: Vec<ProviderError>,
}

/// A text body.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TextBody {
    /// The text.
    pub body: String,
}

/// A media reference.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct MediaObject {
    /// Media id, for the media endpoints.
    pub id: Option<String>,
    /// MIME type.
    pub mime_type: Option<String>,
    /// Provider checksum.
    pub sha256: Option<String>,
    /// Caption, when the sender added one.
    pub caption: Option<String>,
    /// Original file name for documents.
    pub filename: Option<String>,
    /// True for a voice note.
    pub voice: Option<bool>,
}

/// A shared location.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LocationBody {
    /// Latitude.
    pub latitude: f64,
    /// Longitude.
    pub longitude: f64,
    /// Place name.
    pub name: Option<String>,
    /// Street address.
    pub address: Option<String>,
}

/// A reaction.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReactionBody {
    /// The message being reacted to.
    pub message_id: String,
    /// The emoji, absent when the reaction was removed.
    pub emoji: Option<String>,
}

/// A quick reply button press.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ButtonBody {
    /// Button label.
    pub text: Option<String>,
    /// Developer payload.
    pub payload: Option<String>,
}

/// An interactive reply.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct InteractiveBody {
    /// Which kind of reply.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Button reply.
    pub button_reply: Option<ReplyBody>,
    /// List reply.
    pub list_reply: Option<ReplyBody>,
}

/// The chosen option in an interactive reply.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplyBody {
    /// Option id.
    pub id: Option<String>,
    /// Option title.
    pub title: Option<String>,
}

/// A provider error.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProviderError {
    /// Error code.
    pub code: Option<i64>,
    /// Short title.
    pub title: Option<String>,
    /// Detail.
    pub message: Option<String>,
}

/// A delivery status callback.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StatusPayload {
    /// Provider message id.
    pub id: String,
    /// `sent`, `delivered`, `read`, `failed` or `deleted`.
    pub status: String,
    /// Unix seconds as a string.
    pub timestamp: Option<String>,
    /// Who received it.
    pub recipient_id: Option<String>,
    /// Errors, for failures.
    #[serde(default)]
    pub errors: Vec<ProviderError>,
}

/// Convert a verified payload into events.
///
/// Changes for a `phone_number_id` that is not configured produce an `Unknown` event instead
/// of an error: the app may be added to a number later, and losing the fact that traffic
/// arrived is worse than a log line.
pub fn events(payload: &WebhookPayload, bindings: &[AccountBinding]) -> Result<Vec<WebhookEvent>> {
    let mut events = Vec::new();
    if payload.object != "whatsapp_business_account" {
        events.push(WebhookEvent::Unknown {
            account_external_id: None,
            kind: payload.object.clone(),
        });
        return Ok(events);
    }

    for entry in &payload.entry {
        for change in &entry.changes {
            if change.field != "messages" {
                continue;
            }
            let value = &change.value;
            let Some(metadata) = &value.metadata else {
                continue;
            };
            let Some(binding) = bindings
                .iter()
                .find(|binding| binding.config.phone_number_id == metadata.phone_number_id)
            else {
                events.push(WebhookEvent::Unknown {
                    account_external_id: Some(metadata.phone_number_id.clone()),
                    kind: change.field.clone(),
                });
                continue;
            };
            let account = &binding.account;

            let mut names: HashMap<&str, &str> = HashMap::new();
            for contact in &value.contacts {
                if let Some(name) = contact
                    .profile
                    .as_ref()
                    .and_then(|profile| profile.name.as_deref())
                {
                    names.insert(contact.wa_id.as_str(), name);
                }
            }

            for message in &value.messages {
                events.push(message_event(
                    message,
                    account,
                    names.get(message.from.as_str()).copied(),
                )?);
            }
            for status in &value.statuses {
                if let Some(event) = status_event(status, account)? {
                    events.push(event);
                }
            }
        }
    }
    Ok(events)
}

fn message_event(
    message: &InboundMessage,
    account: &unified_core::AccountRef,
    peer_name: Option<&str>,
) -> Result<WebhookEvent> {
    let sent_at = parse_epoch(&message.timestamp);
    let conversation = ConversationId::new(message.from.clone());
    let raw = serde_json::to_value(message)?;

    if message.kind == "reaction" {
        if let Some(reaction) = &message.reaction {
            return Ok(WebhookEvent::Reaction(Reaction {
                account: account.clone(),
                conversation_id: conversation,
                provider_message_id: reaction.message_id.clone(),
                emoji: reaction.emoji.clone(),
                removed: reaction.emoji.is_none(),
                at: sent_at,
            }));
        }
    }

    let mut built = Message::inbound(account.clone(), conversation, message.from.clone())
        .with_provider_id(message.id.clone())
        .at(sent_at)
        .with_raw(raw);

    if let Some(name) = peer_name {
        built = built.with_peer_name(name);
    }

    let media = media_for(message);
    if let Some((kind, media)) = media {
        let mut attachment = Attachment::new(kind);
        attachment.provider_id = media.id.clone();
        attachment.mime_type = media.mime_type.clone();
        attachment.file_name = media.filename.clone();
        built = built.with_attachment(attachment);
        if let Some(caption) = &media.caption {
            built.text = Some(caption.clone());
        }
        return Ok(WebhookEvent::Message(built));
    }

    let text = match message.kind.as_str() {
        "text" => message.text.as_ref().map(|text| text.body.clone()),
        "button" => message
            .button
            .as_ref()
            .and_then(|button| button.text.clone()),
        "interactive" => message.interactive.as_ref().and_then(|interactive| {
            interactive
                .button_reply
                .as_ref()
                .and_then(|reply| reply.title.clone())
                .or_else(|| {
                    interactive
                        .list_reply
                        .as_ref()
                        .and_then(|reply| reply.title.clone())
                })
        }),
        _ => None,
    };

    if let Some(text) = text {
        return Ok(WebhookEvent::Message(built.with_text(text)));
    }

    if message.kind == "location" {
        if let Some(location) = &message.location {
            built = built
                .with_attachment(Attachment::new(AttachmentKind::Location))
                .with_kind(MessageKind::Media);
            if let Some(name) = &location.name {
                built.text = Some(name.clone());
            }
            return Ok(WebhookEvent::Message(built));
        }
    }

    Ok(WebhookEvent::Message(
        built.with_kind(MessageKind::Unsupported),
    ))
}

fn media_for(message: &InboundMessage) -> Option<(AttachmentKind, &MediaObject)> {
    let candidates = [
        (AttachmentKind::Image, message.image.as_ref()),
        (AttachmentKind::Video, message.video.as_ref()),
        (AttachmentKind::Audio, message.audio.as_ref()),
        (AttachmentKind::Document, message.document.as_ref()),
        (AttachmentKind::Sticker, message.sticker.as_ref()),
    ];
    for (kind, media) in candidates {
        if let Some(media) = media {
            let kind = match kind {
                AttachmentKind::Audio if media.voice == Some(true) => AttachmentKind::Voice,
                other => other,
            };
            return Some((kind, media));
        }
    }
    None
}

fn status_event(
    status: &StatusPayload,
    account: &unified_core::AccountRef,
) -> Result<Option<WebhookEvent>> {
    let mapped = match status.status.as_str() {
        "sent" => DeliveryStatus::Sent,
        "delivered" => DeliveryStatus::Delivered,
        "read" => DeliveryStatus::Read,
        "failed" => DeliveryStatus::Failed,
        // `deleted` and anything new carry no state this build tracks.
        _ => return Ok(None),
    };
    let error = status.errors.first().map(|error| {
        let mut parts = Vec::new();
        if let Some(code) = error.code {
            parts.push(format!("{code}"));
        }
        if let Some(title) = &error.title {
            parts.push(title.clone());
        }
        if let Some(message) = &error.message {
            parts.push(message.clone());
        }
        parts.join(": ")
    });

    Ok(Some(WebhookEvent::Status(StatusUpdate {
        account: account.clone(),
        provider_message_id: status.id.clone(),
        status: mapped,
        at: status
            .timestamp
            .as_deref()
            .map(parse_epoch)
            .unwrap_or_else(Utc::now),
        error,
    })))
}

fn parse_epoch(value: &str) -> DateTime<Utc> {
    value
        .parse::<i64>()
        .ok()
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .unwrap_or_else(Utc::now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unified_core::domain::ChannelId;
    use unified_core::ids::AccountId;
    use unified_core::{AccountRef, Direction};

    fn binding() -> AccountBinding {
        AccountBinding {
            account: AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), "123456123456"),
            config: crate::api::WhatsAppConfig::new("123456123456", "token", "secret", "verify"),
        }
    }

    fn payload(json: &str) -> WebhookPayload {
        serde_json::from_str(json).expect("fixture parses")
    }

    #[test]
    fn text_message_becomes_an_inbound_event() {
        let payload = payload(include_str!("../tests/fixtures/whatsapp_text.json"));
        let events = events(&payload, &[binding()]).unwrap();
        assert_eq!(events.len(), 1);
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Inbound);
                assert_eq!(message.provider_id, "wamid.TESTTEXT");
                assert_eq!(message.peer_id, "201000000000");
                assert_eq!(message.peer_name.as_deref(), Some("Ahmed"));
                assert_eq!(message.text.as_deref(), Some("hello from the fixture"));
                assert_eq!(message.account.account_id, AccountId::new("acc"));
                assert!(message.raw.is_some());
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn media_message_gets_an_attachment() {
        let payload = payload(include_str!("../tests/fixtures/whatsapp_image.json"));
        let events = events(&payload, &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.kind, MessageKind::Media);
                assert_eq!(message.attachments.len(), 1);
                assert_eq!(message.attachments[0].kind, AttachmentKind::Image);
                assert_eq!(
                    message.attachments[0].provider_id.as_deref(),
                    Some("media-id-1")
                );
                assert_eq!(message.text.as_deref(), Some("a caption"));
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn statuses_and_reactions_are_recognized() {
        let payload = payload(include_str!("../tests/fixtures/whatsapp_status.json"));
        let events = events(&payload, &[binding()]).unwrap();
        assert_eq!(events.len(), 2);
        // Event order inside one payload is not part of the contract, so look each up.
        let status = events
            .iter()
            .find_map(|event| match event {
                WebhookEvent::Status(update) => Some(update),
                _ => None,
            })
            .expect("a status event");
        assert_eq!(status.status, DeliveryStatus::Delivered);
        assert_eq!(status.provider_message_id, "wamid.OUT1");

        let reaction = events
            .iter()
            .find_map(|event| match event {
                WebhookEvent::Reaction(reaction) => Some(reaction),
                _ => None,
            })
            .expect("a reaction event");
        assert_eq!(reaction.provider_message_id, "wamid.IN1");
        assert_eq!(reaction.emoji.as_deref(), Some("👍"));
        assert!(!reaction.removed);
    }

    #[test]
    fn unconfigured_numbers_are_reported_not_dropped() {
        let mut other = binding();
        other.config.phone_number_id = "999".to_owned();
        let payload = payload(include_str!("../tests/fixtures/whatsapp_text.json"));
        let events = events(&payload, &[other]).unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            WebhookEvent::Unknown {
                account_external_id: Some(id),
                ..
            } if id == "123456123456"
        ));
    }

    #[test]
    fn other_objects_are_unknown() {
        let payload = payload(r#"{"object":"page","entry":[]}"#);
        let events = events(&payload, &[binding()]).unwrap();
        assert!(matches!(events[0], WebhookEvent::Unknown { .. }));
    }
}
