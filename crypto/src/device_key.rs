//! Wrapping the account key under a device token.
//!
//! After a device is revoked the account key is rotated. Every remaining device has to receive
//! the new key, and the relay is the only party that can hand it out. It seals the new key under
//! a key derived from that device's own bearer token, so a different device's token, or a stolen
//! database without the tokens, cannot open it.
//!
//! The Cloudflare Worker implements the same derivation in `src/envelope.ts`
//! (`DEVICE_KEY_WRAP_INFO`). Byte layout:
//!
//! - subkey  = HKDF-SHA256(ikm = device token, salt = account id, info = the info string below)
//! - context = `device-key:<account id>:<device id>`
//! - envelope = AES-256-GCM, associated data covers the context and the envelope header

use unified_core::{Error, Result};

use crate::envelope::{Algorithm, SealedEnvelope};
use crate::key::{derive_key, AccountKey, KEY_LEN};

/// HKDF purpose string for the device token wrap.
pub const DEVICE_KEY_WRAP_INFO: &[u8] = b"unified-inbox/device-key-wrap/v1";

/// Associated data context both sides must agree on.
pub fn device_context(account_id: &str, device_id: &str) -> String {
    format!("device-key:{account_id}:{device_id}")
}

/// Seal the account key for one device.
pub fn wrap_for_device_token(
    device_token: &str,
    account_id: &str,
    device_id: &str,
    key_version: u32,
    key: &AccountKey,
) -> Result<SealedEnvelope> {
    let subkey = derive_key(
        device_token.as_bytes(),
        Some(account_id.as_bytes()),
        DEVICE_KEY_WRAP_INFO,
    )?;
    SealedEnvelope::seal_with_subkey(
        &subkey,
        Algorithm::Aes256Gcm,
        key_version,
        &device_context(account_id, device_id),
        key.as_bytes(),
    )
}

/// Recover the account key from a device token wrap.
pub fn unwrap_from_device_token(
    device_token: &str,
    account_id: &str,
    device_id: &str,
    envelope: &SealedEnvelope,
) -> Result<(AccountKey, u32)> {
    let subkey = derive_key(
        device_token.as_bytes(),
        Some(account_id.as_bytes()),
        DEVICE_KEY_WRAP_INFO,
    )?;
    let plaintext = envelope.open_with_subkey(&subkey, &device_context(account_id, device_id))?;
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
    fn a_device_gets_its_own_copy_of_the_key() {
        let key = AccountKey::generate();
        let envelope = wrap_for_device_token("token-1", "acc-1", "device-1", 2, &key).unwrap();
        assert_eq!(envelope.key_version, 2);
        assert_eq!(envelope.alg, Algorithm::Aes256Gcm);

        let (recovered, version) =
            unwrap_from_device_token("token-1", "acc-1", "device-1", &envelope).unwrap();
        assert_eq!(version, 2);
        assert_eq!(recovered.as_bytes(), key.as_bytes());
    }

    #[test]
    fn another_device_or_account_cannot_open_it() {
        let key = AccountKey::generate();
        let envelope = wrap_for_device_token("token-1", "acc-1", "device-1", 1, &key).unwrap();

        assert!(unwrap_from_device_token("token-2", "acc-1", "device-1", &envelope).is_err());
        assert!(unwrap_from_device_token("token-1", "acc-2", "device-1", &envelope).is_err());
        assert!(unwrap_from_device_token("token-1", "acc-1", "device-2", &envelope).is_err());
    }
}
