// The default build is free of unsafe code. The TDLib bindings need FFI, so the deny is
// lifted only when that feature is on.
#![cfg_attr(not(feature = "tdlib"), deny(unsafe_code))]
//! Telegram: Bot API for bots, TDLib for real user accounts.
//!
//! Two adapters, two very different situations:
//!
//! - [`channel::TelegramBotChannel`] speaks the Bot API over HTTPS. A bot can only see
//!   messages people send to it, and the Bot API does not echo the bot's own messages back,
//!   so a bot account is inbound only in this build.
//! - `user::TelegramUserChannel` (feature `tdlib`) drives TDLib, Telegram's official client
//!   library, for a real user account. This is the only channel in the project where adding
//!   accounts is genuinely unlimited: each account is its own TDLib client with its own
//!   session directory. TDLib is a native library and is not vendored here.
//!
//! Unofficial Telegram libraries are deliberately not used: the whole point of this project is
//! to keep the user's accounts in good standing.

pub mod api;
pub mod channel;
pub mod limits;
pub mod webhook;

#[cfg(feature = "tdlib")]
pub mod tdlib;
#[cfg(feature = "tdlib")]
pub mod user;

pub use api::BotConfig;
pub use channel::{AccountBinding, TelegramBotChannel};
pub use webhook::{events, Chat, Message, Update, User};
