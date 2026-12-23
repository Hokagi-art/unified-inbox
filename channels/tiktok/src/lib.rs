#![deny(unsafe_code)]
//! TikTok Business Messaging adapter.
//!
//! **Status of this adapter: shape verified against public documentation, endpoint and body
//! to be confirmed.** Two things are deliberately not hardcoded here:
//!
//! 1. The send endpoint. `TikTokConfig::send_message_url` is required configuration, because
//!    the exact path of the Business Messaging send call could not be verified against
//!    current TikTok documentation while this was written, and a wrong guess that looks
//!    authoritative is worse than an explicit setting.
//! 2. The signature header name is a constant you can change, and `docs/channels/tiktok.md`
//!    records what to check.
//!
//! What is modelled: the webhook envelope (`client_key`, `event`, `create_time`,
//! `user_openid`, `content`) where `content` is usually a JSON *string*, and the message
//! fields inside it. Parsing is tolerant about field names because TikTok has shipped more
//! than one spelling; every alias is listed next to the field.
//!
//! Access is request only, and outbound sends are capped at 10 messages per conversation per
//! 48 hours, which `limits.rs` encodes so the app refuses locally before TikTok does.

pub mod api;
pub mod channel;
pub mod limits;
pub mod webhook;

pub use api::TikTokConfig;
pub use channel::{AccountBinding, TikTokChannel};
pub use webhook::{events, TikTokMessage, TikTokWebhook};
