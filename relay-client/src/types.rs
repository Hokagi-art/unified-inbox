//! Wire types for the relay API.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use unified_core::sync::DevicePlatform;
use unified_core::{AccountId, DeviceId, SyncCursor, WebhookEvent};
use unified_crypto::{AccountKeyPair, SealedEnvelope};

impl OutboundPush {
    /// Build the push for a message this device just sent.
    ///
    /// `kind` is the outer tag of the normalized event, never the message's own kind: the route
    /// refuses anything but `"message"`, so building it anywhere else is how a send stops syncing
    /// without anyone noticing.
    pub fn for_message(
        client_ref: &str,
        message: &unified_core::domain::Message,
        envelope: SealedEnvelope,
    ) -> Self {
        Self {
            client_ref: client_ref.to_owned(),
            provider_message_id: message.provider_id.trim().to_owned(),
            conversation_id: message.conversation_id.as_str().trim().to_owned(),
            kind: "message".to_owned(),
            sent_at: message.sent_at,
            key_version: envelope.key_version,
            envelope,
            origin: "human".to_owned(),
            reply_to_seq: None,
            lease_id: None,
            draft_id: None,
        }
    }

    /// Mark this push as an agent's answer to a specific inbound message.
    ///
    /// An agent send carries the lease it holds and the message it answers; without both the relay
    /// refuses it, because an agent that cannot say which message it is answering can talk over a
    /// person who already replied.
    pub fn as_agent_answer(mut self, reply_to_seq: u64, lease_id: &str) -> Self {
        self.origin = "agent".to_owned();
        self.reply_to_seq = Some(reply_to_seq);
        self.lease_id = Some(lease_id.to_owned());
        self
    }

    /// Attach the draft this send came from, so the relay marks it sent rather than pending.
    pub fn from_draft(mut self, draft_id: &str) -> Self {
        self.draft_id = Some(draft_id.to_owned());
        self
    }
}

/// What the relay answers to an outbound push.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundAck {
    /// Where the message landed in the account's stream. Zero means the relay already had it.
    pub seq: u64,
    /// True when this push was a duplicate of one the relay already stored.
    pub duplicate: bool,
}

/// An outbound message a device already sent, pushed so the other devices see it.
///
/// The envelope is sealed on the device, with the same account key and context as an inbound
/// event, so the relay stores something it cannot open without the key it already holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutboundPush {
    /// The device's own reference for this send, so a retry is a duplicate rather than a second
    /// message. The relay prefixes it before using it as a dedupe key.
    pub client_ref: String,
    /// The provider's id for the message it just accepted.
    pub provider_message_id: String,
    /// The provider conversation it belongs to.
    pub conversation_id: String,
    /// The outer tag of the normalized event, always `"message"`. It is not the message's own
    /// kind: the route refuses anything else, so a wrong value here means a send that never
    /// reaches the other devices.
    pub kind: String,
    /// When the provider says it was sent, RFC 3339.
    pub sent_at: DateTime<Utc>,
    /// Which account key version sealed the envelope.
    pub key_version: u32,
    /// The sealed event. The route cannot open it, so it cannot check the contents: the device
    /// must have set the message's status to `sent` inside the envelope before sealing, which is
    /// what every other device reads as "this one went out".
    pub envelope: SealedEnvelope,
    /// Who is sending. A phone sending by hand is `human`; an agent node says `agent`, and only an
    /// agent send is subject to the one-answer-per-message rule.
    #[serde(default = "default_origin", skip_serializing_if = "is_human")]
    pub origin: String,
    /// The inbound message this answers, when it answers one. The relay refuses an agent send
    /// without it, and refuses any send once the message already has an answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_seq: Option<u64>,
    /// The lease the sending device holds, required for an agent send.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<String>,
    /// The draft this send came from, so the relay can mark it sent instead of pending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<String>,
}

fn default_origin() -> String {
    "human".to_owned()
}

fn is_human(origin: &String) -> bool {
    origin == "human"
}

/// A lease on one inbound message: who is working on it, and until when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub lease_id: String,
    pub seq: u64,
    /// RFC 3339. After this the lease can be taken by any other device.
    pub expires_at: String,
    pub ttl_seconds: u64,
}

/// A draft an agent proposed, waiting for a person to approve it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub id: String,
    pub reply_to_seq: u64,
    /// `pending_approval`, `approved`, `sent`, `superseded` or `expired`.
    pub status: String,
    /// `text`, `media` or `template`.
    pub reply_kind: String,
    /// The proposed reply, sealed for the account. The relay stores this and cannot read it; open
    /// it with [`Draft::open`] on a device that holds the account key.
    pub envelope: SealedEnvelope,
    /// Which account key sealed the envelope.
    pub key_version: u32,
    pub model_id: String,
    pub model_sha256: String,
    pub prompt_version: String,
    pub kb_version: String,
    pub generated_at: String,
    pub expires_at: String,
}

