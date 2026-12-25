//! The account key pair: the half of sealing that lets a relay store what it cannot read.
//!
//! Today the relay seals an inbound message with a symmetric account key that it also holds, so it
//! can open what it stored. This module is the other shape: the private half stays on devices, the
//! public half is published, and anyone who holds the public half can seal to it without being able
//! to open the result.
//!
//! ```text
//! account key pair    X25519, private half never leaves a device
//! seal                ephemeral X25519 -> HKDF-SHA256 -> XChaCha20-Poly1305
//! wire format         ephemeral public (32) || nonce (24) || ciphertext
//! ```
//!
//! The associated data is the caller's context, so a blob sealed for one purpose cannot be opened
//! as another. Nothing here is wired into the relay yet; this is the primitive the sealing work
//! stands on, with the tests that say what it must do.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

use unified_core::{Error, Result};

/// Bytes of an ephemeral public key on the wire.
pub const EPHEMERAL_LEN: usize = 32;
/// Bytes of the XChaCha20-Poly1305 nonce.
pub const NONCE_LEN: usize = 24;
/// The HKDF info string. Changing it is a new envelope version, not an edit.
const SEAL_INFO: &str = "account-seal-v1";

/// One account's key pair.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct AccountKeyPair {
    secret: [u8; 32],
}

impl AccountKeyPair {
    /// Draw a new pair from the operating system CSPRNG.
    pub fn generate() -> Self {
        let mut secret = [0u8; 32];
        OsRng.fill_bytes(&mut secret);
        Self { secret }
    }

    /// Rebuild a pair from stored secret bytes, for a device that kept its half.
    pub fn from_secret_bytes(bytes: [u8; 32]) -> Self {
        Self { secret: bytes }
    }

    /// The secret half, for the vault and nothing else.
    pub fn secret_bytes(&self) -> &[u8; 32] {
        &self.secret
    }

    /// The public half, which is what the relay is given.
    pub fn public_bytes(&self) -> [u8; 32] {
        PublicKey::from(&StaticSecret::from(self.secret)).to_bytes()
    }

    /// The public half as the relay expects it: base64url text, no padding.
    pub fn public_key_text(&self) -> String {
        crate::b64::encode_url_safe(&self.public_bytes())
    }

    /// Open a body that travelled as base64 text.
    ///
    /// The relay writes a sealed payload with `btoa`, so it arrives as padded standard base64 while
    /// every other field in the protocol is unpadded base64url. Both are read here.
    pub fn open_text(&self, context: &str, text: &str) -> Result<Vec<u8>> {
        let bytes = crate::b64::decode_any(text)
            .map_err(|error| Error::Crypto(format!("sealed body is not base64: {error}")))?;
        self.open(context.as_bytes(), &bytes)
    }

    /// Seal `plaintext` to a published public key. Anyone can do this; only the holder of the
    /// matching secret can undo it.
    pub fn seal_to(recipient: &[u8; 32], context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        let mut ephemeral = [0u8; 32];
        OsRng.fill_bytes(&mut ephemeral);
        let ephemeral_secret = StaticSecret::from(ephemeral);
        let ephemeral_public = PublicKey::from(&ephemeral_secret);

        let shared = ephemeral_secret.diffie_hellman(&PublicKey::from(*recipient));
        if shared.as_bytes().iter().all(|byte| *byte == 0) {
            // A low-order public key produces an all-zero shared secret. Refusing it is the
            // difference between a handshake and a silent nothing.
            ephemeral.zeroize();
            return Err(Error::Crypto(
                "the recipient public key is not usable".to_owned(),
            ));
        }
        let key = derive(shared.as_bytes(), ephemeral_public.as_bytes(), recipient)?;
        ephemeral.zeroize();

        let cipher = XChaCha20Poly1305::new((&key).into());
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: context,
                },
            )
            .map_err(|_| Error::Crypto("sealing failed".to_owned()))?;

        let mut out = Vec::with_capacity(EPHEMERAL_LEN + NONCE_LEN + ciphertext.len());
        out.extend_from_slice(ephemeral_public.as_bytes());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Open something sealed to this pair's public half.
    pub fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < EPHEMERAL_LEN + NONCE_LEN {
            return Err(Error::Crypto("sealed payload is too short".to_owned()));
        }
        let mut ephemeral = [0u8; 32];
        ephemeral.copy_from_slice(&sealed[..EPHEMERAL_LEN]);
        let nonce = &sealed[EPHEMERAL_LEN..EPHEMERAL_LEN + NONCE_LEN];
        let body = &sealed[EPHEMERAL_LEN + NONCE_LEN..];

        let secret = StaticSecret::from(self.secret);
        let shared = secret.diffie_hellman(&PublicKey::from(ephemeral));
        let own_public = PublicKey::from(&secret).to_bytes();
        let key = derive(shared.as_bytes(), &ephemeral, &own_public)?;

        let cipher = XChaCha20Poly1305::new((&key).into());
        cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: body,
                    aad: context,
                },
            )
            .map_err(|_| Error::Crypto("this payload was not sealed to this account".to_owned()))
    }
}

