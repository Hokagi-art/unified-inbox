#![deny(unsafe_code)]
//! The device database.
//!
//! One SQLite file per device, holding accounts, threads, messages, sync cursors and the
//! outbox. [`Store`] is the whole public surface the Android bridge needs; [`Database`] and
//! the repositories are there for tests and for tools that want finer access.
//!
//! Two layers of at-rest protection are available and neither is on by default:
//! SQLCipher for the file (feature `sqlcipher`) and a [`BodyCipher`] that seals message
//! payloads with the account key (feature `crypto`). See `docs/security-model.md` for what
//! each one does and does not hide.

pub mod at_rest;
pub mod db;
pub mod migrations;
pub mod store;

pub use at_rest::{AtRestSummary, BodyCipher, MESSAGE_CONTEXT};
pub use db::Database;
pub use migrations::{latest_version, Migration, MIGRATIONS};
pub use store::{
    DraftRecord,
    AccountRecord, OutboundRecord, Store, StoreStats, UiSettings, ACCENTS, CALENDARS, LANGUAGES,
    TIME_FORMATS,
};
