//! A versioned set of account keys, one of which is active.
//!
//! Rotation on device revocation adds a version instead of replacing one, because messages
//! already stored are still sealed under the old version. Old versions are retired only
//! once their messages have expired on the relay and been read by every remaining device.

use std::collections::BTreeMap;

use unified_core::{Error, Result};

use crate::envelope::SealedEnvelope;
use crate::key::AccountKey;

/// The keys a device holds for one account.
#[derive(Debug, Clone)]
pub struct DeviceKeyRing {
    active_version: u32,
    keys: BTreeMap<u32, AccountKey>,
}

impl DeviceKeyRing {
    /// Start a ring with the first key at version 1.
    pub fn new(key: AccountKey) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(1, key);
        Self {
            active_version: 1,
            keys,
        }
    }

    /// Start a ring with an explicit active version, for a device that paired into an
    /// account which has already rotated.
    pub fn with_active_version(key: AccountKey, version: u32) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(version, key);
        Self {
            active_version: version,
            keys,
        }
    }

    /// The version new ciphertext is sealed with.
    pub fn active_version(&self) -> u32 {
        self.active_version
    }

    /// Every version held, oldest first.
    pub fn versions(&self) -> Vec<u32> {
        self.keys.keys().copied().collect()
    }

    /// One key by version.
    pub fn key(&self, version: u32) -> Option<&AccountKey> {
        self.keys.get(&version)
    }

    /// Add a key for an existing version, for a device catching up after a rotation.
    pub fn insert(&mut self, version: u32, key: AccountKey) -> Result<()> {
        if self.keys.contains_key(&version) {
            return Err(Error::Crypto(format!(
                "key version {version} is already in the ring"
            )));
        }
        self.keys.insert(version, key);
        if version > self.active_version {
            self.active_version = version;
        }
        Ok(())
    }

    /// Add a new key and make it active. Returns the new version.
    pub fn rotate(&mut self, key: AccountKey) -> u32 {
        let version = self.active_version + 1;
        self.keys.insert(version, key);
        self.active_version = version;
        version
    }

    /// Drop an old version. The active version cannot be retired.
    pub fn retire(&mut self, version: u32) -> Result<()> {
        if version == self.active_version {
            return Err(Error::Crypto(
                "cannot retire the active key version".to_owned(),
            ));
        }
        if self.keys.remove(&version).is_none() {
            return Err(Error::Crypto(format!("no key version {version}")));
        }
        Ok(())
    }

    /// Seal with the active key.
    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Result<SealedEnvelope> {
        let key = self
            .key(self.active_version)
            .ok_or_else(|| Error::Crypto("active key version is missing".to_owned()))?;
        SealedEnvelope::seal(key, self.active_version, context, plaintext)
    }

    /// Open with whichever version the envelope names.
    pub fn open(&self, context: &str, envelope: &SealedEnvelope) -> Result<Vec<u8>> {
        let key = self.key(envelope.key_version).ok_or_else(|| {
            Error::Crypto(format!(
                "envelope needs key version {} which this device does not have",
                envelope.key_version
            ))
        })?;
        envelope.open(key, context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: &str = "device-record-v1";

    #[test]
    fn rotation_keeps_old_messages_readable() {
        let mut ring = DeviceKeyRing::new(AccountKey::generate());
        let old = ring.seal(CONTEXT, b"before rotation").unwrap();

        let new_version = ring.rotate(AccountKey::generate());
        assert_eq!(new_version, 2);
        assert_eq!(ring.active_version(), 2);
        assert_eq!(ring.versions(), vec![1, 2]);

        let fresh = ring.seal(CONTEXT, b"after rotation").unwrap();
        assert_eq!(fresh.key_version, 2);
        assert_eq!(ring.open(CONTEXT, &old).unwrap(), b"before rotation");
        assert_eq!(ring.open(CONTEXT, &fresh).unwrap(), b"after rotation");
    }

    #[test]
    fn a_device_without_the_version_cannot_open() {
        let other = DeviceKeyRing::new(AccountKey::generate());
        let mut ring = DeviceKeyRing::new(AccountKey::generate());
        ring.rotate(AccountKey::generate());
        let envelope = ring.seal(CONTEXT, b"new").unwrap();

        assert!(other.open(CONTEXT, &envelope).is_err());
    }

    #[test]
    fn retiring_old_versions_works_but_not_the_active_one() {
        let mut ring = DeviceKeyRing::new(AccountKey::generate());
        ring.rotate(AccountKey::generate());
        assert!(ring.retire(1).is_ok());
        assert_eq!(ring.versions(), vec![2]);
        assert!(ring.retire(2).is_err());
        assert!(ring.retire(7).is_err());
    }

    #[test]
    fn duplicate_insert_is_refused() {
        let mut ring = DeviceKeyRing::new(AccountKey::generate());
        assert!(ring.insert(1, AccountKey::generate()).is_err());
        assert!(ring.insert(2, AccountKey::generate()).is_ok());
        assert_eq!(ring.active_version(), 2);
    }
}
