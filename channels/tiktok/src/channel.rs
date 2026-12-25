//! The [`Channel`] implementation for TikTok.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;

use unified_core::channel::{
    Channel, ChannelCapabilities, OutboundBody, SendReceipt, SendRequest, WebhookOutcome,
    WebhookRequest,
};
use unified_core::domain::{AccountRef, ChannelId, DeliveryStatus};
use unified_core::transport::HttpTransport;
use unified_core::webhook::verify_tiktok_signature;
use unified_core::{Error, Result};

use crate::api::{self, TikTokConfig};
use crate::limits;
use crate::webhook::{self, TikTokWebhook};

/// Header TikTok signs deliveries with. Confirm the name against your app's documentation;
/// it is one constant so the check is one edit.
pub const SIGNATURE_HEADER: &str = "tiktok-signature";

/// How old a signed delivery may be before it is refused.
pub const MAX_SIGNATURE_AGE_SECONDS: i64 = 300;

/// One business account: the app's account plus its credentials.
#[derive(Clone, Debug)]
pub struct AccountBinding {
    /// The account.
    pub account: AccountRef,
    /// TikTok credentials and the send endpoint.
    pub config: TikTokConfig,
}

/// TikTok Business Messaging adapter.
#[derive(Clone, Debug)]
pub struct TikTokChannel {
    bindings: Vec<AccountBinding>,
    transport: Arc<dyn HttpTransport>,
}

impl TikTokChannel {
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
        config: TikTokConfig,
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
impl Channel for TikTokChannel {
    fn id(&self) -> ChannelId {
        ChannelId::TikTok
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            supports_webhooks: true,
            supports_outbound: true,
            supports_media: true,
            supports_read_receipts: false,
            supports_reactions: false,
            reaction_emoji: &[],
            max_accounts: None,
            max_text_chars: Some(limits::MAX_TEXT_CHARS),
            outbound_window: Some(limits::outbound_window()),
            requires_app_review: true,
            notes: "TikTok Business Messaging: access is request only, and outbound sends are \
                    capped at 10 messages per conversation per 48 hours. The send endpoint is \
                    configuration, not a constant; see docs/channels/tiktok.md.",
        }
    }

    fn verify_webhook(&self, request: &WebhookRequest) -> Result<WebhookOutcome> {
        let signature = request
            .header(SIGNATURE_HEADER)
            .ok_or(Error::SignatureMismatch)?;

        // Every configured app secret is tried, because one installation may hold accounts
        // from more than one TikTok app.
        let mut accepted: Option<i64> = None;
        for binding in &self.bindings {
            if let Ok(timestamp) = verify_tiktok_signature(
                binding.config.app_secret.as_bytes(),
                &request.body,
                signature,
            ) {
                accepted = timestamp.parse::<i64>().ok();
                break;
            }
        }
        let Some(timestamp) = accepted else {
            return Err(Error::SignatureMismatch);
        };
        if (Utc::now().timestamp() - timestamp).abs() > MAX_SIGNATURE_AGE_SECONDS {
            return Err(Error::SignatureMismatch);
        }

        let payload: TikTokWebhook = request.json()?;
        let events = webhook::events(&payload, &self.bindings)?;
        if events.is_empty() {
            return Ok(WebhookOutcome::Ignored {
                reason: "nothing this build models in the delivery".to_owned(),
            });
        }
        Ok(WebhookOutcome::Events(events))
    }

    async fn send(&self, request: SendRequest) -> Result<SendReceipt> {
        let binding = self
            .binding_for_account(&request.account)
            .ok_or_else(|| Error::Auth(format!("no credentials for {}", request.account)))?;

        let payload = match &request.body {
            OutboundBody::Text(text) => {
                api::text_payload(&binding.config.business_id, &request.peer_id, text)
            }
            OutboundBody::Media {
                attachment,
                caption,
            } => api::media_payload(
                &binding.config.business_id,
                &request.peer_id,
                attachment,
                caption.as_deref(),
            )?,
        };

        let response = self
            .transport
            .post_json(
                &binding.config.send_message_url,
                Some(&binding.config.access_token),
                &payload,
            )
            .await?;

        let provider_message_id = api::extract_message_id(&response)
            .ok_or_else(|| Error::InvalidPayload("TikTok response had no message id".to_owned()))?;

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
    use unified_core::channel::ReactionRequest;

    use serde_json::{json, Value};
    use unified_core::ids::{AccountId, ConversationId};
    use unified_core::webhook::hmac_sha256_base64;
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
        AccountRef::new(ChannelId::TikTok, AccountId::new("acc"), "biz-1")
    }

