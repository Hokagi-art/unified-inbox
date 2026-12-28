//! The [`Channel`] implementation for WhatsApp.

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

use crate::api::{self, WhatsAppConfig};
use crate::limits;
use crate::webhook::{self, WebhookPayload};

/// One configured phone number: the app's account plus the credentials for it.
#[derive(Clone, Debug)]
pub struct AccountBinding {
    /// The account this number belongs to.
    pub account: AccountRef,
    /// Credentials and ids.
    pub config: WhatsAppConfig,
}

/// WhatsApp Cloud API adapter.
///
/// One adapter can hold several numbers, which is how a user with a business number and a
/// test number sees both in one inbox. Inbound events are matched to a binding by
/// `metadata.phone_number_id`; outbound sends pick the binding by account id.
#[derive(Clone, Debug)]
pub struct WhatsAppChannel {
    bindings: Vec<AccountBinding>,
    transport: Arc<dyn HttpTransport>,
}

impl WhatsAppChannel {
    /// Build an adapter over the given numbers.
    pub fn new(bindings: Vec<AccountBinding>, transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            bindings,
            transport,
        }
    }

    /// Build an adapter for a single number.
    pub fn single(
        account: AccountRef,
        config: WhatsAppConfig,
        transport: Arc<dyn HttpTransport>,
    ) -> Self {
        Self::new(vec![AccountBinding { account, config }], transport)
    }

    /// The configured numbers.
    pub fn bindings(&self) -> &[AccountBinding] {
        &self.bindings
    }

    // Kept for the app crate, which routes inbound payloads by external id.
    #[allow(dead_code)]
    fn binding_for_external_id(&self, external_id: &str) -> Option<&AccountBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.config.phone_number_id == external_id)
    }

    fn binding_for_account(&self, account: &AccountRef) -> Option<&AccountBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.account.account_id == account.account_id)
    }
}

#[async_trait]
impl Channel for WhatsAppChannel {
    fn id(&self) -> ChannelId {
        ChannelId::WhatsApp
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            supports_webhooks: true,
            supports_outbound: true,
            supports_media: true,
            supports_read_receipts: true,
            supports_reactions: true,
            reaction_emoji: api::REACTIONS,
            max_accounts: None,
            max_text_chars: Some(limits::MAX_TEXT_CHARS),
            outbound_window: None,
            requires_app_review: true,
            notes: "Cloud API: free form replies for 24 hours after the user's last message, \
                    approved templates after that. Meta reviews the app before it can message \
                    people outside a test number.",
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
            let challenge = request.query_param("hub.challenge").unwrap_or_default();
            return Ok(WebhookOutcome::Challenge(challenge.to_owned()));
        }

        let signature = request
            .header("x-hub-signature-256")
            .ok_or(Error::SignatureMismatch)?;

        // Every number under one Meta app shares the app secret, but a user may have added
        // numbers from two apps, so try each configured secret.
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
        if payload.object != "whatsapp_business_account" {
            return Ok(WebhookOutcome::Ignored {
                reason: format!("object {} is not a WhatsApp payload", payload.object),
            });
        }

