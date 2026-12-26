//! The relay HTTP client.

use std::sync::Arc;

use serde_json::{json, Value};

use unified_core::transport::HttpTransport;
use unified_core::{AccountId, DeviceId, Error, Result, SyncCursor};

use crate::pairing::qr_payload;
use crate::types::{
    BootstrapResult, DeviceInfo, Draft, DraftPage, DraftPush, KeyEnvelope, Lease, OutboundAck,
    OutboundPush, PairingClaim, PairingResult, PairingTicket, PublishedKey, SyncResponse,
};
use unified_crypto::pairing::{pairing_secret_hash, PairingSecret};

/// Associated data context for messages the relay seals.
///
/// The relay uses the same string, and both sides derive the same subkey from the account key
/// with HKDF-SHA256 over this string. Changing it invalidates every stored message.
pub const MESSAGE_CONTEXT: &str = "relay-message-v1";

/// Associated data context for a body the relay sealed to the account's public key.
///
/// The relay seals at ingest with this string, and the device opens with it. It is not the same as
/// [`MESSAGE_CONTEXT`] because the two shapes are different primitives: one is AES-GCM under a key
/// the relay holds, the other XChaCha20-Poly1305 to a public key. Sharing a context would let one
/// be replayed as the other.
pub const SEALED_MESSAGE_CONTEXT: &str = "ingest-v1";

/// The context string a draft body is sealed under. Different from a message's, so a sealed draft
/// can never be replayed as a message or the other way round.
pub const DRAFT_CONTEXT: &str = "relay-draft-v1";

/// Default page size when pulling.
pub const DEFAULT_PAGE_SIZE: u32 = 100;

/// A client for one relay deployment, acting as one device.
#[derive(Clone, Debug)]
pub struct RelayClient {
    base_url: String,
    device_token: Option<String>,
    transport: Arc<dyn HttpTransport>,
}