impl Draft {
    /// Read the proposed reply on a device that holds the account key.
    pub fn open(&self, keyring: &unified_crypto::DeviceKeyRing) -> unified_core::Result<String> {
        let plaintext = keyring.open(crate::client::DRAFT_CONTEXT, &self.envelope)?;
        Ok(String::from_utf8_lossy(&plaintext).into_owned())
    }
}

/// What a device sends when it proposes a draft.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftPush {
    pub reply_to_seq: u64,
    pub reply_kind: String,
    /// The reply, sealed with the account key before it leaves the device that produced it.
    pub envelope: SealedEnvelope,
    pub key_version: u32,
    pub model_id: String,
    pub model_sha256: String,
    pub prompt_version: String,
    pub kb_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

impl DraftPush {
    /// Seal a proposed reply with the account key, ready to push.
    ///
    /// The words never leave the device in the clear: the relay only ever holds the envelope, which
    /// is the same rule a message follows.
    pub fn for_text(
        keyring: &unified_crypto::DeviceKeyRing,
        reply_to_seq: u64,
        body: &str,
        provenance: DraftProvenance,
    ) -> unified_core::Result<Self> {
        let envelope = keyring.seal(crate::client::DRAFT_CONTEXT, body.as_bytes())?;
        Ok(Self {
            reply_to_seq,
            reply_kind: "text".to_owned(),
            key_version: envelope.key_version,
            envelope,
            model_id: provenance.model_id,
            model_sha256: provenance.model_sha256,
            prompt_version: provenance.prompt_version,
            kb_version: provenance.kb_version,
            id: None,
            ttl_seconds: None,
        })
    }
}

/// Which model, prompt and knowledge base produced a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftProvenance {
    pub model_id: String,
    pub model_sha256: String,
    pub prompt_version: String,
    pub kb_version: String,
}

/// A page of drafts and the cursor to continue from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftPage {
    pub drafts: Vec<Draft>,
    pub cursor: String,
}

/// A pairing ticket, created on a device that already has the account key.
///
/// The secret is shown once and encoded in the QR code. The relay stores only its hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingTicket {
    /// Relay side id of the pairing attempt.
    pub pairing_id: String,
    /// Single use secret, base64url.
    pub pairing_secret: String,
    /// When the ticket stops working.
    pub expires_at: DateTime<Utc>,
    /// The exact string to encode in the QR code.
    pub qr_payload: String,
    /// Six characters a person can read off this screen and type on the other machine.
    #[serde(default)]
    pub code: String,
}

/// What a new device sends to claim a pairing ticket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingClaim {
    /// The pairing id from the QR code.
    pub pairing_id: String,
    /// The secret from the QR code.
    pub pairing_secret: String,
    /// The six characters shown on the phone, when a person is typing instead of scanning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// How the device describes itself.
    pub device: DeviceRegistration,
}

/// How a device describes itself while pairing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRegistration {
    /// Label the user sees, for example "Pixel 8".
    pub label: String,
    /// Platform.
    pub platform: DevicePlatform,
}

/// The account a device joined, as the relay describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedAccount {
    /// The app's account id.
    pub id: AccountId,
    /// Which network.
    pub channel: unified_core::ChannelId,
    /// The provider's id for the account.
    pub external_id: String,
    /// Label the user sees.
    pub display_name: String,
    /// Active key version.
    pub key_version: u32,
}

/// What the relay returns after creating an account and its first device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BootstrapResult {
    /// The new account.
    pub account: PairedAccount,
    /// The first device.
    pub device_id: DeviceId,
    /// Its bearer token. Shown once.
    pub device_token: String,
    /// Which account key version the sealed key is.
    pub key_version: u32,
    /// The account key, sealed under the device token.
    pub sealed_key: SealedEnvelope,
}

/// What the relay returns after a successful claim.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairingResult {
    /// The ticket that was claimed. The sealed key uses it as salt.
    pub pairing_id: String,
    /// Relay issued device id.
    pub device_id: DeviceId,
    /// Bearer token for this device. Shown once, stored in the Android keystore.
    pub device_token: String,
    /// Which account key version the sealed key is.
    pub key_version: u32,
    /// The account key, sealed under the pairing secret.
    ///
    /// Absent when the ticket was minted by a device, which is the case for a sealed account: the
    /// key material comes in `key_blob` instead and the relay never sealed anything.
    #[serde(default)]
    pub sealed_key: Option<SealedEnvelope>,
    /// Key material wrapped by the device that holds the account pair.
    ///
    /// The relay passes this through without opening it. The new device opens it with the pairing
    /// secret from the QR and finds the account's pair and message key inside.
    #[serde(default)]
    pub key_blob: Option<String>,
    /// The account this device just joined.
    pub account: PairedAccount,
}

