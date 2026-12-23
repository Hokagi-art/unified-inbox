#![deny(unsafe_code)]
//! Instagram adapter, for a professional account linked to a Page.
//!
//! Instagram direct messages arrive on the same webhook infrastructure as Messenger but with
//! `object: "instagram"`, and outbound messages go to `/<version>/<ig-user-id>/messages`. The
//! recipient is an Instagram scoped id (IGSID), which is not a username.
//!
//! Requirements from Meta's side, all of which the setup runbook walks through: an Instagram
//! professional account, a linked Facebook Page, the `instagram_business_manage_messages`
//! permission, and app review before the app can message people outside its testers.

pub mod api;
pub mod channel;
pub mod limits;
pub mod webhook;

pub use api::{InstagramConfig, GRAPH_API_BASE, GRAPH_API_VERSION};
pub use channel::{AccountBinding, InstagramChannel};
pub use webhook::{events, Messaging, WebhookPayload};
