//! The sync cursor.
//!
//! Every stored message gets a per-account sequence number on the relay. A device stores
//! the highest sequence it has and asks for everything after it. The cursor is opaque to
//! the relay, so the app can add fields later without a relay deploy.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::ids::AccountId;

/// Where a device is in an account's stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCursor {
    /// Format version, so an old cursor can be rejected instead of misread.
    pub version: u8,
    /// Which account the cursor belongs to.
    pub account_id: AccountId,
    /// Highest sequence number the device holds.
    pub seq: u64,
    /// When the device last advanced it.
    pub updated_at: Option<DateTime<Utc>>,
}

impl SyncCursor {
    /// The only cursor format this build understands.
    pub const VERSION: u8 = 1;

    /// A cursor at the beginning of an account's stream.
    pub fn initial(account_id: AccountId) -> Self {
        Self {
            version: Self::VERSION,
            account_id,
            seq: 0,
            updated_at: None,
        }
    }

    /// Move the cursor forward. Going backwards is a bug, so it is an error.
    pub fn advance(&mut self, seq: u64, at: DateTime<Utc>) -> Result<()> {
        if seq < self.seq {
            return Err(Error::InvalidPayload(format!(
                "cursor cannot move backwards: {} -> {seq}",
                self.seq
            )));
        }
        self.seq = seq;
        self.updated_at = Some(at);
        Ok(())
    }

    /// Encode for storage or for an HTTP header.
    pub fn encode(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Decode and validate.
    pub fn decode(value: &str) -> Result<Self> {
        let bytes = URL_SAFE_NO_PAD
            .decode(value.trim())
            .map_err(|error| Error::InvalidPayload(format!("cursor is not base64url: {error}")))?;
        let cursor: SyncCursor = serde_json::from_slice(&bytes)?;
        if cursor.version != Self::VERSION {
            return Err(Error::InvalidPayload(format!(
                "unsupported cursor version {}",
                cursor.version
            )));
        }
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn cursor_round_trips() {
        let mut cursor = SyncCursor::initial(AccountId::new("acc"));
        cursor
            .advance(42, Utc.with_ymd_and_hms(2026, 12, 23, 9, 0, 0).unwrap())
            .unwrap();
        let encoded = cursor.encode().unwrap();
        assert!(!encoded.contains('='));
        assert_eq!(SyncCursor::decode(&encoded).unwrap(), cursor);
    }

    #[test]
    fn cursor_refuses_to_go_backwards() {
        let mut cursor = SyncCursor::initial(AccountId::new("acc"));
        cursor.advance(10, Utc::now()).unwrap();
        assert!(cursor.advance(9, Utc::now()).is_err());
        assert!(cursor.advance(10, Utc::now()).is_ok());
    }

    #[test]
    fn junk_is_rejected() {
        assert!(SyncCursor::decode("not-a-cursor!!").is_err());
        let wrong_version =
            URL_SAFE_NO_PAD.encode(br#"{"version":2,"account_id":"a","seq":1,"updated_at":null}"#);
        assert!(SyncCursor::decode(&wrong_version).is_err());
    }
}