        let events = webhook::events(&payload, &self.bindings)?;
        if events.is_empty() {
            return Ok(WebhookOutcome::Ignored {
                reason: "no messages or statuses in the delivery".to_owned(),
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
            .get("messages")
            .and_then(|messages| messages.get(0))
            .and_then(|message| message.get("id"))
            .and_then(|id| id.as_str())
            .ok_or_else(|| {
                Error::InvalidPayload("WhatsApp response had no messages[0].id".to_owned())
            })?
            .to_owned();

        Ok(SendReceipt {
            provider_message_id,
            sent_at: Utc::now(),
            status: DeliveryStatus::Sent,
        })
    }

    /// Mark one inbound message read on WhatsApp.
    ///
    /// `provider_message_id` is the id the webhook carried for the message, not the sender: the
    /// Cloud API marks a message read, unlike Messenger and Instagram, which mark a conversation
    /// seen by recipient. A failure here is not worth interrupting a person for - the message is
    /// already on their screen - so the caller logs it and carries on.
    async fn mark_read(&self, account: &AccountRef, provider_message_id: &str) -> Result<()> {
        let binding = self
            .binding_for_account(account)
            .ok_or_else(|| Error::Auth(format!("no credentials for {account}")))?;

        self.transport
            .post_json(
                &binding.config.messages_url(),
                Some(&binding.config.access_token),
                &api::read_payload(provider_message_id),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use serde_json::{json, Value};
    use unified_core::channel::Channel;
    use unified_core::domain::Attachment;
    use unified_core::domain::AttachmentKind;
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

        fn calls(&self) -> usize {
            self.posts.lock().unwrap().len()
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
        AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), "123456123456")
    }

    fn channel(transport: Arc<FakeTransport>) -> WhatsAppChannel {
        WhatsAppChannel::single(
            account(),
            WhatsAppConfig::new("123456123456", "token-1", "app-secret", "verify-me"),
            transport,
        )
    }

    fn signed_request(body: &str) -> WebhookRequest {
        let signature = unified_core::webhook::hmac_sha256_hex(b"app-secret", body.as_bytes());
        WebhookRequest::new("POST", "/v1/webhooks/whatsapp")
            .with_header("x-hub-signature-256", format!("sha256={signature}"))
            .with_body(body.as_bytes().to_vec())
    }

    #[tokio::test]
    async fn mark_read_posts_the_documented_body() {
        let transport = Arc::new(FakeTransport::new(json!({ "success": true })));
        channel(transport.clone())
            .mark_read(&account(), "wamid.ABC123")
            .await
            .expect("the read call should succeed");
        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0, "https://graph.facebook.com/v21.0/123456123456/messages");
        assert_eq!(posts[0].2["messaging_product"], "whatsapp");
        assert_eq!(posts[0].2["status"], "read");
        assert_eq!(posts[0].2["message_id"], "wamid.ABC123");
        assert!(posts[0].2.get("to").is_none());
    }

    #[test]
    fn handshake_echoes_the_challenge() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let request = WebhookRequest::new("GET", "/v1/webhooks/whatsapp")
            .with_query("hub.mode", "subscribe")
            .with_query("hub.verify_token", "verify-me")
            .with_query("hub.challenge", "1158201444");

        match channel(transport).verify_webhook(&request).unwrap() {
            WebhookOutcome::Challenge(challenge) => assert_eq!(challenge, "1158201444"),
            other => panic!("expected a challenge, got {other:?}"),
        }
    }