/// HKDF-SHA256 over the shared secret, salted with both public keys so a sealed blob is bound to
/// the pair it was written for.
fn derive(
    shared: &[u8],
    ephemeral_public: &[u8; 32],
    recipient_public: &[u8; 32],
) -> Result<[u8; 32]> {
    let mut salt = Vec::with_capacity(64);
    salt.extend_from_slice(ephemeral_public);
    salt.extend_from_slice(recipient_public);
    let hk = Hkdf::<Sha256>::new(Some(&salt), shared);
    let mut key = [0u8; 32];
    hk.expand(SEAL_INFO.as_bytes(), &mut key)
        .map_err(|_| Error::Crypto("key derivation failed".to_owned()))?;
    Ok(key)
}

impl std::fmt::Debug for AccountKeyPair {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the bytes.
        formatter.write_str("AccountKeyPair(<secret>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_sealed_to_the_public_half_opens_with_the_secret_half() {
        let pair = AccountKeyPair::generate();
        let sealed = AccountKeyPair::seal_to(&pair.public_bytes(), b"relay-message-v2", b"hello")
            .expect("seal");
        assert_eq!(
            pair.open(b"relay-message-v2", &sealed).expect("open"),
            b"hello"
        );
    }

    #[test]
    fn another_account_cannot_open_it() {
        let pair = AccountKeyPair::generate();
        let other = AccountKeyPair::generate();
        let sealed = AccountKeyPair::seal_to(&pair.public_bytes(), b"ctx", b"hello").expect("seal");
        assert!(other.open(b"ctx", &sealed).is_err());
    }

    #[test]
    fn the_plaintext_is_not_in_the_sealed_bytes() {
        let pair = AccountKeyPair::generate();
        let plaintext = b"the customer asked for the invoice";
        let sealed =
            AccountKeyPair::seal_to(&pair.public_bytes(), b"ctx", plaintext).expect("seal");
        assert!(!sealed
            .windows(plaintext.len())
            .any(|window| window == plaintext));
    }

    #[test]
    fn a_different_context_does_not_open() {
        let pair = AccountKeyPair::generate();
        let sealed = AccountKeyPair::seal_to(&pair.public_bytes(), b"one", b"hello").expect("seal");
        assert!(pair.open(b"two", &sealed).is_err());
    }

    #[test]
    fn the_same_plaintext_seals_differently_every_time() {
        let pair = AccountKeyPair::generate();
        let first = AccountKeyPair::seal_to(&pair.public_bytes(), b"ctx", b"hello").expect("seal");
        let second = AccountKeyPair::seal_to(&pair.public_bytes(), b"ctx", b"hello").expect("seal");
        assert_ne!(first, second);
    }

    #[test]
    fn a_tampered_payload_does_not_open() {
        let pair = AccountKeyPair::generate();
        let mut sealed =
            AccountKeyPair::seal_to(&pair.public_bytes(), b"ctx", b"hello").expect("seal");
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert!(pair.open(b"ctx", &sealed).is_err());
    }

    #[test]
    fn a_truncated_payload_is_an_error_not_a_panic() {
        let pair = AccountKeyPair::generate();
        assert!(pair.open(b"ctx", &[0u8; 10]).is_err());
    }

    #[test]
    fn a_pair_rebuilt_from_bytes_has_the_same_public_half() {
        let pair = AccountKeyPair::generate();
        let rebuilt = AccountKeyPair::from_secret_bytes(*pair.secret_bytes());
        assert_eq!(pair.public_bytes(), rebuilt.public_bytes());
        let sealed = AccountKeyPair::seal_to(&pair.public_bytes(), b"ctx", b"hello").expect("seal");
        assert_eq!(rebuilt.open(b"ctx", &sealed).expect("open"), b"hello");
    }

    #[test]
    fn debug_never_prints_the_secret() {
        let pair = AccountKeyPair::generate();
        assert_eq!(format!("{pair:?}"), "AccountKeyPair(<secret>)");
    }
}
