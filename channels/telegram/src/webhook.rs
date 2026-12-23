//! Bot API update payloads and conversion to normalized events.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use unified_core::domain::{
    Attachment, AttachmentKind, Direction, Message as DomainMessage, MessageKind,
};
use unified_core::ids::ConversationId;
use unified_core::{Result, WebhookEvent};

use crate::channel::AccountBinding;

/// One Bot API update.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Update {
    /// Monotonic update id.
    pub update_id: i64,
    /// A new message.
    pub message: Option<Message>,
    /// An edited message.
    pub edited_message: Option<Message>,
    /// A button press.
    pub callback_query: Option<CallbackQuery>,
}

/// A Telegram message.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Message {
    /// Message id inside the chat.
    pub message_id: i64,
    /// Sender, absent for channel posts.
    pub from: Option<User>,
    /// The chat.
    pub chat: Chat,
    /// Unix seconds.
    pub date: i64,
    /// Text body.
    pub text: Option<String>,
    /// Caption for media.
    pub caption: Option<String>,
    /// Photo sizes, smallest first.
    #[serde(default)]
    pub photo: Vec<PhotoSize>,
    /// Document.
    pub document: Option<Document>,
    /// Voice note.
    pub voice: Option<Voice>,
    /// Audio file.
    pub audio: Option<Audio>,
    /// Video.
    pub video: Option<Video>,
    /// Sticker.
    pub sticker: Option<Sticker>,
    /// Shared location.
    pub location: Option<Location>,
}

/// A Telegram user.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct User {
    /// User id.
    pub id: i64,
    /// True for bots.
    #[serde(default)]
    pub is_bot: bool,
    /// First name.
    pub first_name: Option<String>,
    /// Username without the `@`.
    pub username: Option<String>,
}

/// A Telegram chat.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Chat {
    /// Chat id. Negative for groups and channels.
    pub id: i64,
    /// `private`, `group`, `supergroup` or `channel`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Group or channel title.
    pub title: Option<String>,
    /// Username, for public chats.
    pub username: Option<String>,
    /// First name, for private chats.
    pub first_name: Option<String>,
}

/// One size of a photo.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PhotoSize {
    /// File id, used to fetch the bytes.
    pub file_id: String,
    /// Width.
    pub width: i64,
    /// Height.
    pub height: i64,
    /// Size in bytes.
    pub file_size: Option<i64>,
}

/// A document.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Document {
    /// File id.
    pub file_id: String,
    /// Original file name.
    pub file_name: Option<String>,
    /// MIME type.
    pub mime_type: Option<String>,
    /// Size in bytes.
    pub file_size: Option<i64>,
}

/// A voice note.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Voice {
    /// File id.
    pub file_id: String,
    /// Duration in seconds.
    pub duration: i64,
    /// MIME type.
    pub mime_type: Option<String>,
    /// Size in bytes.
    pub file_size: Option<i64>,
}

/// An audio file.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Audio {
    /// File id.
    pub file_id: String,
    /// Duration in seconds.
    pub duration: i64,
    /// MIME type.
    pub mime_type: Option<String>,
    /// Size in bytes.
    pub file_size: Option<i64>,
}

/// A video.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Video {
    /// File id.
    pub file_id: String,
    /// Duration in seconds.
    pub duration: i64,
    /// MIME type.
    pub mime_type: Option<String>,
    /// Size in bytes.
    pub file_size: Option<i64>,
}

/// A sticker.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sticker {
    /// File id.
    pub file_id: String,
    /// Emoji the sticker represents.
    pub emoji: Option<String>,
    /// True for animated stickers.
    #[serde(default)]
    pub is_animated: bool,
}

/// A shared location.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Location {
    /// Latitude.
    pub latitude: f64,
    /// Longitude.
    pub longitude: f64,
}

/// A callback query from an inline button.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CallbackQuery {
    /// Query id.
    pub id: String,
    /// Who pressed it.
    pub from: User,
    /// The data attached to the button.
    pub data: Option<String>,
}

/// Convert updates into events for the matching accounts.
///
/// A Bot API account only ever sees inbound traffic, so every message here is inbound.
pub fn events(updates: &[Update], bindings: &[AccountBinding]) -> Result<Vec<WebhookEvent>> {
    let mut events = Vec::new();
    for update in updates {
        if let Some(message) = update.message.as_ref().or(update.edited_message.as_ref()) {
            let binding = bindings.iter().find(|binding| {
                binding
                    .config
                    .bot_user_id
                    .map(|id| message_is_for_bot(message, id))
                    .unwrap_or(true)
            });
            let Some(binding) = binding else {
                events.push(WebhookEvent::Unknown {
                    account_external_id: bindings
                        .first()
                        .map(|binding| binding.account.external_id.clone()),
                    kind: "message".to_owned(),
                });
                continue;
            };
            events.push(WebhookEvent::Message(to_domain(message, binding)?));
            continue;
        }
        if let Some(query) = &update.callback_query {
            events.push(WebhookEvent::Unknown {
                account_external_id: bindings
                    .first()
                    .map(|binding| binding.account.external_id.clone()),
                kind: format!("callback_query:{}", query.id),
            });
        }
    }
    Ok(events)
}

fn message_is_for_bot(message: &Message, bot_user_id: i64) -> bool {
    message
        .from
        .as_ref()
        .map(|from| from.id != bot_user_id)
        .unwrap_or(true)
}

