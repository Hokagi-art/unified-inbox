//! The [`Channel`] implementation for the Telegram Bot API.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;

use unified_core::channel::{
    Channel, ChannelCapabilities, MediaLocation, OutboundBody, ReactionReceipt, ReactionRequest,
    SendReceipt, SendRequest, WebhookOutcome, WebhookRequest,
};
use unified_core::domain::{AccountRef, ChannelId, DeliveryStatus};
use unified_core::transport::HttpTransport;
use unified_core::webhook::verify_secret_token;
use unified_core::{Error, Result};

use crate::api::{self, BotConfig};
use crate::limits;
use crate::webhook::{self, Update};

/// Header Telegram sends the webhook `secret_token` in.
pub const SECRET_TOKEN_HEADER: &str = "x-telegram-bot-api-secret-token";

/// One bot: the app's account plus its credentials.
#[derive(Clone, Debug)]
pub struct AccountBinding {
    /// The account.
    pub account: AccountRef,
    /// Bot credentials.
    pub config: BotConfig,
}

/// Telegram Bot API adapter.
#[derive(Clone, Debug)]
pub struct TelegramBotChannel {
    bindings: Vec<AccountBinding>,
    transport: Arc<dyn HttpTransport>,
}

impl TelegramBotChannel {
    /// Build an adapter over the given bots.
    pub fn new(bindings: Vec<AccountBinding>, transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            bindings,
            transport,
        }
    }

    /// Build an adapter for a single bot.
    pub fn single(
        account: AccountRef,
        config: BotConfig,
        transport: Arc<dyn HttpTransport>,
    ) -> Self {
        Self::new(vec![AccountBinding { account, config }], transport)
    }

    /// The configured bots.
    pub fn bindings(&self) -> &[AccountBinding] {
        &self.bindings
    }

    fn binding_for_account(&self, account: &AccountRef) -> Option<&AccountBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.account.account_id == account.account_id)
    }
}

