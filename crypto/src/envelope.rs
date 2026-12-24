//! Sealed envelopes: the only shape ciphertext takes in this project.
//!
//! An envelope carries its own version, algorithm and key version, and the associated data
//! covers that header. Swapping the header, the algorithm or the key version of a stored
//! envelope makes it fail to open instead of decrypting to something else.

use serde::{Deserialize, Serialize};

use unified_core::{Error, Result};

use crate::key::{derive_key, AccountKey};

/// The only envelope format this build writes.
pub const ENVELOPE_VERSION: u8 = 1;

/// Nonce length for XChaCha20-Poly1305.
pub const XCHACHA_NONCE_LEN: usize = 24;

/// Nonce length for AES-256-GCM.
pub const AES_GCM_NONCE_LEN: usize = 12;

/// Cipher used to produce an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    /// XChaCha20-Poly1305, used for everything a device seals.
    XChaCha20Poly1305,
    /// AES-256-GCM, used by the Cloudflare Worker, whose WebCrypto has no XChaCha20.
    Aes256Gcm,
}

impl Algorithm {
    /// Stable numeric id used inside the associated data.
    pub fn id(self) -> u8 {
        match self {
            Algorithm::XChaCha20Poly1305 => 1,
            Algorithm::Aes256Gcm => 2,
        }
    }

    /// Read the numeric id back.
    pub fn from_id(id: u8) -> Result<Self> {
        match id {
            1 => Ok(Algorithm::XChaCha20Poly1305),
            2 => Ok(Algorithm::Aes256Gcm),
            other => Err(Error::Crypto(format!("unknown envelope algorithm {other}"))),
        }
    }

    /// Nonce length in bytes.
    pub fn nonce_len(self) -> usize {
        match self {
            Algorithm::XChaCha20Poly1305 => XCHACHA_NONCE_LEN,
            Algorithm::Aes256Gcm => AES_GCM_NONCE_LEN,
        }
    }

    /// Name as it appears in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Algorithm::XChaCha20Poly1305 => "xchacha20_poly1305",
            Algorithm::Aes256Gcm => "aes256_gcm",
        }
    }
}

/// Ciphertext plus everything needed to open it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SealedEnvelope {
    /// Envelope format version.
    pub v: u8,
    /// Which cipher produced the ciphertext.
    pub alg: Algorithm,
    /// Which account key version opened it.
    pub key_version: u32,
    /// Nonce, base64 in JSON.
    #[serde(with = "crate::b64")]
    pub nonce: Vec<u8>,
    /// Ciphertext including the authentication tag, base64 in JSON.
    #[serde(with = "crate::b64")]
    pub ciphertext: Vec<u8>,
}

impl SealedEnvelope {
    /// Seal with the account key, deriving a subkey from `context`.
    ///
    /// `context` is a stable purpose string. The same string is required to open, so keep
    /// it with the stored data.
    pub fn seal(
        key: &AccountKey,
        key_version: u32,
        context: &str,
        plaintext: &[u8],
    ) -> Result<Self> {
        let subkey = key.subkey(context.as_bytes())?;
        Self::seal_with_subkey(
            &subkey,
            Algorithm::XChaCha20Poly1305,
            key_version,
            context,
            plaintext,
        )
    }

    /// Seal with an already derived subkey.
    pub fn seal_with_subkey(
        subkey: &[u8; 32],
        alg: Algorithm,
        key_version: u32,
        context: &str,
        plaintext: &[u8],
    ) -> Result<Self> {
        let nonce = random_nonce(alg);
        let mut envelope = SealedEnvelope {
            v: ENVELOPE_VERSION,
            alg,
            key_version,
            nonce,
            ciphertext: Vec::new(),
        };
        let aad = associated_data(context, &envelope.header());
        envelope.ciphertext = match alg {
            Algorithm::XChaCha20Poly1305 => xchacha_seal(subkey, &envelope.nonce, &aad, plaintext)?,
            Algorithm::Aes256Gcm => aes_gcm_seal(subkey, &envelope.nonce, &aad, plaintext)?,
        };
        Ok(envelope)
    }

    /// Open with the account key, deriving the same subkey the sealer used.
    pub fn open(&self, key: &AccountKey, context: &str) -> Result<Vec<u8>> {
        let subkey = key.subkey(context.as_bytes())?;
        self.open_with_subkey(&subkey, context)
    }

