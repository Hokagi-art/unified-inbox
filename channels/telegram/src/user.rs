//! TDLib adapter for real Telegram user accounts.
//!
//! This is the one adapter in the project that can hold an unlimited number of accounts: each
//! account is a separate TDLib client with its own session directory, and Telegram does not
//! cap how many sessions a user may have.
//!
//! TDLib is asynchronous. `send_message` returns the `@extra` correlation id the app should
//! match against the `updateMessageSendSucceeded` update, which is where the real message id
//! arrives. The [`Channel`] implementation returns that correlation id with a `Queued` status
//! instead of pretending the send already finished.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use unified_core::channel::{
    Channel, ChannelCapabilities, OutboundBody, SendReceipt, SendRequest, WebhookOutcome,
    WebhookRequest,
};
use unified_core::domain::{
    AccountRef, ChannelId, DeliveryStatus, Direction, Message, MessageKind,
};
use unified_core::ids::ConversationId;
use unified_core::{Error, Result, WebhookEvent};

use crate::tdlib::{TdJsonClient, TdlibConfig};

/// One Telegram user account driven through TDLib.
pub struct TelegramUserChannel {
    account: AccountRef,
    config: TdlibConfig,
    client: Arc<TdJsonClient>,
    next_extra: AtomicU64,
}

impl fmt::Debug for TelegramUserChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramUserChannel")
            .field("account", &self.account)
            .field("config", &self.config)
            .finish()
    }
}

impl TelegramUserChannel {
    /// Wrap an existing TDLib client.
    pub fn new(account: AccountRef, config: TdlibConfig, client: Arc<TdJsonClient>) -> Self {
        Self {
            account,
            config,
            client,
            next_extra: AtomicU64::new(1),
        }
    }

    /// The account this client serves.
    pub fn account(&self) -> &AccountRef {
        &self.account
    }

    fn extra(&self) -> u64 {
        self.next_extra.fetch_add(1, Ordering::Relaxed)
    }

    /// Send TDLib its parameters. Call this first, then wait for `updateAuthorizationState`.
    pub fn set_parameters(&self) -> Result<u64> {
        let extra = self.extra();
        self.client.send(&self.config.parameters_request(extra))?;
        Ok(extra)
    }

    /// Submit the phone number in international format, for example `+201000000000`.
    pub fn submit_phone_number(&self, phone_number: &str) -> Result<u64> {
        let extra = self.extra();
        self.client.send(&json!({
            "@type": "setAuthenticationPhoneNumber",
            "@extra": extra.to_string(),
            "phone_number": phone_number,
            "settings": {
                "@type": "phoneNumberAuthenticationSettings",
                "allow_flash_call": false,
                "allow_missed_call": false,
                "is_current_phone_number": false,
                "has_unknown_phone_number": false,
            },
        }))?;
        Ok(extra)
    }

    /// Submit the login code Telegram sent.
    pub fn submit_code(&self, code: &str) -> Result<u64> {
        let extra = self.extra();
        self.client.send(&json!({
            "@type": "checkAuthenticationCode",
            "@extra": extra.to_string(),
            "code": code,
        }))?;
        Ok(extra)
    }

    /// Submit the two step verification password.
    pub fn submit_password(&self, password: &str) -> Result<u64> {
        let extra = self.extra();
        self.client.send(&json!({
            "@type": "checkAuthenticationPassword",
            "@extra": extra.to_string(),
            "password": password,
        }))?;
        Ok(extra)
    }

    /// Send a text message and return the correlation id.
    pub fn send_text(&self, chat_id: i64, text: &str) -> Result<u64> {
        let extra = self.extra();
        self.client.send(&json!({
            "@type": "sendMessage",
            "@extra": extra.to_string(),
            "chat_id": chat_id,
            "input_message_content": {
                "@type": "inputMessageText",
                "text": { "@type": "formattedText", "text": text },
            },
        }))?;
        Ok(extra)
    }

    /// Next update from TDLib, if one arrives inside the timeout.
    pub fn next_update(&self, timeout_secs: f64) -> Option<Value> {
        self.client.receive(timeout_secs)
    }