fn to_domain(message: &Message, binding: &AccountBinding) -> Result<DomainMessage> {
    let at = DateTime::from_timestamp(message.date, 0).unwrap_or_else(Utc::now);
    let peer_id = message.chat.id.to_string();
    let conversation = ConversationId::new(peer_id.clone());
    let raw = serde_json::to_value(message)?;

    let mut built = DomainMessage::inbound(binding.account.clone(), conversation, peer_id)
        .with_provider_id(message.message_id.to_string())
        .at(at)
        .with_raw(raw);

    if let Some(name) = message
        .chat
        .title
        .clone()
        .or_else(|| message.chat.first_name.clone())
        .or_else(|| {
            message
                .from
                .as_ref()
                .and_then(|from| from.first_name.clone())
        })
    {
        built = built.with_peer_name(name);
    }

    if let Some(attachment) = attachment_for(message) {
        built = built.with_attachment(attachment);
    }

    let text = message.text.clone().or_else(|| message.caption.clone());
    built = match text {
        Some(text) => built.with_text(text),
        None if !built.attachments.is_empty() => built,
        None => built.with_kind(MessageKind::Unsupported),
    };

    debug_assert_eq!(built.direction, Direction::Inbound);
    Ok(built)
}

fn attachment_for(message: &Message) -> Option<Attachment> {
    if let Some(photo) = message.photo.last() {
        let mut attachment =
            Attachment::new(AttachmentKind::Image).with_provider_id(&photo.file_id);
        attachment.size_bytes = photo.file_size.map(|size| size as u64);
        return Some(attachment);
    }
    if let Some(document) = &message.document {
        let mut attachment =
            Attachment::new(AttachmentKind::Document).with_provider_id(&document.file_id);
        attachment.mime_type = document.mime_type.clone();
        attachment.file_name = document.file_name.clone();
        attachment.size_bytes = document.file_size.map(|size| size as u64);
        return Some(attachment);
    }
    if let Some(voice) = &message.voice {
        let mut attachment =
            Attachment::new(AttachmentKind::Voice).with_provider_id(&voice.file_id);
        attachment.mime_type = voice.mime_type.clone();
        attachment.size_bytes = voice.file_size.map(|size| size as u64);
        return Some(attachment);
    }
    if let Some(audio) = &message.audio {
        let mut attachment =
            Attachment::new(AttachmentKind::Audio).with_provider_id(&audio.file_id);
        attachment.mime_type = audio.mime_type.clone();
        attachment.size_bytes = audio.file_size.map(|size| size as u64);
        return Some(attachment);
    }
    if let Some(video) = &message.video {
        let mut attachment =
            Attachment::new(AttachmentKind::Video).with_provider_id(&video.file_id);
        attachment.mime_type = video.mime_type.clone();
        attachment.size_bytes = video.file_size.map(|size| size as u64);
        return Some(attachment);
    }
    if let Some(sticker) = &message.sticker {
        return Some(Attachment::new(AttachmentKind::Sticker).with_provider_id(&sticker.file_id));
    }
    if message.location.is_some() {
        return Some(Attachment::new(AttachmentKind::Location));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use unified_core::domain::ChannelId;
    use unified_core::ids::AccountId;
    use unified_core::AccountRef;

    fn binding() -> AccountBinding {
        AccountBinding {
            account: AccountRef::new(ChannelId::Telegram, AccountId::new("acc"), "bot-1"),
            config: crate::api::BotConfig::new("123:abc", "secret").with_bot_user_id(999),
        }
    }

    fn updates(json: &str) -> Vec<Update> {
        serde_json::from_str(json).expect("fixture parses")
    }

    #[test]
    fn a_text_update_becomes_a_message() {
        let events = events(
            &updates(include_str!("../tests/fixtures/telegram_text.json")),
            &[binding()],
        )
        .unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.direction, Direction::Inbound);
                assert_eq!(message.peer_id, "555000111");
                assert_eq!(message.provider_id, "101");
                assert_eq!(message.text.as_deref(), Some("hi from telegram"));
                assert_eq!(message.peer_name.as_deref(), Some("Ahmed"));
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn a_photo_keeps_the_largest_size() {
        let raw = r#"[{
          "update_id": 2,
          "message": {
            "message_id": 102,
            "from": { "id": 555000111, "is_bot": false, "first_name": "Ahmed" },
            "chat": { "id": 555000111, "type": "private", "first_name": "Ahmed" },
            "date": 1766400000,
            "photo": [
              { "file_id": "small", "width": 90, "height": 90, "file_size": 1000 },
              { "file_id": "large", "width": 1280, "height": 1280, "file_size": 90000 }
            ]
          }
        }]"#;
        let events = events(&updates(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(message.kind, MessageKind::Media);
                assert_eq!(message.attachments[0].provider_id.as_deref(), Some("large"));
                assert_eq!(message.attachments[0].size_bytes, Some(90000));
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn documents_keep_their_name_and_type() {
        let raw = r#"[{
          "update_id": 3,
          "message": {
            "message_id": 103,
            "chat": { "id": -100123, "type": "supergroup", "title": "Team" },
            "date": 1766400000,
            "document": {
              "file_id": "doc-1",
              "file_name": "report.pdf",
              "mime_type": "application/pdf",
              "file_size": 12345
            }
          }
        }]"#;
        let events = events(&updates(raw), &[binding()]).unwrap();
        match &events[0] {
            WebhookEvent::Message(message) => {
                assert_eq!(
                    message.attachments[0].file_name.as_deref(),
                    Some("report.pdf")
                );
                assert_eq!(message.peer_name.as_deref(), Some("Team"));
                assert_eq!(message.peer_id, "-100123");
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn callback_queries_are_reported_as_unknown() {
        let raw = r#"[{
          "update_id": 4,
          "callback_query": { "id": "cb-1", "from": { "id": 1, "is_bot": false }, "data": "yes" }
        }]"#;
        let events = events(&updates(raw), &[binding()]).unwrap();
        assert!(matches!(events[0], WebhookEvent::Unknown { .. }));
    }
}