/// Whether a relay URL is one this client will talk to.
///
/// HTTPS everywhere, with one exception: plain HTTP is allowed on addresses that only exist on the
/// owner's own network. That is what makes a relay running on his PC reachable from his phone over
/// the same Wi-Fi without a certificate authority in the loop. A public address on plain HTTP is
/// still refused, because the device token and the sealed account key travel on every call.
fn is_allowed_relay_url(url: &str) -> bool {
    if url.starts_with("https://") {
        return true;
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split(['/', ':']).next().unwrap_or("");
    if host == "localhost" || host == "127.0.0.1" || host == "::1" {
        return true;
    }
    let octets: Vec<u8> = host
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    if octets.len() != 4 {
        return false;
    }
    // RFC 1918: 10/8, 172.16/12, 192.168/16.
    octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
}

impl RelayClient {
    /// Point a client at a relay.
    ///
    /// The base URL must be HTTPS, except for localhost during development, because the device
    /// token and the sealed account key travel on every call.
    pub fn new(base_url: impl Into<String>, transport: Arc<dyn HttpTransport>) -> Result<Self> {
        let base_url = base_url.into();
        let trimmed = base_url.trim_end_matches('/').to_owned();
        if !is_allowed_relay_url(&trimmed) {
            return Err(Error::InvalidPayload(
                "relay url must be https, or http on the owner's own network (localhost or a private address)"
                    .to_owned(),
            ));
        }
        Ok(Self {
            base_url: trimmed,
            device_token: None,
            transport,
        })
    }

    /// Authenticate as a paired device.
    pub fn with_device_token(mut self, token: impl Into<String>) -> Self {
        self.device_token = Some(token.into());
        self
    }

    /// The base URL this client talks to.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn bearer(&self) -> Option<&str> {
        self.device_token.as_deref()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    /// Start a pairing ticket whose secret the device drew, carrying the key material to hand over.
    ///
    /// This is the path for an account stored sealed. The relay must not mint the secret, because a
    /// secret it knew would let it wrap the account's key pair itself; the device that holds the
    /// pair draws 32 random bytes, sends only the hash and the wrapped blob, and shows the secret in
    /// the QR. Nothing secret comes back.
    pub async fn create_pairing_with_blob(
        &self,
        account: &AccountId,
        ttl_seconds: u32,
        pairing_id: &str,
        secret: &PairingSecret,
        key_blob: &str,
    ) -> Result<PairingTicket> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/pairing", account.as_str())),
                self.bearer(),
                &json!({
                    "ttl_seconds": ttl_seconds,
                    // The id is the salt the blob was wrapped with, so the device chooses it and
                    // the relay stores it. It is not a secret: it travels in the QR beside one.
                    "pairing_id": pairing_id,
                    "secret_hash": pairing_secret_hash(secret),
                    "key_blob": key_blob,
                }),
            )
            .await?;

        let pairing_id = string_field(&response, "pairing_id")?;
        let expires_at = string_field(&response, "expires_at")?;
        let expires_at = chrono::DateTime::parse_from_rfc3339(&expires_at)
            .map_err(|error| Error::InvalidPayload(format!("bad expires_at: {error}")))?
            .with_timezone(&chrono::Utc);

        let mut ticket = PairingTicket {
            pairing_id,
            pairing_secret: secret.to_base64(),
            expires_at,
            qr_payload: String::new(),
            // No short code on this path: the relay derives the code's secret itself, which would
            // hand it the means to open the blob.
            code: String::new(),
        };
        ticket.qr_payload = qr_payload(&self.base_url, account, &ticket);
        Ok(ticket)
    }

    /// Ask the relay to start a pairing. Requires an authenticated device.
    ///
    /// The relay returns the id, the secret and the expiry; the QR payload is assembled here
    /// because only the client knows the relay URL the other device should use.
    pub async fn create_pairing(
        &self,
        account: &AccountId,
        ttl_seconds: u32,
    ) -> Result<PairingTicket> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/pairing", account.as_str())),
                self.bearer(),
                &json!({ "ttl_seconds": ttl_seconds }),
            )
            .await?;

        let pairing_id = string_field(&response, "pairing_id")?;
        let pairing_secret = string_field(&response, "pairing_secret")?;
        // A client-minted ticket has no secret to return: the device already drew it.
        let expires_at = string_field(&response, "expires_at")?;
        let code = response
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let expires_at = chrono::DateTime::parse_from_rfc3339(&expires_at)
            .map_err(|error| Error::InvalidPayload(format!("bad expires_at: {error}")))?
            .with_timezone(&chrono::Utc);

        let mut ticket = PairingTicket {
            pairing_id,
            pairing_secret,
            expires_at,
            qr_payload: String::new(),
            code,
        };
        ticket.qr_payload = qr_payload(&self.base_url, account, &ticket);
        Ok(ticket)
    }

    /// Create an account and its first device.
    ///
    /// This is the only call that uses the deployment's bootstrap token instead of a device token,
    /// and it is what makes a fresh install usable: after it, the device has a token and the
    /// account key, and every later device pairs with a QR code.
    pub async fn bootstrap_account(
        &self,
        bootstrap_token: &str,
        channel: &str,
        external_id: &str,
        display_name: &str,
        device_label: &str,
        platform: &str,
    ) -> Result<BootstrapResult> {
        let response = self
            .transport
            .post_json(
                &self.url("/v1/accounts"),
                Some(bootstrap_token),
                &json!({
                    "channel": channel,
                    "external_id": external_id,
                    "display_name": display_name,
                    "device": { "label": device_label, "platform": platform },
                }),
            )
            .await?;
        serde_json::from_value(response).map_err(|error| {
            Error::InvalidPayload(format!("unexpected bootstrap response: {error}"))
        })
    }

    /// Register this account's Telegram webhook with Telegram, on the relay's behalf.
    ///
    /// The relay calls setWebhook with the account's own URL and its own delivery secret, so the
    /// bot token travels once and is never stored on the relay. Needed because a bot's updates do
    /// not say which bot they arrived at.
    pub async fn register_webhook(&self, account: &AccountId, bot_token: &str) -> Result<String> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/webhook", account.as_str())),
                self.bearer(),
                &json!({ "bot_token": bot_token }),
            )
            .await?;
        response
            .get("url")
            .and_then(|url| url.as_str())
            .map(|url| url.to_owned())
            .ok_or_else(|| Error::InvalidPayload("unexpected webhook response: no url".to_owned()))
    }

    /// Claim a pairing ticket from a new device. No token needed: the secret is the credential.
    pub async fn claim_pairing(&self, claim: &PairingClaim) -> Result<PairingResult> {
        let response = self
            .transport
            .post_json(&self.url("/v1/pairing/claim"), None, &json!(claim))
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected claim response: {error}")))
    }

    /// Publish this device's half of the account key pair.
    ///
    /// The relay seals inbound payloads to the public half and cannot open what it seals. The
    /// answer carries the account's format after the call, so the caller learns whether the
    /// account has flipped to sealed storage rather than assuming it.
    pub async fn publish_public_key(
        &self,
        account: &AccountId,
        public_key: &str,
    ) -> Result<PublishedKey> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/public-key", account.as_str())),
                self.bearer(),
                &json!({ "public_key": public_key }),
            )
            .await?;
        serde_json::from_value(response).map_err(|error| {
            Error::InvalidPayload(format!("unexpected public key response: {error}"))
        })
    }

    /// Pull everything after `cursor`.
    pub async fn pull(
        &self,
        account: &AccountId,
        cursor: &SyncCursor,
        limit: u32,
    ) -> Result<SyncResponse> {
        let encoded = cursor.encode()?;
        let url = format!(
            "{}/v1/accounts/{}/messages?cursor={}&limit={}",
            self.base_url,
            account.as_str(),
            url_encode(&encoded),
            limit.max(1)
        );
        let response = self.transport.get_json(&url, self.bearer()).await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected sync response: {error}")))
    }

    /// Tell the relay how far this device has read.
    pub async fn acknowledge(
        &self,
        account: &AccountId,
        seq: u64,
        key_version: Option<u32>,
    ) -> Result<()> {
        // The relay records which key version this device holds when it is told. Without it the
        // relay cannot tell whether a device has caught up with a rotation.
        let body = match key_version {
            Some(version) => json!({ "seq": seq, "key_version": version }),
            None => json!({ "seq": seq }),
        };
        self.transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/cursor", account.as_str())),
                self.bearer(),
                &body,
            )
            .await?;
        Ok(())
    }

    /// Push an outbound message this device already sent to the provider.
    ///
    /// The other devices see it on their next pull, which is what makes a reply show up on a
    /// second phone even when the provider never echoes the message back.
    pub async fn push_outbound(
        &self,
        account: &AccountId,
        outbound: &OutboundPush,
    ) -> Result<OutboundAck> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/messages", account.as_str())),
                self.bearer(),
                &serde_json::to_value(outbound)?,
            )
            .await?;
        // A missing seq is not a success: the relay always answers with one, so anything else
        // means the push did not land and the caller must not treat it as stored.
        let seq = response
            .get("seq")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| {
                Error::InvalidPayload("the relay did not return a sequence for the push".to_owned())
            })?;
        let duplicate = response
            .get("duplicate")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        Ok(OutboundAck { seq, duplicate })
    }

    /// Claim the lease on one inbound message.
    ///
    /// The relay answers 409 with the current holder when another device already has it. That is
    /// not an error to retry blindly: it means someone else is working on this message, and the
    /// caller should leave it alone.
    pub async fn claim_lease(
        &self,
        account: &AccountId,
        seq: u64,
        ttl_seconds: Option<u64>,
    ) -> Result<Lease> {
        let mut body = serde_json::Map::new();
        if let Some(ttl) = ttl_seconds {
            body.insert("ttl_seconds".to_owned(), serde_json::json!(ttl));
        }
        let response = self
            .transport
            .post_json(
                &self.url(&format!(
                    "/v1/accounts/{}/messages/{}/lease",
                    account.as_str(),
                    seq
                )),
                self.bearer(),
                &serde_json::Value::Object(body),
            )
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected lease response: {error}")))
    }

    /// Extend a lease this device still holds.
    pub async fn renew_lease(
        &self,
        account: &AccountId,
        seq: u64,
        lease_id: &str,
        ttl_seconds: Option<u64>,
    ) -> Result<Lease> {
        let mut body = serde_json::Map::new();
        // The transport speaks POST and GET, so the verb travels in the body.
        body.insert("action".to_owned(), serde_json::json!("renew"));
        body.insert("lease_id".to_owned(), serde_json::json!(lease_id));
        if let Some(ttl) = ttl_seconds {
            body.insert("ttl_seconds".to_owned(), serde_json::json!(ttl));
        }
        let response = self
            .transport
            .post_json(
                &self.url(&format!(
                    "/v1/accounts/{}/messages/{}/lease",
                    account.as_str(),
                    seq
                )),
                self.bearer(),
                &serde_json::Value::Object(body),
            )
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected lease response: {error}")))
    }

    /// Give a lease back before it expires.
    pub async fn release_lease(&self, account: &AccountId, seq: u64, lease_id: &str) -> Result<()> {
        let mut body = serde_json::Map::new();
        body.insert("action".to_owned(), serde_json::json!("release"));
        body.insert("lease_id".to_owned(), serde_json::json!(lease_id));
        self.transport
            .post_json(
                &self.url(&format!(
                    "/v1/accounts/{}/messages/{}/lease",
                    account.as_str(),
                    seq
                )),
                self.bearer(),
                &serde_json::Value::Object(body),
            )
            .await?;
        Ok(())
    }

    /// Pull drafts after a cursor. Drafts have their own cursor because they are their own surface,
    /// not a kind of message.
    pub async fn pull_drafts(&self, account: &AccountId, cursor: &str) -> Result<DraftPage> {
        let response = self
            .transport
            .get_json(
                &self.url(&format!(
                    "/v1/accounts/{}/drafts?cursor={}",
                    account.as_str(),
                    cursor
                )),
                self.bearer(),
            )
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected draft page: {error}")))
    }

    /// Propose a draft. The relay supersedes any pending draft for the same message.
    pub async fn push_draft(&self, account: &AccountId, draft: &DraftPush) -> Result<Draft> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!("/v1/accounts/{}/drafts", account.as_str())),
                self.bearer(),
                &serde_json::to_value(draft)?,
            )
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected draft response: {error}")))
    }

    /// The devices linked to an account.
    pub async fn devices(&self, account: &AccountId) -> Result<Vec<DeviceInfo>> {
        let response = self
            .transport
            .get_json(
                &self.url(&format!("/v1/accounts/{}/devices", account.as_str())),
                self.bearer(),
            )
            .await?;
        let devices = response
            .get("devices")
            .cloned()
            .ok_or_else(|| Error::InvalidPayload("devices response had no devices".to_owned()))?;
        serde_json::from_value(devices)
            .map_err(|error| Error::InvalidPayload(format!("unexpected device list: {error}")))
    }

    /// Revoke a device. The relay rotates the account key and returns it sealed for this device.
    pub async fn revoke_device(
        &self,
        account: &AccountId,
        device: &DeviceId,
    ) -> Result<KeyEnvelope> {
        let response = self
            .transport
            .post_json(
                &self.url(&format!(
                    "/v1/accounts/{}/devices/{}/revoke",
                    account.as_str(),
                    device.as_str()
                )),
                self.bearer(),
                &json!({}),
            )
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected revoke response: {error}")))
    }

    /// Fetch the current account key, sealed for this device.
    ///
    /// A device calls this after it sees a message sealed with a version it does not hold.
    pub async fn keys(&self, account: &AccountId) -> Result<KeyEnvelope> {
        let response = self
            .transport
            .get_json(
                &self.url(&format!("/v1/accounts/{}/keys", account.as_str())),
                self.bearer(),
            )
            .await?;
        serde_json::from_value(response)
            .map_err(|error| Error::InvalidPayload(format!("unexpected key response: {error}")))
    }

    /// Liveness probe. No token needed.
    pub async fn health(&self) -> Result<Value> {
        self.transport.get_json(&self.url("/v1/health"), None).await
    }
}

