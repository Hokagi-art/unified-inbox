#![deny(unsafe_code)]
//! Facebook Messenger adapter, for conversations on a Page the user manages.
//!
//! Inbound: `object: "page"` webhooks, `entry[].messaging[]`, verified with
//! `X-Hub-Signature-256`. Echoes of the Page's own messages come back through the same
//! webhook; they are turned into outbound messages, which is how a second device sees what
//! the first one sent.
//!
//! Outbound: `POST /<version>/<page-id>/messages`. Outside the 24 hour standard messaging
//! window a message needs a tag that Meta approves for the use case; see `limits.rs`.

pub mod api;
pub mod channel;
pub mod limits;
pub mod webhook;

pub use api::{MessengerConfig, GRAPH_API_BASE, GRAPH_API_VERSION};
pub use channel::{AccountBinding, MessengerChannel};
pub use webhook::{events, Messaging, WebhookPayload};
