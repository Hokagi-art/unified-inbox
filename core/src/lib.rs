#![deny(unsafe_code)]
#![warn(missing_debug_implementations)]
//! Core domain model and the channel abstraction.
//!
//! Everything a channel adapter needs is here: the normalized message types, the
//! [`Channel`] trait, webhook request/response types, the inbox thread model, the sync
//! cursor and the outbound quota helper. Nothing in this crate knows about Meta, TikTok
//! or Telegram, so adding a channel never means editing the core.
//!
//! The crate is `#![deny(unsafe_code)]` on purpose: it is linked into an Android app and
//! the unsafe surface belongs to the TDLib bindings in `unified-channel-telegram`.

pub mod channel;
pub mod cursor;
pub mod domain;
pub mod error;
pub mod ids;
pub mod inbox;
pub mod quota;
pub mod registry;
pub mod sync;
pub mod theme;
pub mod transport;
pub mod webhook;

pub use channel::{
    Channel, ChannelCapabilities, OutboundBody, OutboundWindow, SendReceipt, SendRequest,
    WebhookEvent, WebhookOutcome, WebhookRequest,
};
pub use cursor::SyncCursor;
pub use domain::{
    AccountRef, Attachment, AttachmentKind, ChannelId, DeliveryStatus, Direction, Message,
    MessageKind, Reaction, StatusUpdate,
};
pub use error::{Error, Result};
pub use ids::{AccountId, ConversationId, DeviceId, MessageId, ThreadId};
pub use inbox::{Inbox, Thread, ThreadSummary};
pub use registry::ChannelRegistry;
pub use sync::{fan_out, DevicePlatform, DeviceState, SyncBatch};
pub use theme::{ThemeMode, ThemeSelection};
