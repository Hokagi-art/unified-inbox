#![deny(unsafe_code)]
//! Client for the Cloudflare relay.
//!
//! The relay does four things: verifies provider webhooks, seals what they carry with the
//! account key, stores it with a TTL, and hands it to every paired device that asks for
//! anything after its cursor. This crate is the typed side of that conversation.

pub mod client;
pub mod pairing;
pub mod types;

pub use client::{RelayClient, MESSAGE_CONTEXT};
pub use pairing::{parse_qr_payload, qr_payload, QrPayload, QR_SCHEME};
pub use types::{
    BootstrapResult, DeviceInfo, DeviceRegistration, KeyEnvelope, PairedAccount, PairingClaim,
    PairingResult, PairingTicket, PublishedKey, SealedToAccount, StoredEnvelope, StoredMessage,
    SyncResponse,
};
pub use types::{Draft, DraftPage, DraftPush, Lease, OutboundAck, OutboundPush};