#[async_trait]
impl Channel for TelegramBotChannel {
    fn id(&self) -> ChannelId {
        ChannelId::Telegram
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            supports_webhooks: true,
            supports_outbound: true,
            supports_media: true,
            supports_read_receipts: false,
            supports_reactions: true,
            reaction_emoji: api::REACTIONS,
            max_accounts: None,
            max_text_chars: Some(limits::MAX_TEXT_CHARS),
            outbound_window: None,
            requires_app_review: false,
            notes: "Telegram bots: no approval needed, no read receipts, and the Bot API never \
                    echoes the bot's own messages, so bot threads are inbound only. For a real \
                    user account use the TDLib adapter.",
        }
    }

    fn verify_webhook(&self, request: &WebhookRequest) -> Result<WebhookOutcome> {
        let provided = request.header(SECRET_TOKEN_HEADER);
        let authorized = self
            .bindings
            .iter()
            .any(|binding| verify_secret_token(&binding.config.secret_token, provided).is_ok());
        if !authorized {
            return Err(Error::SignatureMismatch);
        }

        let update: Update = request.json()?;
        let events = webhook::events(&[update], &self.bindings)?;
        if events.is_empty() {
            return Ok(WebhookOutcome::Ignored {
                reason: "update carries nothing this build models".to_owned(),
            });
        }
        Ok(WebhookOutcome::Events(events))
    }

    async fn send_reaction(&self, request: ReactionRequest) -> Result<ReactionReceipt> {
        let binding = self
            .binding_for_account(&request.account)
            .ok_or_else(|| Error::Auth(format!("no credentials for {}", request.account)))?;

        // Telegram names a message by a number, and only accepts emoji from its own set.
        let message_id: i64 = request.provider_message_id.parse().map_err(|_| {
            Error::InvalidPayload(format!(
                "Telegram message id {} is not a number",
                request.provider_message_id
            ))
        })?;

        if let Some(emoji) = request.emoji.as_deref() {
            if !api::REACTIONS.contains(&emoji) {
                return Err(Error::Unsupported(format!(
                    "Telegram does not accept {emoji} as a reaction"
                )));
            }
        }

        let payload = api::reaction_payload(&request.peer_id, message_id, request.emoji.as_deref());

        let response = self
            .transport
            .post_json(&binding.config.set_message_reaction_url(), None, &payload)
            .await?;

        if response.get("ok").and_then(|ok| ok.as_bool()) == Some(false) {
            let description = response
                .get("description")
                .and_then(|value| value.as_str())
                .unwrap_or("Telegram refused the reaction");
            return Err(Error::InvalidPayload(description.to_owned()));
        }

        Ok(ReactionReceipt {
            sent_at: Utc::now(),
        })
    }

    /// Turn a Telegram file id into a downloadable URL.
    ///
    /// Telegram keeps the bytes behind a second call: the message names a file id, `getFile` answers
    /// with a path, and that path is only good for this bot. Both halves are here, so the caller
    /// gets one URL and one credential.
    async fn locate_media(
        &self,
        account: &AccountRef,
        provider_id: &str,
    ) -> Result<MediaLocation> {
        let binding = self
            .binding_for_account(account)
            .ok_or_else(|| Error::Auth(format!("no credentials for {account}")))?;
        let response = self
            .transport
            .post_json(
                &binding.config.get_file_url(),
                None,
                &serde_json::json!({ "file_id": provider_id }),
            )
            .await?;
        let file_path = response
            .get("result")
            .and_then(|result| result.get("file_path"))
            .and_then(|path| path.as_str())
            .filter(|path| !path.is_empty())
            .ok_or_else(|| Error::InvalidPayload("getFile returned no file_path".to_owned()))?;
        Ok(MediaLocation {
            url: binding.config.file_url(file_path),
            // The bot token is part of the URL Telegram serves files from, so no header is needed.
            bearer: None,
        })
    }

    async fn send(&self, request: SendRequest) -> Result<SendReceipt> {
        let binding = self
            .binding_for_account(&request.account)
            .ok_or_else(|| Error::Auth(format!("no credentials for {}", request.account)))?;

        let payload = match &request.body {
            OutboundBody::Text(text) => api::text_payload(&request.peer_id, text),
            OutboundBody::Media {
                attachment,
                caption,
            } => {
                let file_id = attachment.provider_id.as_deref().ok_or_else(|| {
                    Error::InvalidPayload(
                        "Telegram sends media that is already on Telegram, by file id".to_owned(),
                    )
                })?;
                api::document_payload(&request.peer_id, file_id, caption.as_deref())
            }
        };

        let response = self
            .transport
            .post_json(&binding.config.send_message_url(), None, &payload)
            .await?;

        if response.get("ok").and_then(|ok| ok.as_bool()) == Some(false) {
            let description = response
                .get("description")
                .and_then(|value| value.as_str())
                .unwrap_or("Telegram refused the message");
            // The error code decides whether trying again can ever help. A revoked or wrong token
            // (401) and a forbidden bot (403) will refuse the same request forever, so they are an
            // auth failure and the caller must stop retrying. A bad request (400) is a payload the
            // provider will not take. Everything else, including 429, is worth another attempt.
            let code = response.get("error_code").and_then(|code| code.as_i64());
            return Err(match code {
                Some(401) | Some(403) => Error::Auth(description.to_owned()),
                Some(400) => Error::InvalidPayload(description.to_owned()),
                _ => Error::Transport(description.to_owned()),
            });
        }

        let provider_message_id = response
            .get("result")
            .and_then(|result| result.get("message_id"))
            .and_then(|id| id.as_i64())
            .map(|id| id.to_string())
            .ok_or_else(|| {
                Error::InvalidPayload("Telegram response had no result.message_id".to_owned())
            })?;

        Ok(SendReceipt {
            provider_message_id,
            sent_at: Utc::now(),
            status: DeliveryStatus::Sent,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use serde_json::{json, Value};
    use unified_core::ids::{AccountId, ConversationId};
    use unified_core::AccountRef;

    #[derive(Debug)]
    struct FakeTransport {
        posts: Mutex<Vec<(String, Option<String>, Value)>>,
        response: Value,
    }

    impl FakeTransport {
        fn new(response: Value) -> Self {
            Self {
                posts: Mutex::new(Vec::new()),
                response,
            }
        }
    }

    #[async_trait]
    impl HttpTransport for FakeTransport {
        async fn post_json(&self, url: &str, bearer: Option<&str>, body: &Value) -> Result<Value> {
            self.posts.lock().unwrap().push((
                url.to_owned(),
                bearer.map(str::to_owned),
                body.clone(),
            ));
            Ok(self.response.clone())
        }

        async fn get_json(&self, _url: &str, _bearer: Option<&str>) -> Result<Value> {
            Ok(self.response.clone())
        }
    }

    fn account() -> AccountRef {
        AccountRef::new(ChannelId::Telegram, AccountId::new("acc"), "bot-1")
    }

    fn channel(transport: Arc<FakeTransport>) -> TelegramBotChannel {
        TelegramBotChannel::single(
            account(),
            BotConfig::new("123:abc", "hook-secret").with_bot_user_id(999),
            transport,
        )
    }

    fn update_body() -> &'static str {
        // The Bot API posts a single update object in webhook mode.
        r#"{
          "update_id": 1,
          "message": {
            "message_id": 101,
            "from": { "id": 555000111, "is_bot": false, "first_name": "Ahmed" },
            "chat": { "id": 555000111, "type": "private", "first_name": "Ahmed" },
            "date": 1766400000,
            "text": "hi from telegram"
          }
        }"#
    }

    #[test]
    fn a_photo_file_id_becomes_a_url_the_bot_can_download() {
        // getFile is the second half of a Telegram photo: the message carries a file id, and the
        // bytes are behind the path this call answers with.
        let transport = Arc::new(FakeTransport::new(json!({
            "ok": true,
            "result": { "file_id": "AgACAgQAAx", "file_path": "photos/file_7.jpg" }
        })));
        let channel = channel(transport.clone());

        let location = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { channel.locate_media(&account(), "AgACAgQAAx").await })
            .expect("getFile answers with a path");

        assert_eq!(
            location.url,
            "https://api.telegram.org/file/bot123:abc/photos/file_7.jpg"
        );
        assert_eq!(location.bearer, None, "the token is part of the URL");
        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert!(posts[0].0.ends_with("/getFile"), "the call is getFile");
        assert_eq!(posts[0].2["file_id"], json!("AgACAgQAAx"));
    }

    #[test]
    fn a_file_id_telegram_refuses_is_an_error_not_an_empty_picture() {
        let transport = Arc::new(FakeTransport::new(json!({ "ok": true, "result": {} })));
        let channel = channel(transport);
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { channel.locate_media(&account(), "gone").await })
            .expect_err("no path is a failure");
        assert!(
            error.to_string().contains("file_path"),
            "the error names what was missing: {error}"
        );
    }

    #[test]
    fn the_secret_token_header_is_required() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let channel = channel(transport);

        let unsigned = WebhookRequest::new("POST", "/v1/webhooks/telegram")
            .with_body(update_body().as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&unsigned),
            Err(Error::SignatureMismatch)
        ));

        let wrong = WebhookRequest::new("POST", "/v1/webhooks/telegram")
            .with_header(SECRET_TOKEN_HEADER, "nope")
            .with_body(update_body().as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&wrong),
            Err(Error::SignatureMismatch)
        ));

        let good = WebhookRequest::new("POST", "/v1/webhooks/telegram")
            .with_header(SECRET_TOKEN_HEADER, "hook-secret")
            .with_body(update_body().as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&good).unwrap(),
            WebhookOutcome::Events(events) if events.len() == 1
        ));
    }

    #[tokio::test]
    async fn send_posts_to_the_bot_endpoint() {
        let transport = Arc::new(FakeTransport::new(json!({
            "ok": true,
            "result": { "message_id": 202, "chat": { "id": 555000111 } }
        })));
        let receipt = channel(transport.clone())
            .send(SendRequest {
                account: account(),
                conversation_id: ConversationId::new("555000111"),
                peer_id: "555000111".to_owned(),
                body: OutboundBody::Text("hello".to_owned()),
                client_ref: None,
            })
            .await
            .unwrap();

        assert_eq!(receipt.provider_message_id, "202");
        let posts = transport.posts.lock().unwrap();
        assert!(posts[0].0.ends_with("/sendMessage"));
        assert_eq!(posts[0].2["chat_id"], "555000111");
    }

    #[tokio::test]
    async fn a_refused_send_is_an_error() {
        let transport = Arc::new(FakeTransport::new(json!({
            "ok": false,
            "description": "Forbidden: bot was blocked by the user"
        })));
        let result = channel(transport)
            .send(SendRequest {
                account: account(),
                conversation_id: ConversationId::new("1"),
                peer_id: "1".to_owned(),
                body: OutboundBody::Text("hello".to_owned()),
                client_ref: None,
            })
            .await;
        // No error_code in this fixture, so it is treated as worth another attempt.
        assert!(matches!(result, Err(Error::Transport(_))));
    }

    #[tokio::test]
    async fn mark_read_is_not_supported_by_the_bot_api() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let result = channel(transport).mark_read(&account(), "1").await;
        assert!(matches!(result, Err(Error::Unsupported(_))));
    }

    #[tokio::test]
    async fn a_reaction_calls_set_message_reaction() {
        let transport = Arc::new(FakeTransport::new(json!({ "ok": true })));
        channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("42"),
                peer_id: "42".to_owned(),
                provider_message_id: "77".to_owned(),
                emoji: Some("\u{1F44D}".to_owned()),
            })
            .await
            .unwrap();

        let posts = transport.posts.lock().unwrap();
        assert!(posts[0].0.ends_with("/setMessageReaction"));
        assert_eq!(posts[0].2["chat_id"], "42");
        assert_eq!(posts[0].2["message_id"], 77);
        assert_eq!(posts[0].2["reaction"][0]["type"], "emoji");
        assert_eq!(posts[0].2["reaction"][0]["emoji"], "\u{1F44D}");
    }

    #[tokio::test]
    async fn an_emoji_outside_the_telegram_set_is_refused_before_sending() {
        let transport = Arc::new(FakeTransport::new(json!({ "ok": true })));
        let result = channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("42"),
                peer_id: "42".to_owned(),
                provider_message_id: "77".to_owned(),
                emoji: Some("\u{1F600}".to_owned()),
            })
            .await;
        assert!(matches!(result, Err(Error::Unsupported(_))));
        assert!(transport.posts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_message_id_that_is_not_a_number_is_refused() {
        let transport = Arc::new(FakeTransport::new(json!({ "ok": true })));
        let result = channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("42"),
                peer_id: "42".to_owned(),
                provider_message_id: "mid-abc".to_owned(),
                emoji: Some("\u{1F44D}".to_owned()),
            })
            .await;
        assert!(matches!(result, Err(Error::InvalidPayload(_))));
        assert!(transport.posts.lock().unwrap().is_empty());
    }
}
