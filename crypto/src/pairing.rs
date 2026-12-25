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

/// Prefix the relay's own ticket hash uses. Both sides hash the same bytes.
const PAIRING_SECRET_HASH_PREFIX: &[u8] = b"unified-inbox/secret-hash/v1";

/// HKDF purpose string for the pairing wrap.
const PAIRING_INFO: &[u8] = b"unified-inbox/pairing-wrap/v1";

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

/// What a new device receives in a pairing blob: the account's key pair and its message key.
///
/// The pair is the half that makes a sealed message unreadable to the relay, so the blob that
/// carries it is wrapped by the device that already holds it, under a secret the relay never sees.
#[derive(Clone)]
pub struct PairingBlob {
    /// The account's X25519 secret.
    pub pair: crate::AccountKeyPair,
    /// The account message key the device seals its own outbound work with.
    pub account_key: AccountKey,
    /// Which key version that message key is.
    pub key_version: u32,
}

impl PairingBlob {
    /// Bytes on the wire: pair, message key, then the version big endian.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(KEY_LEN * 2 + 4);
        out.extend_from_slice(self.pair.secret_bytes());
        out.extend_from_slice(self.account_key.as_bytes());
        out.extend_from_slice(&self.key_version.to_be_bytes());
        out
    }

    /// Read bytes written by [`Self::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != KEY_LEN * 2 + 4 {
            return Err(Error::Crypto(format!(
                "a pairing blob is {} bytes, got {}",
                KEY_LEN * 2 + 4,
                bytes.len()
            )));
        }
        let mut secret = [0u8; KEY_LEN];
        secret.copy_from_slice(&bytes[..KEY_LEN]);
        let account_key = AccountKey::from_slice(&bytes[KEY_LEN..KEY_LEN * 2])?;
        let version = u32::from_be_bytes([
            bytes[KEY_LEN * 2],
            bytes[KEY_LEN * 2 + 1],
            bytes[KEY_LEN * 2 + 2],
            bytes[KEY_LEN * 2 + 3],
        ]);
        Ok(Self {
            pair: crate::AccountKeyPair::from_secret_bytes(secret),
            account_key,
            key_version: version,
        })
    }
}

/// The hash the relay stores for a pairing ticket: SHA-256 over a fixed prefix and the secret text,
/// hex.
///
/// A device that draws its own secret sends this instead of the secret, which is how the relay can
/// check a claim without ever holding the means to open what the secret wraps.
pub fn pairing_secret_hash(secret: &PairingSecret) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(PAIRING_SECRET_HASH_PREFIX);
    hasher.update(secret.to_base64().as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The associated data for a blob. The device label is not in it on purpose: the label belongs to
/// the device that claims the ticket, and the blob is made before that device exists.
pub fn pairing_blob_context(pairing_id: &str) -> String {
    format!("pairing-blob:{pairing_id}")
}

/// Wrap the account's key material for the device that claims `pairing_id`.
pub fn wrap_pairing_blob(
    secret: &PairingSecret,
    pairing_id: &str,
    blob: &PairingBlob,
) -> Result<SealedEnvelope> {
    let wrapping = wrapping_key(secret, pairing_id)?;
    SealedEnvelope::seal_with_subkey(
        &wrapping,
        Algorithm::XChaCha20Poly1305,
        blob.key_version,
        &pairing_blob_context(pairing_id),
        &blob.to_bytes(),
    )
}

/// Recover the account's key material from a pairing blob.
pub fn unwrap_pairing_blob(
    secret: &PairingSecret,
    pairing_id: &str,
    envelope: &SealedEnvelope,
) -> Result<PairingBlob> {
    let wrapping = wrapping_key(secret, pairing_id)?;
    let plaintext = envelope.open_with_subkey(&wrapping, &pairing_blob_context(pairing_id))?;
    PairingBlob::from_bytes(&plaintext)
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

    #[test]
    fn a_pairing_blob_carries_the_pair_and_the_message_key() {
        let secret = PairingSecret::generate();
        let pair = crate::AccountKeyPair::generate();
        let key = AccountKey::generate();
        let blob = PairingBlob {
            pair: crate::AccountKeyPair::from_secret_bytes(*pair.secret_bytes()),
            account_key: key.clone(),
            key_version: 3,
        };

        let sealed = wrap_pairing_blob(&secret, "pair-1", &blob).expect("wrap");
        let opened = unwrap_pairing_blob(&secret, "pair-1", &sealed).expect("open");
        assert_eq!(opened.pair.secret_bytes(), pair.secret_bytes());
        assert_eq!(opened.account_key.as_bytes(), key.as_bytes());
        assert_eq!(opened.key_version, 3);

        // Another secret cannot open it, and neither can another ticket id.
        let other = PairingSecret::generate();
        assert!(unwrap_pairing_blob(&other, "pair-1", &sealed).is_err());
        assert!(unwrap_pairing_blob(&secret, "pair-2", &sealed).is_err());
    }

    #[test]
    fn a_blob_of_the_wrong_size_is_refused() {
        assert!(PairingBlob::from_bytes(&[0u8; 10]).is_err());
    }

    #[test]
    fn the_secret_hash_matches_what_the_relay_computes() {
        // The relay hashes the base64url text of the secret, not the raw bytes, with this prefix.
        let secret = PairingSecret::from_bytes([7u8; 32]);
        let text = secret.to_base64();
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(b"unified-inbox/secret-hash/v1");
        hasher.update(text.as_bytes());
        let expected: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(pairing_secret_hash(&secret), expected);
        assert_eq!(pairing_secret_hash(&secret).len(), 64);
    }
}