    #[test]
    fn a_wrong_verify_token_is_refused() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let request = WebhookRequest::new("GET", "/v1/webhooks/whatsapp")
            .with_query("hub.mode", "subscribe")
            .with_query("hub.verify_token", "wrong")
            .with_query("hub.challenge", "1");
        assert!(matches!(
            channel(transport).verify_webhook(&request),
            Err(Error::SignatureMismatch)
        ));
    }

    #[test]
    fn unsigned_and_tampered_bodies_are_refused() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let body = include_str!("../tests/fixtures/whatsapp_text.json");
        let channel = channel(transport);

        let unsigned = WebhookRequest::new("POST", "/v1/webhooks/whatsapp")
            .with_body(body.as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&unsigned),
            Err(Error::SignatureMismatch)
        ));

        let tampered = WebhookRequest::new("POST", "/v1/webhooks/whatsapp")
            .with_header(
                "x-hub-signature-256",
                format!(
                    "sha256={}",
                    unified_core::webhook::hmac_sha256_hex(b"app-secret", b"something else")
                ),
            )
            .with_body(body.as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&tampered),
            Err(Error::SignatureMismatch)
        ));
    }

    #[test]
    fn a_signed_delivery_produces_events() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let body = include_str!("../tests/fixtures/whatsapp_text.json");
        match channel(transport)
            .verify_webhook(&signed_request(body))
            .unwrap()
        {
            WebhookOutcome::Events(events) => assert_eq!(events.len(), 1),
            other => panic!("expected events, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn send_posts_to_the_graph_endpoint() {
        let transport = Arc::new(FakeTransport::new(json!({
            "messaging_product": "whatsapp",
            "contacts": [{ "input": "201000000000", "wa_id": "201000000000" }],
            "messages": [{ "id": "wamid.SENT1", "message_status": "accepted" }]
        })));
        let receipt = channel(transport.clone())
            .send(SendRequest {
                account: account(),
                conversation_id: ConversationId::new("201000000000"),
                peer_id: "201000000000".to_owned(),
                body: OutboundBody::Text("hello".to_owned()),
                client_ref: Some("ref-1".to_owned()),
            })
            .await
            .unwrap();

        assert_eq!(receipt.provider_message_id, "wamid.SENT1");
        assert_eq!(receipt.status, DeliveryStatus::Sent);
        assert_eq!(transport.calls(), 1);
        let posts = transport.posts.lock().unwrap();
        assert_eq!(
            posts[0].0,
            "https://graph.facebook.com/v21.0/123456123456/messages"
        );
        assert_eq!(posts[0].1.as_deref(), Some("token-1"));
        assert_eq!(posts[0].2["text"]["body"], "hello");
    }

    #[tokio::test]
    async fn send_without_credentials_is_refused() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let stranger = AccountRef::new(ChannelId::WhatsApp, AccountId::new("other"), "999");
        let result = channel(transport.clone())
            .send(SendRequest {
                account: stranger,
                conversation_id: ConversationId::new("1"),
                peer_id: "1".to_owned(),
                body: OutboundBody::Text("hi".to_owned()),
                client_ref: None,
            })
            .await;
        assert!(matches!(result, Err(Error::Auth(_))));
        assert_eq!(transport.calls(), 0);
    }

    #[tokio::test]
    async fn media_send_uses_the_media_shape() {
        let transport = Arc::new(FakeTransport::new(json!({
            "messages": [{ "id": "wamid.SENT2" }]
        })));
        channel(transport.clone())
            .send(SendRequest {
                account: account(),
                conversation_id: ConversationId::new("201000000000"),
                peer_id: "201000000000".to_owned(),
                body: OutboundBody::Media {
                    attachment: Attachment::new(AttachmentKind::Image).with_provider_id("media-1"),
                    caption: Some("look".to_owned()),
                },
                client_ref: None,
            })
            .await
            .unwrap();

        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].2["type"], "image");
        assert_eq!(posts[0].2["image"]["id"], "media-1");
    }

    #[test]
    fn capabilities_match_the_provider_rules() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let capabilities = channel(transport).capabilities();
        assert!(capabilities.requires_app_review);
        assert_eq!(capabilities.max_text_chars, Some(4096));
        assert!(capabilities.supports_read_receipts);
    }

    #[tokio::test]
    async fn a_reaction_posts_the_reaction_shape() {
        let transport = Arc::new(FakeTransport::new(json!({
            "messaging_product": "whatsapp",
            "messages": [{ "id": "wamid.SENT1", "message_status": "accepted" }]
        })));
        channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("201000000000"),
                peer_id: "201000000000".to_owned(),
                provider_message_id: "wamid.IN1".to_owned(),
                emoji: Some("\u{1F44D}".to_owned()),
            })
            .await
            .unwrap();

        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].2["type"], "reaction");
        assert_eq!(posts[0].2["reaction"]["message_id"], "wamid.IN1");
        assert_eq!(posts[0].2["reaction"]["emoji"], "\u{1F44D}");
    }

    #[tokio::test]
    async fn taking_a_reaction_back_sends_an_empty_emoji() {
        let transport = Arc::new(FakeTransport::new(json!({
            "messages": [{ "id": "wamid.SENT2", "message_status": "accepted" }]
        })));
        channel(transport.clone())
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("201000000000"),
                peer_id: "201000000000".to_owned(),
                provider_message_id: "wamid.IN1".to_owned(),
                emoji: None,
            })
            .await
            .unwrap();

        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].2["reaction"]["emoji"], "");
    }

    #[test]
    fn reactions_are_offered_and_named() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let capabilities = channel(transport).capabilities();
        assert!(capabilities.supports_reactions);
        assert!(!capabilities.reaction_emoji.is_empty());
    }
}
