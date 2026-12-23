//! Error type shared by the core and every channel adapter.

use thiserror::Error;

/// Anything that can go wrong in the core, a channel adapter or the storage layer.
#[derive(Debug, Error)]
pub enum Error {
    /// The channel cannot do this, or this build was compiled without the support.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A provider payload did not look like what the adapter expects.
    #[error("invalid payload: {0}")]
    InvalidPayload(String),
    /// Credentials are missing, expired or rejected by the provider.
    #[error("authentication failed: {0}")]
    Auth(String),
    /// A webhook signature or verify token did not match.
    #[error("webhook signature mismatch")]
    SignatureMismatch,
    /// The HTTP call did not happen or did not return usable JSON.
    #[error("transport error: {0}")]
    Transport(String),
    /// The provider asked us to slow down.
    #[error("rate limited")]
    RateLimited {
        /// Seconds the provider asked us to wait, when it said so.
        retry_after_secs: Option<u64>,
    },
    /// Sealing, opening or deriving keys failed.
    #[error("crypto error: {0}")]
    Crypto(String),
    /// The local database failed.
    #[error("storage error: {0}")]
    Storage(String),
    /// A row already exists that the caller treated as new, such as a provider message id that
    /// has been stored before. Kept apart from [`Error::Storage`] so a duplicate is not reported
    /// as a broken database.
    #[error("conflict: {0}")]
    Conflict(String),
    /// A local send budget (for example TikTok's window limit) is used up.
    #[error("outbound quota exhausted: {max} messages per {window_hours}h")]
    Quota {
        /// Messages allowed per window.
        max: u32,
        /// Window length in hours.
        window_hours: u32,
    },
    /// JSON (de)serialization failed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Convenient result alias.
pub type Result<T> = std::result::Result<T, Error>;
