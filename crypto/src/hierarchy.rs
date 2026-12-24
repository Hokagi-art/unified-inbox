//! The master key and the message keys derived from it.
//!
//! # Why there are two layers
//!
//! A recovery phrase has to keep working for the life of an account. If the phrase wrapped the key
//! that rotates, every rotation would leave it wrapping an old version, and a restore months later
//! would open a key that nothing is written with any more. That is the failure this module exists
//! to prevent.
//!
//! So the key that rotates is not the key the phrase wraps:
//!
//! ```text
//! master key         32 bytes, generated once, never rotated, never leaves the client unwrapped
//! message key vN     HKDF-SHA256(master, info = "message-v{N}", salt = account id)
//! ```
//!
//! Rotation is "derive the next message key", not "mint a new random key". Every version is
//! reachable from the master, so a device that holds the master can read any version it is given,
//! and the recovery blob never goes stale.
//!
//! # What this does not change
//!
//! The relay still holds a key that can open messages, because it still has to seal inbound
//! payloads and wrap the key for each device. Splitting the hierarchy makes recovery correct; it
//! does not make the system end to end encrypted. `docs/security-model.md` says that in the same
//! words.

use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

use unified_core::{Error, Result};

use crate::key::{AccountKey, KEY_LEN};

/// The master key: the one secret a recovery phrase wraps.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey {
    bytes: [u8; KEY_LEN],
}

impl MasterKey {
    /// Draw a new master from the operating system CSPRNG. Called once, at bootstrap.
    pub fn generate() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut bytes);
        Self { bytes }
    }

    /// Wrap raw bytes that are already a master key, for example one just unwrapped from a
    /// recovery blob.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Wrap a slice, checking its length.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != KEY_LEN {
            return Err(Error::Crypto(format!(
                "master key must be {KEY_LEN} bytes, got {}",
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

    /// The message key for one version.
    ///
    /// The version is in the `info` string and the account id is the salt, so two accounts that
    /// somehow shared a master would still not share message keys, and a key derived for version 3
    /// can never be confused with one derived for version 4.
    pub fn message_key(&self, account_id: &str, version: u32) -> AccountKey {
        let hk = Hkdf::<Sha256>::new(Some(account_id.as_bytes()), &self.bytes);
        let mut out = [0u8; KEY_LEN];
        // 32 bytes is far below HKDF's output limit, so this cannot fail.
        hk.expand(format!("message-v{version}").as_bytes(), &mut out)
            .expect("32 bytes is a valid HKDF output length");
        AccountKey::from_bytes(out)
    }

    /// Eight characters that name the account this master belongs to, shown beside the recovery
    /// phrase. Crockford's alphabet, so a human can read it back without confusing O with 0.
    pub fn fingerprint(&self, account_id: &str) -> String {
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let hk = Hkdf::<Sha256>::new(Some(account_id.as_bytes()), &self.bytes);
        let mut out = [0u8; 8];
        hk.expand(b"account-fingerprint-v1", &mut out)
            .expect("8 bytes is a valid HKDF output length");
        out.iter()
            .map(|byte| ALPHABET[(byte & 0x1f) as usize] as char)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Revoking a device by incrementing the version does not revoke anything.
    ///
    /// The message key for every version is derived from the same master, so a device that still
    /// holds the master derives the next version for itself. This test exists so that nobody reads
    /// "rotate the key" in a design document and believes a stolen phone has been cut off.
    #[test]
    fn incrementing_the_version_does_not_stop_a_device_that_holds_the_master() {
        let master = MasterKey::generate();
        let stolen_phone = master.clone();
        let before = master.message_key("acc-1", 1);
        // The owner revokes the device and moves to version 2.
        let after = master.message_key("acc-1", 2);
        assert_ne!(before.as_bytes(), after.as_bytes());
        // The device that still holds the master reads it anyway.
        assert_eq!(
            stolen_phone.message_key("acc-1", 2).as_bytes(),
            after.as_bytes()
        );
    }

    /// Replacing the master is what actually cuts a device off.
    #[test]
    fn replacing_the_master_stops_a_device_that_only_holds_the_old_one() {
        let old_master = MasterKey::generate();
        let stolen_phone = old_master.clone();
        let new_master = MasterKey::generate();
        let written_after = new_master.message_key("acc-1", 1);
        assert_ne!(
            stolen_phone.message_key("acc-1", 1).as_bytes(),
            written_after.as_bytes()
        );
    }

    /// Generated, not derived.
    ///
    /// Two boots draw two masters, so nothing about the key material comes from a phrase. A master
    /// restored from bytes is the only way to arrive at the same one twice, which is what a
    /// recovery blob holding the wrapped master would do.
    #[test]
    fn masters_are_drawn_fresh_each_time_and_never_derived() {
        let first = MasterKey::generate();
        let second = MasterKey::generate();
        assert_ne!(first.as_bytes(), second.as_bytes());
        let restored = MasterKey::from_slice(first.as_bytes()).unwrap();
        assert_eq!(first.as_bytes(), restored.as_bytes());
    }

    #[test]
    fn the_same_master_and_version_derive_the_same_key() {
        let master = MasterKey::generate();
        let a = master.message_key("acc-1", 1);
        let b = master.message_key("acc-1", 1);
        assert_eq!(a.as_bytes(), b.as_bytes());
    }

    #[test]
    fn each_version_is_a_different_key() {
        let master = MasterKey::generate();
        let v1 = master.message_key("acc-1", 1);
        let v2 = master.message_key("acc-1", 2);
        assert_ne!(v1.as_bytes(), v2.as_bytes());
    }

    #[test]
    fn two_accounts_do_not_share_message_keys() {
        let master = MasterKey::generate();
        assert_ne!(
            master.message_key("acc-1", 1).as_bytes(),
            master.message_key("acc-2", 1).as_bytes()
        );
    }

    #[test]
    fn a_rotated_version_is_still_reachable_from_the_master() {
        // The point of the split: a device that holds the master can open every version, which is
        // what a restore months after a rotation depends on.
        let master = MasterKey::generate();
        for version in 1..=64 {
            let key = master.message_key("acc-1", version);
            assert_eq!(key.as_bytes().len(), KEY_LEN);
        }
        assert_ne!(
            master.message_key("acc-1", 63).as_bytes(),
            master.message_key("acc-1", 64).as_bytes()
        );
    }

    #[test]
    fn a_master_restored_from_bytes_behaves_like_the_original() {
        let master = MasterKey::generate();
        let restored = MasterKey::from_slice(master.as_bytes()).expect("32 bytes");
        assert_eq!(
            master.message_key("acc-1", 7).as_bytes(),
            restored.message_key("acc-1", 7).as_bytes()
        );
        assert_eq!(master.fingerprint("acc-1"), restored.fingerprint("acc-1"));
    }

    #[test]
    fn the_fingerprint_is_eight_crockford_characters() {
        let master = MasterKey::generate();
        let fingerprint = master.fingerprint("acc-1");
        assert_eq!(fingerprint.chars().count(), 8);
        assert!(fingerprint
            .chars()
            .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
    }

    #[test]
    fn a_master_of_the_wrong_length_is_rejected() {
        assert!(MasterKey::from_slice(&[0u8; 16]).is_err());
    }
}