    /// Turn a TDLib update into a normalized event, when it is a message.
    ///
    /// Handles `updateNewMessage` and `updateMessageSendSucceeded`. TDLib reports the sender as
    /// a nested object, and a chat id rather than a peer id, which is why this cannot reuse the
    /// Bot API parser.
    pub fn parse_update(&self, update: &Value) -> Option<WebhookEvent> {
        let kind = update.get("@type").and_then(|value| value.as_str())?;
        let message = match kind {
            "updateNewMessage" | "updateMessageSendSucceeded" => update.get("message")?,
            _ => return None,
        };

        let chat_id = message.get("chat_id").and_then(Value::as_i64)?;
        let message_id = message.get("id").and_then(Value::as_i64)?;
        let date = message
            .get("date")
            .and_then(Value::as_i64)
            .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
            .unwrap_or_else(Utc::now);
        let is_outgoing = message
            .get("is_outgoing")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let content = message.get("content")?;
        let text = content
            .get("text")
            .and_then(|text| text.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned);

        let peer_id = chat_id.to_string();
        let conversation = ConversationId::new(peer_id.clone());
        let mut built = if is_outgoing {
            Message::outbound(self.account.clone(), conversation, peer_id)
        } else {
            Message::inbound(self.account.clone(), conversation, peer_id)
        }
        .with_provider_id(message_id.to_string())
        .at(date)
        .with_raw(message.clone());

        built = match text {
            Some(text) => built.with_text(text),
            None => built.with_kind(MessageKind::Unsupported),
        };

        Some(WebhookEvent::Message(built))
    }
}

#[async_trait]
impl Channel for TelegramUserChannel {
    fn id(&self) -> ChannelId {
        ChannelId::Telegram
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            supports_webhooks: false,
            supports_outbound: true,
            supports_media: true,
            supports_read_receipts: true,
            max_accounts: None,
            max_text_chars: Some(crate::limits::MAX_TEXT_CHARS),
            outbound_window: None,
            requires_app_review: false,
            notes: "Telegram user account through TDLib: unlimited accounts, no bot approval, \
                    updates arrive over the local client instead of a webhook. Needs the native \
                    tdjson library and an api_id/api_hash from my.telegram.org.",
        }
    }

    fn verify_webhook(&self, _request: &WebhookRequest) -> Result<WebhookOutcome> {
        Ok(WebhookOutcome::Ignored {
            reason: "TDLib delivers updates over the local client, not HTTP".to_owned(),
        })
    }

    async fn send(&self, request: SendRequest) -> Result<SendReceipt> {
        if request.account.account_id != self.account.account_id {
            return Err(Error::Auth(format!(
                "this client serves {}, not {}",
                self.account, request.account
            )));
        }

        let chat_id = request
            .peer_id
            .parse::<i64>()
            .map_err(|_| Error::InvalidPayload("Telegram chat ids are numbers".to_owned()))?;

        let text = match &request.body {
            OutboundBody::Text(text) => text.clone(),
            OutboundBody::Media { .. } => {
                return Err(Error::Unsupported(
                    "TDLib media sends are not wired up yet; text only in this build".to_owned(),
                ))
            }
        };

        let extra = self.send_text(chat_id, &text)?;

        Ok(SendReceipt {
            provider_message_id: format!("tdlib:{extra}"),
            sent_at: Utc::now(),
            status: DeliveryStatus::Queued,
        })
    }

    async fn mark_read(&self, account: &AccountRef, provider_message_id: &str) -> Result<()> {
        if account.account_id != self.account.account_id {
            return Err(Error::Auth(format!(
                "this client serves {}, not {account}",
                self.account
            )));
        }
        let message_id = provider_message_id
            .parse::<i64>()
            .map_err(|_| Error::InvalidPayload("Telegram message ids are numbers".to_owned()))?;
        self.client.send(&json!({
            "@type": "viewMessages",
            "chat_id": 0,
            "message_ids": [message_id],
            "force_read": true,
        }))?;
        Ok(())
    }
}

/// Direction of a parsed TDLib message, for callers that do not have the event in hand.
pub fn direction_of(update: &Value) -> Option<Direction> {
    update
        .get("message")
        .and_then(|message| message.get("is_outgoing"))
        .and_then(Value::as_bool)
        .map(|outgoing| {
            if outgoing {
                Direction::Outbound
            } else {
                Direction::Inbound
            }
        })
}