    /// Open with an already derived subkey.
    pub fn open_with_subkey(&self, subkey: &[u8; 32], context: &str) -> Result<Vec<u8>> {
        if self.v != ENVELOPE_VERSION {
            return Err(Error::Crypto(format!(
                "unsupported envelope version {}",
                self.v
            )));
        }
        if self.nonce.len() != self.alg.nonce_len() {
            return Err(Error::Crypto(format!(
                "{} needs a {} byte nonce, envelope has {}",
                self.alg.as_str(),
                self.alg.nonce_len(),
                self.nonce.len()
            )));
        }
        let aad = associated_data(context, &self.header());
        match self.alg {
            Algorithm::XChaCha20Poly1305 => {
                xchacha_open(subkey, &self.nonce, &aad, &self.ciphertext)
            }
            Algorithm::Aes256Gcm => aes_gcm_open(subkey, &self.nonce, &aad, &self.ciphertext),
        }
    }

    /// The header bytes that the associated data covers.
    fn header(&self) -> Vec<u8> {
        let mut header = Vec::with_capacity(6);
        header.push(self.v);
        header.push(self.alg.id());
        header.extend_from_slice(&self.key_version.to_be_bytes());
        header
    }
}

fn random_nonce(alg: Algorithm) -> Vec<u8> {
    use rand::{rngs::OsRng, RngCore};
    let mut nonce = vec![0u8; alg.nonce_len()];
    OsRng.fill_bytes(&mut nonce);
    nonce
}

fn associated_data(context: &str, header: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(context.len() + header.len() + 1);
    aad.extend_from_slice(context.as_bytes());
    aad.push(0);
    aad.extend_from_slice(header);
    aad
}

fn xchacha_seal(key: &[u8; 32], nonce: &[u8], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{XChaCha20Poly1305, XNonce};

    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| Error::Crypto("xchacha rejected the key length".to_owned()))?;
    cipher
        .encrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("xchacha seal failed".to_owned()))
}

fn xchacha_open(key: &[u8; 32], nonce: &[u8], aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{XChaCha20Poly1305, XNonce};

    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| Error::Crypto("xchacha rejected the key length".to_owned()))?;
    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("envelope did not open".to_owned()))
}

fn aes_gcm_seal(key: &[u8; 32], nonce: &[u8], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};

    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Crypto("aes-gcm rejected the key length".to_owned()))?;
    cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("aes-gcm seal failed".to_owned()))
}

fn aes_gcm_open(key: &[u8; 32], nonce: &[u8], aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};

    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| Error::Crypto("aes-gcm rejected the key length".to_owned()))?;
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("envelope did not open".to_owned()))
}

/// Context the relay seals stored message payloads with.
///
/// The Cloudflare Worker has the same constant in `src/envelope.ts`. The subkey is
/// `HKDF-SHA256(account key, no salt, this string)` and the associated data binds the envelope
/// header, so both sides produce byte identical output for the same input.
pub const RELAY_MESSAGE_CONTEXT: &str = "relay-message-v1";