/// The envelope the relay stored, in either of the two shapes it writes.
///
/// `symmetric-v1` is sealed with the account key the relay also holds, so the relay can open it.
/// `sealed-v1` is sealed to the account's published public key, so the relay cannot. A device has
/// to tell them apart without guessing, and the shape is what tells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StoredEnvelope {
    /// Sealed to the account's X25519 public key. Only a device holding the pair can open it.
    Sealed(SealedToAccount),
    /// The older shape: sealed with the account key the relay holds.
    Symmetric(SealedEnvelope),
}

/// The `sealed-v1` envelope, as the relay writes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SealedToAccount {
    /// Always `sealed-v1`. Named so a reader that meets a third format fails loudly.
    pub format: String,
    /// Which key version the account was on when it was sealed.
    pub key_version: u32,
    /// The public key it was sealed to, in base64url. Informational: the device opens with the
    /// pair it holds, and a device whose pair does not match this simply cannot open it.
    pub public_key: String,
    /// The sealed bytes, base64 as the Worker writes them.
    pub sealed: String,
}

impl StoredEnvelope {
    /// Open this envelope to the event bytes.
    pub fn open(
        &self,
        keyring: &unified_crypto::DeviceKeyRing,
        pair: Option<&AccountKeyPair>,
    ) -> unified_core::Result<Vec<u8>> {
        match self {
            StoredEnvelope::Symmetric(envelope) => {
                keyring.open(crate::client::MESSAGE_CONTEXT, envelope)
            }
            StoredEnvelope::Sealed(sealed) => {
                if sealed.format != "sealed-v1" {
                    return Err(unified_core::Error::InvalidPayload(format!(
                        "unknown stored envelope format {}",
                        sealed.format
                    )));
                }
                // A device without the pair says so plainly: it cannot open what the relay stored,
                // and no amount of retrying changes that.
                let pair = pair.ok_or_else(|| {
                    unified_core::Error::Crypto(
                        "this message is sealed to the account key pair, which this device does not hold"
                            .to_owned(),
                    )
                })?;
                Ok(pair.open_text(crate::client::SEALED_MESSAGE_CONTEXT, &sealed.sealed)?)
            }
        }
    }
}

/// The answer to publishing a device's public key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PublishedKey {
    /// The account's format after the call: `symmetric-v1` or `sealed-v1`.
    pub seal_format: String,
    /// How many active devices still have no public key. Zero means the account is sealed.
    pub devices_missing_public_key: u32,
}

/// One stored message as the relay hands it out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredMessage {
    /// Per-account sequence number.
    pub seq: u64,
    /// When the relay stored it.
    pub received_at: DateTime<Utc>,
    /// Which account key version opens it.
    pub key_version: u32,
    /// The sealed payload, in whichever shape the account is stored in.
    pub envelope: StoredEnvelope,
}

impl StoredMessage {
    /// Open the payload with a device key ring.
    ///
    /// The plaintext is the relay's normalized event, which is the serde form of
    /// [`unified_core::WebhookEvent`], so a device gets a message, a status or a reaction out of
    /// one call.
    pub fn open(
        &self,
        keyring: &unified_crypto::DeviceKeyRing,
        pair: Option<&AccountKeyPair>,
    ) -> unified_core::Result<WebhookEvent> {
        let plaintext = self.envelope.open(keyring, pair)?;
        Ok(serde_json::from_slice(&plaintext)?)
    }
}

/// A page of messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncResponse {
    /// Messages after the cursor, oldest first.
    pub messages: Vec<StoredMessage>,
    /// The highest sequence in this page, or the cursor if nothing came back.
    pub next_seq: u64,
    /// True when more messages are waiting.
    pub has_more: bool,
}

impl SyncResponse {
    /// The cursor to store after this page.
    pub fn cursor(&self, account: AccountId) -> SyncCursor {
        SyncCursor {
            version: SyncCursor::VERSION,
            account_id: account,
            seq: self.next_seq,
            updated_at: Some(Utc::now()),
        }
    }
}

