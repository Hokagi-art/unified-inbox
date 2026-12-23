//! The 32 byte account key and its subkeys.

use std::fmt;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

use unified_core::{Error, Result};

/// Length of an account key and of every derived subkey.
pub const KEY_LEN: usize = 32;

/// The per-account symmetric key.
///
/// It is zeroed on drop and its `Debug` output never contains the bytes, so it cannot leak
/// into a log line by accident.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct AccountKey {
    bytes: [u8; KEY_LEN],
}

impl AccountKey {
    /// Draw a new key from the operating system CSPRNG.
    pub fn generate() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut bytes);
        Self { bytes }
    }

    /// Wrap raw bytes that already are a key.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Wrap a slice, checking its length.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != KEY_LEN {
            return Err(Error::Crypto(format!(
                "account key must be {KEY_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(bytes);
        Ok(Self { bytes: key })
    }

    /// The raw bytes. Treat the return value as secret.
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }

    /// Base64url without padding, the form the QR pairing payload carries.
    pub fn to_base64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.bytes)
    }

    /// Read a key from its base64url form.
    pub fn from_base64(text: &str) -> Result<Self> {
        let bytes = URL_SAFE_NO_PAD
            .decode(text.trim().as_bytes())
            .map_err(|error| Error::Crypto(format!("account key is not base64url: {error}")))?;
        Self::from_slice(&bytes)
    }

    /// Derive a subkey for one purpose.
    ///
    /// `info` must be a stable, unique purpose string such as
    /// `b"unified-inbox/relay-storage/v1"`. Changing it changes every ciphertext, so treat
    /// it as part of the on-disk format.
    pub fn subkey(&self, info: &[u8]) -> Result<[u8; KEY_LEN]> {
        derive_key(&self.bytes, None, info)
    }
}

impl fmt::Debug for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountKey(<redacted>)")
    }
}

/// HKDF-SHA256 with an optional salt.
pub fn derive_key(ikm: &[u8], salt: Option<&[u8]>, info: &[u8]) -> Result<[u8; KEY_LEN]> {
    let hkdf = Hkdf::<Sha256>::new(salt, ikm);
    let mut out = [0u8; KEY_LEN];
    hkdf.expand(info, &mut out)
        .map_err(|_| Error::Crypto("hkdf expand rejected the requested length".to_owned()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_are_random_and_the_right_size() {
        let first = AccountKey::generate();
        let second = AccountKey::generate();
        assert_eq!(first.as_bytes().len(), KEY_LEN);
        assert_ne!(first.as_bytes(), second.as_bytes());
    }

    #[test]
    fn base64_round_trips() {
        let key = AccountKey::generate();
        let text = key.to_base64();
        assert!(!text.contains('='));
        assert_eq!(
            AccountKey::from_base64(&text).unwrap().as_bytes(),
            key.as_bytes()
        );
    }

    #[test]
    fn wrong_length_is_rejected() {
        assert!(AccountKey::from_slice(&[0u8; 16]).is_err());
        assert!(AccountKey::from_base64("short").is_err());
    }

    #[test]
    fn subkeys_are_stable_and_purpose_separated() {
        let key = AccountKey::from_bytes([7u8; KEY_LEN]);
        let storage = key.subkey(b"relay-storage/v1").unwrap();
        assert_eq!(storage, key.subkey(b"relay-storage/v1").unwrap());
        assert_ne!(storage, key.subkey(b"relay-push/v1").unwrap());
        assert_ne!(storage, key.as_bytes().to_owned());
    }

    #[test]
    fn debug_never_prints_the_key() {
        let key = AccountKey::from_bytes([9u8; KEY_LEN]);
        let rendered = format!("{key:?}");
        assert_eq!(rendered, "AccountKey(<redacted>)");
        assert!(!rendered.contains("9"));
    }
}
