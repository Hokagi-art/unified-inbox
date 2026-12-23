//! Handing the account key to a new device.
//!
//! The first device creates the account key. A second device pairs by scanning a QR code
//! that carries a single use, high entropy pairing secret and the pairing id. The relay
//! hands the new device the account key sealed under a key derived from that secret, so the
//! relay never sees the account key in the clear and a stolen QR code stops working once it
//! has been used or its short TTL passes.
//!
//! Both sides bind the wrap to the pairing id and the new device's label, so a relay that
//! swaps one claim for another produces a ciphertext that does not open.

use std::fmt;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::{rngs::OsRng, RngCore};
use zeroize::{Zeroize, ZeroizeOnDrop};

use unified_core::{Error, Result};

use crate::envelope::{Algorithm, SealedEnvelope};
use crate::key::{derive_key, AccountKey, KEY_LEN};

/// HKDF purpose string for the pairing wrap.
pub const PAIRING_INFO: &[u8] = b"unified-inbox/pairing-wrap/v1";

/// The single use secret inside the QR code.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct PairingSecret {
    bytes: [u8; KEY_LEN],
}

impl PairingSecret {
    /// Draw a new secret.
    pub fn generate() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut bytes);
        Self { bytes }
    }

    /// Wrap raw bytes.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Read a secret from its base64url form.
    pub fn from_base64(text: &str) -> Result<Self> {
        let bytes = URL_SAFE_NO_PAD
            .decode(text.trim().as_bytes())
            .map_err(|error| Error::Crypto(format!("pairing secret is not base64url: {error}")))?;
        if bytes.len() != KEY_LEN {
            return Err(Error::Crypto(format!(
                "pairing secret must be {KEY_LEN} bytes"
            )));
        }
        let mut secret = [0u8; KEY_LEN];
        secret.copy_from_slice(&bytes);
        Ok(Self { bytes: secret })
    }

    /// Base64url without padding.
    pub fn to_base64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.bytes)
    }

    /// The raw bytes. Treat them as secret.
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret(<redacted>)")
    }
}

/// The associated data context both sides must agree on.
pub fn pairing_context(pairing_id: &str, device_label: &str) -> String {
    format!("pairing:{pairing_id}:{device_label}")
}

fn wrapping_key(secret: &PairingSecret, pairing_id: &str) -> Result<[u8; KEY_LEN]> {
    derive_key(secret.as_bytes(), Some(pairing_id.as_bytes()), PAIRING_INFO)
}

/// Seal the account key for the device that claims `pairing_id`.
pub fn wrap_account_key(
    secret: &PairingSecret,
    pairing_id: &str,
    device_label: &str,
    key: &AccountKey,
    key_version: u32,
) -> Result<SealedEnvelope> {
    let wrapping = wrapping_key(secret, pairing_id)?;
    let context = pairing_context(pairing_id, device_label);
    SealedEnvelope::seal_with_subkey(
        &wrapping,
        Algorithm::XChaCha20Poly1305,
        key_version,
        &context,
        key.as_bytes(),
    )
}

/// Recover the account key from a pairing envelope.
pub fn unwrap_account_key(
    secret: &PairingSecret,
    pairing_id: &str,
    device_label: &str,
    envelope: &SealedEnvelope,
) -> Result<(AccountKey, u32)> {
    let wrapping = wrapping_key(secret, pairing_id)?;
    let context = pairing_context(pairing_id, device_label);
    let plaintext = envelope.open_with_subkey(&wrapping, &context)?;
    if plaintext.len() != KEY_LEN {
        return Err(Error::Crypto(format!(
            "unwrapped key is {} bytes, expected {KEY_LEN}",
            plaintext.len()
        )));
    }
    Ok((AccountKey::from_slice(&plaintext)?, envelope.key_version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_and_unwrap_round_trip() {
        let account_key = AccountKey::generate();
        let secret = PairingSecret::generate();
        let envelope = wrap_account_key(&secret, "pair-1", "Pixel 8", &account_key, 4).unwrap();
        assert_eq!(envelope.key_version, 4);

        let (recovered, version) =
            unwrap_account_key(&secret, "pair-1", "Pixel 8", &envelope).unwrap();
        assert_eq!(version, 4);
        assert_eq!(recovered.as_bytes(), account_key.as_bytes());
    }

    #[test]
    fn a_different_secret_or_label_does_not_open() {
        let account_key = AccountKey::generate();
        let secret = PairingSecret::generate();
        let envelope = wrap_account_key(&secret, "pair-1", "Pixel 8", &account_key, 1).unwrap();

        assert!(
            unwrap_account_key(&PairingSecret::generate(), "pair-1", "Pixel 8", &envelope).is_err()
        );
        assert!(unwrap_account_key(&secret, "pair-2", "Pixel 8", &envelope).is_err());
        assert!(unwrap_account_key(&secret, "pair-1", "iPhone", &envelope).is_err());
    }

    #[test]
    fn secrets_round_trip_and_never_print() {
        let secret = PairingSecret::generate();
        let text = secret.to_base64();
        assert_eq!(
            PairingSecret::from_base64(&text).unwrap().as_bytes(),
            secret.as_bytes()
        );
        assert_eq!(format!("{secret:?}"), "PairingSecret(<redacted>)");
        assert!(PairingSecret::from_base64("nope").is_err());
    }
}
