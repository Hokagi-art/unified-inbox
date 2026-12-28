//! The [`Channel`] implementation for Instagram.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;

use unified_core::channel::{
    Channel, ChannelCapabilities, OutboundBody, ReactionReceipt, ReactionRequest, SendReceipt,
    SendRequest, WebhookOutcome, WebhookRequest,
};
use unified_core::domain::{AccountRef, ChannelId, DeliveryStatus};
use unified_core::transport::HttpTransport;
use unified_core::webhook::{constant_time_eq_str, verify_hmac_sha256_hex};
use unified_core::{Error, Result};

use crate::api::{self, InstagramConfig};
use crate::limits;
use crate::webhook::{self, WebhookPayload};

/// One Instagram professional account: the app's account plus its credentials.
#[derive(Clone, Debug)]
pub struct AccountBinding {
    /// The account.
    pub account: AccountRef,
    /// Instagram credentials.
    pub config: InstagramConfig,
}

/// Instagram messaging adapter.
#[derive(Clone, Debug)]
pub struct InstagramChannel {
    bindings: Vec<AccountBinding>,
    transport: Arc<dyn HttpTransport>,
}

impl InstagramChannel {
    /// Build an adapter over the given accounts.
    pub fn new(bindings: Vec<AccountBinding>, transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            bindings,
            transport,
        }
    }

    /// Build an adapter for a single account.
    pub fn single(
        account: AccountRef,
        config: InstagramConfig,
        transport: Arc<dyn HttpTransport>,
    ) -> Self {
        Self::new(vec![AccountBinding { account, config }], transport)
    }

    /// The configured accounts.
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
impl Channel for InstagramChannel {
    fn id(&self) -> ChannelId {
        ChannelId::Instagram
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            supports_webhooks: true,
            supports_outbound: true,
            supports_media: true,
            // Instagram DMs take `sender_action: mark_seen`, the same call Messenger makes, but
            // this adapter does not make it yet. Claiming the capability while `mark_read` answers
            // `Unsupported` was a lie the app could only discover at the moment it tried to use it.
            supports_read_receipts: false,
            supports_reactions: true,
            reaction_emoji: api::REACTIONS,
            max_accounts: None,
            max_text_chars: Some(limits::MAX_TEXT_CHARS),
            outbound_window: None,
            requires_app_review: true,
            notes: "Instagram: needs a professional account linked to a Page and the \
                    instagram_business_manage_messages permission. Replies are limited to 24 \
                    hours after the person's last message. Read receipts arrive from the \
                    provider; this build does not send mark-seen calls.",
        }
    }

    fn verify_webhook(&self, request: &WebhookRequest) -> Result<WebhookOutcome> {
        if request.method == "GET" {
            if request.query_param("hub.mode") != Some("subscribe") {
                return Ok(WebhookOutcome::Ignored {
                    reason: "not a subscribe handshake".to_owned(),
                });
            }
            let provided = request.query_param("hub.verify_token").unwrap_or_default();
            let known = self
                .bindings
                .iter()
                .any(|binding| constant_time_eq_str(&binding.config.verify_token, provided));
            if !known {
                return Err(Error::SignatureMismatch);
            }
            return Ok(WebhookOutcome::Challenge(
                request
                    .query_param("hub.challenge")
                    .unwrap_or_default()
                    .to_owned(),
            ));
        }

        let signature = request
            .header("x-hub-signature-256")
            .ok_or(Error::SignatureMismatch)?;
        let verified = self.bindings.iter().any(|binding| {
            verify_hmac_sha256_hex(
                binding.config.app_secret.as_bytes(),
                &request.body,
                signature,
            )
            .is_ok()
        });
        if !verified {
            return Err(Error::SignatureMismatch);
        }

        let payload: WebhookPayload = request.json()?;
        if payload.object != "instagram" {
            return Ok(WebhookOutcome::Ignored {
                reason: format!("object {} is not an Instagram payload", payload.object),
            });
        }

        let events = webhook::events(&payload, &self.bindings)?;
        if events.is_empty() {
            return Ok(WebhookOutcome::Ignored {
                reason: "nothing this build models in the delivery".to_owned(),
            });
        }
        Ok(WebhookOutcome::Events(events))
    }

    async fn send_reaction(&self, request: ReactionRequest) -> Result<ReactionReceipt> {
        let binding = self
            .binding_for_account(&request.account)
            .ok_or_else(|| Error::Auth(format!("no credentials for {}", request.account)))?;

        let payload = api::reaction_payload(
            &request.peer_id,
            &request.provider_message_id,
            request.emoji.as_deref(),
        );

        self.transport
            .post_json(
                &binding.config.messages_url(),
                Some(&binding.config.access_token),
                &payload,
            )
            .await?;

        Ok(ReactionReceipt {
            sent_at: Utc::now(),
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
            } => api::media_payload(&request.peer_id, attachment, caption.as_deref())?,
        };

        let response = self
            .transport
            .post_json(
                &binding.config.messages_url(),
                Some(&binding.config.access_token),
                &payload,
            )
            .await?;

        let provider_message_id = response
            .get("message_id")
            .and_then(|id| id.as_str())
            .ok_or_else(|| {
                Error::InvalidPayload("Instagram response had no message_id".to_owned())
            })?
            .to_owned();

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
        AccountRef::new(ChannelId::Instagram, AccountId::new("acc"), "ig-1")
    }

    fn channel(transport: Arc<FakeTransport>) -> InstagramChannel {
        InstagramChannel::single(
            account(),
            InstagramConfig::new("ig-1", "ig-token", "app-secret", "verify-me"),
            transport,
        )
    }

    fn signed_request(body: &str) -> WebhookRequest {
        let signature = unified_core::webhook::hmac_sha256_hex(b"app-secret", body.as_bytes());
        WebhookRequest::new("POST", "/v1/webhooks/instagram")
            .with_header("x-hub-signature-256", format!("sha256={signature}"))
            .with_body(body.as_bytes().to_vec())
    }

    #[test]
    fn handshake_and_signature_checks() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let channel = channel(transport);

        let handshake = WebhookRequest::new("GET", "/v1/webhooks/instagram")
            .with_query("hub.mode", "subscribe")
            .with_query("hub.verify_token", "verify-me")
            .with_query("hub.challenge", "7");
        assert!(matches!(
            channel.verify_webhook(&handshake).unwrap(),
            WebhookOutcome::Challenge(challenge) if challenge == "7"
        ));

        let body = include_str!("../tests/fixtures/instagram_text.json");
        let unsigned = WebhookRequest::new("POST", "/v1/webhooks/instagram")
            .with_body(body.as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&unsigned),
            Err(Error::SignatureMismatch)
        ));
        assert!(matches!(
            channel.verify_webhook(&signed_request(body)).unwrap(),
            WebhookOutcome::Events(events) if events.len() == 1
        ));
    }

    #[tokio::test]
    async fn send_uses_the_instagram_endpoint() {
        let transport = Arc::new(FakeTransport::new(json!({ "message_id": "ig_sent_1" })));
        let receipt = channel(transport.clone())
            .send(SendRequest {
                account: account(),
                conversation_id: ConversationId::new("igsid-1"),
                peer_id: "igsid-1".to_owned(),
                body: OutboundBody::Text("hello".to_owned()),
                client_ref: None,
            })
            .await
            .unwrap();

        assert_eq!(receipt.provider_message_id, "ig_sent_1");
        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].0, "https://graph.facebook.com/v21.0/ig-1/messages");
        assert_eq!(posts[0].2["recipient"]["id"], "igsid-1");
        assert!(posts[0].2.get("messaging_type").is_none());
    }

    #[tokio::test]
    async fn mark_read_is_not_claimed() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let result = channel(transport).mark_read(&account(), "igsid-1").await;
        assert!(matches!(result, Err(Error::Unsupported(_))));
    }

    #[tokio::test]
    async fn a_reaction_names_the_message_it_reacts_to() {
        let transport = Arc::new(FakeTransport::new(json!({ "success": true })));
        channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("psid-1"),
                peer_id: "psid-1".to_owned(),
                provider_message_id: "mid.IN1".to_owned(),
                emoji: Some("\u{2764}\u{FE0F}".to_owned()),
            })
            .await
            .unwrap();

        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].2["sender_action"], "react");
        assert_eq!(posts[0].2["payload"]["message_id"], "mid.IN1");
        assert_eq!(posts[0].2["payload"]["reaction"], "\u{2764}\u{FE0F}");
    }

    #[tokio::test]
    async fn taking_a_reaction_back_asks_for_unreact() {
        let transport = Arc::new(FakeTransport::new(json!({ "success": true })));
        channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("psid-1"),
                peer_id: "psid-1".to_owned(),
                provider_message_id: "mid.IN1".to_owned(),
                emoji: None,
            })
            .await
            .unwrap();

        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].2["sender_action"], "unreact");
        assert_eq!(posts[0].2["payload"]["message_id"], "mid.IN1");
    }
}