    fn channel(transport: Arc<FakeTransport>) -> TikTokChannel {
        TikTokChannel::single(
            account(),
            TikTokConfig::new(
                "biz-1",
                "tt-token",
                "tt-secret",
                "https://example.invalid/send",
            )
            .unwrap(),
            transport,
        )
    }

    fn signed_request(body: &str, timestamp: i64) -> WebhookRequest {
        let signed = format!("{timestamp}.{body}");
        let signature = hmac_sha256_base64(b"tt-secret", signed.as_bytes());
        WebhookRequest::new("POST", "/v1/webhooks/tiktok")
            .with_header(SIGNATURE_HEADER, format!("t={timestamp},s={signature}"))
            .with_body(body.as_bytes().to_vec())
    }

    #[test]
    fn a_fresh_signature_is_accepted() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let body = include_str!("../tests/fixtures/tiktok_message.json");
        let request = signed_request(body, Utc::now().timestamp());
        match channel(transport).verify_webhook(&request).unwrap() {
            WebhookOutcome::Events(events) => assert_eq!(events.len(), 1),
            other => panic!("expected events, got {other:?}"),
        }
    }

    #[test]
    fn a_stale_or_missing_signature_is_refused() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let body = include_str!("../tests/fixtures/tiktok_message.json");
        let channel = channel(transport);

        let stale = signed_request(body, Utc::now().timestamp() - 600);
        assert!(matches!(
            channel.verify_webhook(&stale),
            Err(Error::SignatureMismatch)
        ));

        let unsigned =
            WebhookRequest::new("POST", "/v1/webhooks/tiktok").with_body(body.as_bytes().to_vec());
        assert!(matches!(
            channel.verify_webhook(&unsigned),
            Err(Error::SignatureMismatch)
        ));
    }

    #[tokio::test]
    async fn send_posts_to_the_configured_endpoint() {
        let transport = Arc::new(FakeTransport::new(json!({
            "code": 0,
            "data": { "message_id": "tt-sent-1" }
        })));
        let receipt = channel(transport.clone())
            .send(SendRequest {
                account: account(),
                conversation_id: ConversationId::new("conv-1"),
                peer_id: "open-1".to_owned(),
                body: OutboundBody::Text("hello".to_owned()),
                client_ref: None,
            })
            .await
            .unwrap();

        assert_eq!(receipt.provider_message_id, "tt-sent-1");
        let posts = transport.posts.lock().unwrap();
        assert_eq!(posts[0].0, "https://example.invalid/send");
        assert_eq!(posts[0].1.as_deref(), Some("tt-token"));
        assert_eq!(posts[0].2["recipient"]["open_id"], "open-1");
    }

    #[test]
    fn capabilities_declare_the_outbound_window() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let window = channel(transport).capabilities().outbound_window.unwrap();
        assert_eq!(window.max_messages, 10);
        assert_eq!(window.window_hours, 48);
    }

    #[tokio::test]
    async fn tiktok_says_it_cannot_react_instead_of_trying() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let channel = channel(transport.clone());
        assert!(!channel.capabilities().supports_reactions);
        assert!(channel.capabilities().reaction_emoji.is_empty());

        let result = channel
            .send_reaction(ReactionRequest {
                account: account(),
                conversation_id: ConversationId::new("conv-1"),
                peer_id: "peer-1".to_owned(),
                provider_message_id: "msg-1".to_owned(),
                emoji: Some("\u{1F44D}".to_owned()),
            })
            .await;
        assert!(matches!(result, Err(Error::Unsupported(_))));
        assert!(transport.posts.lock().unwrap().is_empty());
    }
}
