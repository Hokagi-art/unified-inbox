#![deny(unsafe_code)]
//! WhatsApp Cloud API adapter.
//!
//! Inbound: Meta posts `whatsapp_business_account` webhooks to the relay. The adapter checks
//! `X-Hub-Signature-256` against the app secret, then turns `messages` and `statuses`
//! changes into normalized events.
//!
//! Outbound: `POST https://graph.facebook.com/<version>/<phone-number-id>/messages`. The
//! account's own token stays on the device, so the relay never sends on the user's behalf.
//!
//! Two provider rules shape the UI, and `limits.rs` implements the part that can be computed
//! locally: the 24 hour customer service window, inside which free form replies are allowed,
//! and outside which only approved template messages can be sent.

pub mod api;
pub mod channel;
pub mod limits;
pub mod webhook;

pub use api::{WhatsAppConfig, GRAPH_API_BASE, GRAPH_API_VERSION};
pub use channel::{AccountBinding, WhatsAppChannel};
pub use webhook::{events, Change, ChangeValue, InboundMessage, StatusPayload, WebhookPayload};