/// One device linked to an account, as the relay reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// Relay issued id.
    pub device_id: DeviceId,
    /// User visible label.
    pub label: String,
    /// Platform.
    pub platform: DevicePlatform,
    /// Highest sequence this device has acknowledged.
    pub last_seq: u64,
    /// Last time it called the relay.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Revoked devices keep their local copy but receive nothing new.
    pub revoked: bool,
    /// Key version the device holds.
    pub key_version: u32,
}

/// The account key sealed for one device, after a rotation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyEnvelope {
    /// The new active key version.
    pub key_version: u32,
    /// The key, sealed under a key derived from the device's own token.
    pub sealed_key: SealedEnvelope,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_sealed_draft_round_trips_and_only_under_its_own_context() {
        use unified_crypto::{AccountKey, DeviceKeyRing};

        let account_key = AccountKey::generate();
        let keyring = DeviceKeyRing::with_active_version(account_key.clone(), 3);
        let words = "أهلاً، المقاس ٢.٢٠ متاح بـ٤٧٠٠٠ جنيه.";

        let push = DraftPush::for_text(
            &keyring,
            7,
            words,
            DraftProvenance {
                model_id: "qwen2.5-7b-instruct-q4_k_m".to_owned(),
                model_sha256: "a".repeat(64),
                prompt_version: "draft-v1".to_owned(),
                kb_version: "kb-1".to_owned(),
            },
        )
        .unwrap();

        // What the relay stores, and what a device pulls back, is the envelope: no words in it.
        assert_eq!(push.key_version, 3);
        let wire = serde_json::to_string(&push.envelope).unwrap();
        assert!(!wire.contains("جنيه"));

        let draft = Draft {
            id: "draft-1".to_owned(),
            reply_to_seq: 7,
            status: "pending_approval".to_owned(),
            reply_kind: "text".to_owned(),
            envelope: push.envelope.clone(),
            key_version: 3,
            model_id: push.model_id.clone(),
            model_sha256: push.model_sha256.clone(),
            prompt_version: push.prompt_version.clone(),
            kb_version: push.kb_version.clone(),
            generated_at: "2026-12-24T00:00:00Z".to_owned(),
            expires_at: "2026-12-24T00:15:00Z".to_owned(),
        };
        assert_eq!(draft.open(&keyring).unwrap(), words);

        // A sealed draft is not a sealed message: the contexts differ, so neither can be replayed
        // as the other.
        let as_message = keyring.open(crate::client::MESSAGE_CONTEXT, &draft.envelope);
        assert!(as_message.is_err());
    }

    #[test]
    fn for_message_sets_the_outer_event_tag() {
        let message = Message::outbound(
            AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), "pn-1"),
            ConversationId::new("201000000000"),
            "201000000000",
        )
        .with_provider_id("  wamid.out.1  ")
        .with_text("sent from the phone")
        .with_status(unified_core::domain::DeliveryStatus::Sent);
        let envelope: SealedEnvelope = serde_json::from_value(serde_json::json!({
            "v": 1,
            "alg": "aes256_gcm",
            "key_version": 4,
            "nonce": "AAAAAAAAAAAAAAAA",
            "ciphertext": "AAAAAAAAAAAAAAAAAAAAAA",
        }))
        .unwrap();
        let push = OutboundPush::for_message("ob-1", &message, envelope);
        // The route refuses any kind but this one, so a wrong value means every send fails to sync.
        assert_eq!(push.kind, "message");
        assert_eq!(push.provider_message_id, "wamid.out.1");
        assert_eq!(push.key_version, 4);
    }

    #[test]
    fn a_pushed_outbound_envelope_opens_as_a_message_event() {
        // The exact shape the relay stores when a device pushes an outbound message: the sealed
        // plaintext is the normalized event, tagged the same way an inbound one is.
        let plaintext = serde_json::json!({
            "kind": "message",
            "event": {
                "id": "m-1",
                "provider_id": "wamid.out.1",
                "account": { "channel": "whatsapp", "account_id": "acc", "external_id": "pn-1" },
                "conversation_id": "201000000000",
                "peer_id": "201000000000",
                "peer_name": null,
                "direction": "outbound",
                "kind": "text",
                "text": "sent from the phone",
                "attachments": [],
                "sent_at": "2026-12-23T18:00:00Z",
                "status": "sent",
                "raw": null
            }
        });
        let event: WebhookEvent = serde_json::from_value(plaintext).unwrap();
        match event {
            WebhookEvent::Message(message) => {
                assert_eq!(message.provider_id, "wamid.out.1");
                assert_eq!(message.direction, Direction::Outbound);
                assert_eq!(message.text.as_deref(), Some("sent from the phone"));
            }
            other => panic!("expected a message event, got {other:?}"),
        }
    }
    use unified_core::domain::{AccountRef, ChannelId, Direction, Message};
    use unified_core::ids::{ConversationId, MessageId};

    fn account() -> AccountRef {
        AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), "pn-1")
    }

    #[test]
    fn a_message_event_uses_the_relay_wire_shape() {
        let message = Message::inbound(account(), ConversationId::new("peer-1"), "peer-1")
            .with_provider_id("wamid.1")
            .with_text("hello");
        let event = WebhookEvent::Message(message.clone());

        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["kind"], "message");
        assert_eq!(json["event"]["text"], "hello");
        assert_eq!(json["event"]["direction"], "inbound");
        assert_eq!(json["event"]["account"]["channel"], "whatsapp");
        assert!(json["event"]["peer_name"].is_null());

        let back: WebhookEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn status_and_reaction_events_use_the_same_tag() {
        let status = unified_core::StatusUpdate {
            account: account(),
            provider_message_id: "wamid.1".to_owned(),
            status: unified_core::DeliveryStatus::Delivered,
            at: chrono::Utc::now(),
            error: None,
        };
        let json = serde_json::to_value(WebhookEvent::Status(status)).unwrap();
        assert_eq!(json["kind"], "status");
        assert_eq!(json["event"]["status"], "delivered");

        let reaction = unified_core::Reaction {
            account: account(),
            conversation_id: ConversationId::new("peer-1"),
            provider_message_id: "wamid.1".to_owned(),
            emoji: Some("👍".to_owned()),
            removed: false,
            at: chrono::Utc::now(),
        };
        let json = serde_json::to_value(WebhookEvent::Reaction(reaction)).unwrap();
        assert_eq!(json["kind"], "reaction");
        assert_eq!(json["event"]["emoji"], "👍");
        let _ = MessageId::new("unused");
        let _ = Direction::Inbound;
    }

    #[test]
    fn a_sealed_message_opens_with_the_pair_and_not_without_it() {
        let pair = AccountKeyPair::generate();
        // The relay's normalized event: the same wire shape a symmetric message carries.
        let payload = serde_json::json!({
            "kind": "message",
            "event": {
                "id": "evt-1",
                "provider_id": "wamid.1",
                "account": {"channel": "whatsapp", "account_id": "acc-1", "external_id": "pn-1"},
                "conversation_id": "chat-1",
                "peer_id": "201000000000",
                "peer_name": null,
                "direction": "inbound",
                "kind": "text",
                "text": "sealed",
                "attachments": [],
                "sent_at": "2026-12-25T09:00:00Z",
                "status": null,
                "raw": null
            }
        });
        let sealed = AccountKeyPair::seal_to(
            &pair.public_bytes(),
            b"ingest-v1",
            serde_json::to_vec(&payload).unwrap().as_slice(),
        )
        .unwrap();

        let wire = serde_json::json!({
            "seq": 1,
            "received_at": "2026-12-25T09:00:00Z",
            "key_version": 1,
            "envelope": {
                "format": "sealed-v1",
                "key_version": 1,
                "public_key": pair.public_key_text(),
                "sealed": unified_crypto::to_base64_text(&sealed),
            },
        });
        let message: StoredMessage = serde_json::from_value(wire.clone()).unwrap();
        assert!(matches!(message.envelope, StoredEnvelope::Sealed(_)));

        let keyring = unified_crypto::DeviceKeyRing::new(
            unified_crypto::AccountKey::from_slice(&[7u8; 32]).unwrap(),
        );
        let opened = message.open(&keyring, Some(&pair)).unwrap();
        match opened {
            WebhookEvent::Message(event) => assert_eq!(event.text.as_deref(), Some("sealed")),
            other => panic!("unexpected event {other:?}"),
        }

        // Without the pair there is no way in, and the error says so rather than looking like a
        // corrupt message.
        let error = message.open(&keyring, None).unwrap_err();
        assert!(error.to_string().contains("does not hold"));
    }

    #[test]
    fn the_old_symmetric_shape_still_parses() {
        let wire = serde_json::json!({
            "seq": 2,
            "received_at": "2026-12-25T09:00:00Z",
            "key_version": 1,
            "envelope": {
                "v": 1,
                "alg": "aes256_gcm",
                "key_version": 1,
                "nonce": "AAAAAAAAAAAAAAAA",
                "ciphertext": "AAAAAAAAAAAAAAAAAAAAAA",
            },
        });
        let message: StoredMessage = serde_json::from_value(wire).unwrap();
        assert!(matches!(message.envelope, StoredEnvelope::Symmetric(_)));
    }
}