fn string_field(value: &Value, field: &str) -> Result<String> {
    value
        .get(field)
        .and_then(|field| field.as_str())
        .map(str::to_owned)
        .ok_or_else(|| Error::InvalidPayload(format!("response had no {field}")))
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use async_trait::async_trait;

    use serde_json::Value;

    #[derive(Debug)]
    struct FakeTransport {
        calls: Mutex<Vec<(String, Option<String>, Value)>>,
        response: Value,
    }

    impl FakeTransport {
        fn new(response: Value) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                response,
            }
        }
    }

    #[async_trait]
    impl HttpTransport for FakeTransport {
        async fn post_json(&self, url: &str, bearer: Option<&str>, body: &Value) -> Result<Value> {
            self.calls.lock().unwrap().push((
                format!("POST {url}"),
                bearer.map(str::to_owned),
                body.clone(),
            ));
            Ok(self.response.clone())
        }

        async fn get_json(&self, url: &str, bearer: Option<&str>) -> Result<Value> {
            self.calls.lock().unwrap().push((
                format!("GET {url}"),
                bearer.map(str::to_owned),
                Value::Null,
            ));
            Ok(self.response.clone())
        }
    }

    fn client(transport: Arc<FakeTransport>) -> RelayClient {
        RelayClient::new("https://relay.example.workers.dev", transport)
            .unwrap()
            .with_device_token("device-token")
    }

    #[test]
    fn a_lan_relay_is_allowed_and_a_public_http_one_is_not() {
        // The owner's own network: this is the local relay the phone reaches over the same Wi-Fi.
        assert!(is_allowed_relay_url("http://192.168.1.20:8787"));
        assert!(is_allowed_relay_url("http://10.0.0.5"));
        assert!(is_allowed_relay_url("http://172.16.4.4:8787"));
        assert!(is_allowed_relay_url("http://localhost:8787"));
        assert!(is_allowed_relay_url("http://127.0.0.1:8787"));
        assert!(is_allowed_relay_url("https://relay.example.com"));
        // A public address in the clear is still refused: the device token travels on every call.
        assert!(!is_allowed_relay_url("http://relay.example.com"));
        assert!(!is_allowed_relay_url("http://8.8.8.8"));
        assert!(!is_allowed_relay_url("ftp://relay.example.com"));
    }

    #[test]
    fn plain_http_is_refused() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        assert!(RelayClient::new("http://relay.example.com", transport).is_err());
        assert!(RelayClient::new(
            "http://localhost:8787",
            Arc::new(FakeTransport::new(json!({})))
        )
        .is_ok());
    }

    #[tokio::test]
    async fn pairing_tickets_get_a_qr_payload() {
        let transport = Arc::new(FakeTransport::new(json!({
            "pairing_id": "pair-1",
            "pairing_secret": "secret-1",
            "expires_at": "2026-12-23T13:00:00Z"
        })));
        let account = AccountId::new("acc-1");
        let ticket = client(transport.clone())
            .create_pairing(&account, 300)
            .await
            .unwrap();

        assert_eq!(ticket.pairing_id, "pair-1");
        assert!(ticket.qr_payload.starts_with("unified-inbox://pair?"));
        assert!(ticket.qr_payload.contains("account=acc-1"));
        let calls = transport.calls.lock().unwrap();
        assert_eq!(
            calls[0].0,
            "POST https://relay.example.workers.dev/v1/accounts/acc-1/pairing"
        );
        assert_eq!(calls[0].1.as_deref(), Some("device-token"));
        assert_eq!(calls[0].2["ttl_seconds"], 300);
    }

    #[tokio::test]
    async fn pull_encodes_the_cursor() {
        let transport = Arc::new(FakeTransport::new(json!({
            "messages": [],
            "next_seq": 0,
            "has_more": false
        })));
        let account = AccountId::new("acc-1");
        let cursor = SyncCursor::initial(account.clone());
        let response = client(transport.clone())
            .pull(&account, &cursor, 50)
            .await
            .unwrap();

        assert_eq!(response.next_seq, 0);
        let calls = transport.calls.lock().unwrap();
        assert!(calls[0].0.starts_with(
            "GET https://relay.example.workers.dev/v1/accounts/acc-1/messages?cursor="
        ));
        assert!(calls[0].0.ends_with("&limit=50"));
    }

    #[tokio::test]
    async fn acknowledge_posts_the_sequence() {
        let transport = Arc::new(FakeTransport::new(json!({ "ok": true })));
        client(transport.clone())
            .acknowledge(&AccountId::new("acc-1"), 42, Some(3))
            .await
            .unwrap();
        let calls = transport.calls.lock().unwrap();
        assert_eq!(
            calls[0].0,
            "POST https://relay.example.workers.dev/v1/accounts/acc-1/cursor"
        );
        assert_eq!(calls[0].2["seq"], 42);
        assert_eq!(calls[0].2["key_version"], 3);
    }

    fn outbound_push() -> OutboundPush {
        OutboundPush {
            client_ref: "ob-1".to_owned(),
            provider_message_id: "wamid.out.1".to_owned(),
            conversation_id: "chat-1".to_owned(),
            kind: "message".to_owned(),
            sent_at: chrono::Utc::now(),
            key_version: 2,
            envelope: serde_json::from_value(json!({
                "v": 1,
                "alg": "aes256_gcm",
                "key_version": 2,
                "nonce": "AAAAAAAAAAAAAAAA",
                "ciphertext": "AAAAAAAAAAAAAAAAAAAAAA",
            }))
            .unwrap(),
            origin: "human".to_owned(),
            reply_to_seq: None,
            lease_id: None,
            draft_id: None,
        }
    }

    #[tokio::test]
    async fn push_outbound_posts_the_whole_body() {
        let transport = Arc::new(FakeTransport::new(json!({ "seq": 7, "duplicate": false })));
        let ack = client(transport.clone())
            .push_outbound(&AccountId::new("acc-1"), &outbound_push())
            .await
            .unwrap();
        assert_eq!(ack.seq, 7);
        assert!(!ack.duplicate);
        let calls = transport.calls.lock().unwrap();
        assert_eq!(
            calls[0].0,
            "POST https://relay.example.workers.dev/v1/accounts/acc-1/messages"
        );
        let body = &calls[0].2;
        assert_eq!(body["client_ref"], "ob-1");
        assert_eq!(body["provider_message_id"], "wamid.out.1");
        assert_eq!(body["conversation_id"], "chat-1");
        assert_eq!(body["kind"], "message");
        assert_eq!(body["key_version"], 2);
        assert_eq!(body["envelope"]["alg"], "aes256_gcm");
    }

    #[tokio::test]
    async fn push_outbound_keeps_the_duplicate_flag() {
        let transport = Arc::new(FakeTransport::new(json!({ "seq": 0, "duplicate": true })));
        let ack = client(transport)
            .push_outbound(&AccountId::new("acc-1"), &outbound_push())
            .await
            .unwrap();
        assert_eq!(ack.seq, 0);
        assert!(ack.duplicate);
    }

    #[tokio::test]
    async fn push_outbound_without_a_sequence_is_an_error() {
        let transport = Arc::new(FakeTransport::new(json!({ "ok": true })));
        let error = client(transport)
            .push_outbound(&AccountId::new("acc-1"), &outbound_push())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidPayload(_)));
    }

    #[tokio::test]
    async fn missing_fields_are_errors() {
        let transport = Arc::new(FakeTransport::new(json!({})));
        let result = client(transport)
            .create_pairing(&AccountId::new("acc-1"), 60)
            .await;
        assert!(matches!(result, Err(Error::InvalidPayload(_))));
    }
}
