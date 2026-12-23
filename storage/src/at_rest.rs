//! Encryption at rest: two layers, one of which is the real one.
//!
//! 1. **SQLCipher** encrypts the whole database file, including indexes and free pages.
//!    That is the protection that matters on a lost phone, and it needs the `sqlcipher`
//!    feature plus the Android keystore to hold the key.
//! 2. **A body cipher** seals the `payload` column of messages and outbox rows with the
//!    account key. It hides message content from a database dump that was taken while the
//!    file key was loaded, and it makes a copy of the file useless without the account key.
//!
//! Neither layer is applied automatically: a caller that wants them opts in. This crate
//! never generates keys and never stores them.

use std::fmt;

use unified_core::Result;

/// Seals and opens message bodies.
pub trait BodyCipher: Send + Sync + fmt::Debug {
    /// Seal a body. Returns the ciphertext and the key version used.
    fn seal(&self, plaintext: &[u8]) -> Result<(Vec<u8>, u32)>;

    /// Open a body that was sealed with `key_version`.
    fn open(&self, ciphertext: &[u8], key_version: u32) -> Result<Vec<u8>>;
}

/// The associated data context for device message bodies.
pub const MESSAGE_CONTEXT: &str = "device-message-v1";

/// Use a device key ring as the body cipher.
///
/// Envelopes are stored as their JSON form so a future version can read the key version
/// without knowing the format.
#[cfg(feature = "crypto")]
impl BodyCipher for unified_crypto::DeviceKeyRing {
    fn seal(&self, plaintext: &[u8]) -> Result<(Vec<u8>, u32)> {
        let envelope = self.seal(MESSAGE_CONTEXT, plaintext)?;
        let version = envelope.key_version;
        let bytes = serde_json::to_vec(&envelope)?;
        Ok((bytes, version))
    }

    fn open(&self, ciphertext: &[u8], _key_version: u32) -> Result<Vec<u8>> {
        let envelope: unified_crypto::SealedEnvelope = serde_json::from_slice(ciphertext)?;
        self.open(MESSAGE_CONTEXT, &envelope)
    }
}

/// Apply a SQLCipher key to a freshly opened connection.
///
/// Must run before any other statement touches the file. The key is given as hex, which is
/// how SQLCipher's raw key syntax avoids its own key derivation step.
#[cfg(feature = "sqlcipher")]
pub fn apply_sqlcipher_key(conn: &rusqlite::Connection, hex_key: &str) -> Result<()> {
    use unified_core::Error;

    let trimmed = hex_key.trim();
    let looks_like_hex = trimmed.len() == 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit());
    if !looks_like_hex {
        return Err(Error::Storage(
            "SQLCipher key must be 64 hex characters".to_owned(),
        ));
    }
    conn.execute_batch(&format!("PRAGMA key = \"x'{trimmed}'\";"))
        .map_err(crate::db::map_sql)?;
    // Touch the schema so a wrong key fails here instead of at the first real query.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
        row.get::<_, i64>(0)
    })
    .map_err(crate::db::map_sql)?;
    Ok(())
}

/// What the SQLCipher build assumes, for the docs and the settings screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtRestSummary {
    /// The file is encrypted by SQLCipher in this build.
    pub file_encrypted: bool,
    /// Message bodies are additionally sealed with the account key.
    pub bodies_sealed: bool,
}

impl AtRestSummary {
    /// What this build can promise.
    pub fn current(bodies_sealed: bool) -> Self {
        Self {
            file_encrypted: cfg!(feature = "sqlcipher"),
            bodies_sealed,
        }
    }
}

impl fmt::Display for AtRestSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "file encrypted: {}, bodies sealed: {}",
            self.file_encrypted, self.bodies_sealed
        )
    }
}