/// Derive the relay message subkey, the same one the Worker derives with WebCrypto.
pub fn relay_message_subkey(key: &AccountKey) -> Result<[u8; 32]> {
    derive_key(key.as_bytes(), None, RELAY_MESSAGE_CONTEXT.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: &str = "relay-message-v1";

    /// The defect the plan exists to remove, written down as a test.
    ///
    /// The relay seals an inbound provider payload with the account key, and the relay is the
    /// party that holds that key. So the same key that seals can open, which is why a database dump
    /// plus the relay's own secrets is readable. When sealing moves to a public key this test
    /// should stop compiling, which is the point of it.
    #[test]
    fn the_relay_can_open_what_it_seals_today() {
        let relay_holds_this_key = AccountKey::generate();
        let envelope = SealedEnvelope::seal(
            &relay_holds_this_key,
            1,
            CONTEXT,
            b"plaintext from the provider",
        )
        .unwrap();
        assert_eq!(
            envelope.open(&relay_holds_this_key, CONTEXT).unwrap(),
            b"plaintext from the provider"
        );
    }

    /// The reaction question, answered in bytes rather than by reading the code.
    ///
    /// A reaction travels as a `NormalizedEvent` of kind `reaction` and is sealed the same way a
    /// message is. This seals one and looks for the emoji in the ciphertext: if it is there, the
    /// envelope is not doing its job for reactions.
    #[test]
    fn a_reaction_emoji_does_not_appear_in_the_sealed_bytes() {
        let key = AccountKey::generate();
        let payload = br#"{"kind":"reaction","event":{"emoji":"\u{1F44D}","removed":false}}"#;
        let emoji = "\u{1F44D}".as_bytes();
        let envelope = SealedEnvelope::seal(&key, 1, CONTEXT, payload).unwrap();
        let ciphertext = envelope.ciphertext.clone();
        assert!(
            !ciphertext
                .windows(emoji.len())
                .any(|window| window == emoji),
            "the emoji appears in the ciphertext"
        );
        assert_eq!(envelope.open(&key, CONTEXT).unwrap(), payload);
    }

    #[test]
    fn xchacha_round_trips() {
        let key = AccountKey::generate();
        let envelope = SealedEnvelope::seal(&key, 3, CONTEXT, b"hello inbox").unwrap();
        assert_eq!(envelope.v, ENVELOPE_VERSION);
        assert_eq!(envelope.alg, Algorithm::XChaCha20Poly1305);
        assert_eq!(envelope.nonce.len(), XCHACHA_NONCE_LEN);
        assert_eq!(envelope.key_version, 3);
        assert_eq!(envelope.open(&key, CONTEXT).unwrap(), b"hello inbox");
    }

    #[test]
    fn aes_gcm_round_trips_for_the_worker() {
        let key = AccountKey::generate();
        let subkey = relay_message_subkey(&key).unwrap();
        let envelope = SealedEnvelope::seal_with_subkey(
            &subkey,
            Algorithm::Aes256Gcm,
            1,
            CONTEXT,
            b"from the relay",
        )
        .unwrap();
        assert_eq!(envelope.nonce.len(), AES_GCM_NONCE_LEN);
        assert_eq!(envelope.open(&key, CONTEXT).unwrap(), b"from the relay");
    }

    #[test]
    fn wrong_context_key_or_version_fails() {
        let key = AccountKey::generate();
        let envelope = SealedEnvelope::seal(&key, 1, CONTEXT, b"secret").unwrap();

        assert!(envelope.open(&key, "other-context").is_err());
        assert!(envelope.open(&AccountKey::generate(), CONTEXT).is_err());

        let mut bumped = envelope.clone();
        bumped.key_version = 2;
        assert!(bumped.open(&key, CONTEXT).is_err());
    }

    #[test]
    fn tampered_ciphertext_or_nonce_fails() {
        let key = AccountKey::generate();
        let envelope = SealedEnvelope::seal(&key, 1, CONTEXT, b"secret").unwrap();

        let mut tampered = envelope.clone();
        tampered.ciphertext[0] ^= 0x01;
        assert!(tampered.open(&key, CONTEXT).is_err());

        let mut short_nonce = envelope.clone();
        short_nonce.nonce.truncate(12);
        assert!(short_nonce.open(&key, CONTEXT).is_err());
    }

    #[test]
    fn algorithm_cannot_be_swapped() {
        let key = AccountKey::generate();
        let mut envelope = SealedEnvelope::seal(&key, 1, CONTEXT, b"secret").unwrap();
        envelope.alg = Algorithm::Aes256Gcm;
        assert!(envelope.open(&key, CONTEXT).is_err());
    }

    #[test]
    fn envelopes_serialize_with_base64_bytes() {
        let key = AccountKey::generate();
        let envelope = SealedEnvelope::seal(&key, 1, CONTEXT, b"secret").unwrap();
        let json = serde_json::to_value(&envelope).unwrap();
        assert!(json["nonce"].as_str().unwrap().len() > 20);
        assert!(json["ciphertext"].as_str().unwrap().len() > 5);
        let back: SealedEnvelope = serde_json::from_value(json).unwrap();
        assert_eq!(back, envelope);
    }

    #[test]
    fn algorithm_ids_round_trip() {
        for alg in [Algorithm::XChaCha20Poly1305, Algorithm::Aes256Gcm] {
            assert_eq!(Algorithm::from_id(alg.id()).unwrap(), alg);
        }
        assert!(Algorithm::from_id(9).is_err());
    }
}
