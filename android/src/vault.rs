//! The app's own secret store: account keys, device tokens and provider credentials.
//!
//! Everything here is sealed with one vault key before it touches the filesystem, so a copy of the
//! app's data directory without that key is useless. The vault key is a 32 byte file in app-private
//! storage; on Android it should be wrapped by the keystore, which is the one piece of this module
//! that needs platform code and is not written yet (see android/README.md).
//!
//! What lives here, and why:
//!
//! - the account key for each linked account, wrapped under that device's relay token, so a device
//!   that loses its token cannot read its own copy;
//! - the relay URL and device token for each account;
//! - the provider credentials for each account, because outbound sends go from the device straight
//!   to the provider and the relay never holds a provider token;
//! - the theme choice, so the app looks the same after a restart.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use unified_core::theme::ThemeSelection;
use unified_core::{Error, Result};
use unified_crypto::{AccountKey, SealedEnvelope};

/// Associated data context for the vault envelope.
pub const VAULT_CONTEXT: &str = "app-vault-v1";

/// The vault format version.
pub const VAULT_VERSION: u32 = 1;

/// Provider credentials for one account. They never leave the device.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Credentials {
    /// `whatsapp`, `messenger`, `instagram`, `tiktok` or `telegram`.
    pub channel: String,
    /// The provider's id for the account.
    pub external_id: String,
    /// What the user calls it.
    pub display_name: String,
    /// Access token or bot token.
    #[serde(default)]
    pub access_token: String,
    /// App secret, used for webhook signatures and never sent anywhere.
    #[serde(default)]
    pub app_secret: String,
    /// Webhook verify token, only meaningful for the Meta channels.
    #[serde(default)]
    pub verify_token: String,
    /// Send endpoint for channels where it is configuration rather than a constant (TikTok).
    #[serde(default)]
    pub send_url: String,
}

/// One linked account as the app remembers it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    /// The app's account id.
    pub account_id: String,
    /// Relay base URL this account syncs from.
    pub relay_url: String,
    /// This device's bearer token for that relay.
    pub device_token: String,
    /// The relay's id for this device. Needed to unwrap the account key and to spot our own row
    /// in the device list.
    pub device_id: String,
    /// Which account key version the sealed key is.
    pub key_version: u32,
    /// The account key, sealed under the device token.
    pub sealed_key: SealedEnvelope,
    /// Provider credentials.
    pub credentials: Credentials,
}

/// Everything the vault holds.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultData {
    /// Format version.
    pub version: u32,
    /// The user's theme choice.
    #[serde(default)]
    pub theme: ThemeSelection,
    /// One entry per linked account.
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
}

impl Default for VaultData {
    fn default() -> Self {
        Self {
            version: VAULT_VERSION,
            theme: ThemeSelection::default(),
            sessions: Vec::new(),
        }
    }
}

/// The sealed vault file plus its key.
pub struct Vault {
    dir: PathBuf,
    key: AccountKey,
    data: VaultData,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("dir", &self.dir)
            .field("sessions", &self.data.sessions.len())
            .finish()
    }
}

impl Vault {
    /// Open the vault in `dir`, creating the key and an empty vault on first run.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)
            .map_err(|error| Error::Storage(format!("cannot create {}: {error}", dir.display())))?;

        let key = load_or_create_key(&dir)?;
        let path = dir.join("vault.json");

        let data = if path.exists() {
            let text = fs::read_to_string(&path)
                .map_err(|error| Error::Storage(format!("cannot read the vault: {error}")))?;
            let envelope: SealedEnvelope = serde_json::from_str(&text)?;
            let plaintext = envelope.open(&key, VAULT_CONTEXT)?;
            let mut data: VaultData = serde_json::from_slice(&plaintext)?;
            if data.version != VAULT_VERSION {
                return Err(Error::Storage(format!(
                    "vault version {} is not supported by this build",
                    data.version
                )));
            }
            // An older vault may predate a field; keep the defaults serde filled in.
            if data.theme.theme_id.is_empty() {
                data.theme.theme_id = ThemeSelection::default().theme_id;
            }
            data
        } else {
            VaultData::default()
        };

        Ok(Self { dir, key, data })
    }

    /// Read the vault contents.
    pub fn data(&self) -> &VaultData {
        &self.data
    }

    /// Change the vault contents. Call [`Vault::save`] afterwards.
    pub fn data_mut(&mut self) -> &mut VaultData {
        &mut self.data
    }

    /// The directory the vault lives in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write the vault back, atomically.
    pub fn save(&self) -> Result<()> {
        let plaintext = serde_json::to_vec(&self.data)?;
        let envelope = SealedEnvelope::seal(&self.key, VAULT_VERSION, VAULT_CONTEXT, &plaintext)?;
        let text = serde_json::to_string(&envelope)?;

        let path = self.dir.join("vault.json");
        let temporary = self.dir.join("vault.json.tmp");
        fs::write(&temporary, text)
            .map_err(|error| Error::Storage(format!("cannot write the vault: {error}")))?;
        fs::rename(&temporary, &path)
            .map_err(|error| Error::Storage(format!("cannot replace the vault: {error}")))?;
        Ok(())
    }

    /// Find the session for an account.
    pub fn session(&self, account_id: &str) -> Option<&SessionRecord> {
        self.data
            .sessions
            .iter()
            .find(|session| session.account_id == account_id)
    }

    /// Insert or replace the session for an account.
    pub fn put_session(&mut self, session: SessionRecord) {
        match self
            .data
            .sessions
            .iter_mut()
            .find(|existing| existing.account_id == session.account_id)
        {
            Some(existing) => *existing = session,
            None => self.data.sessions.push(session),
        }
    }

    /// Remove a session, for a sign out.
    pub fn remove_session(&mut self, account_id: &str) -> bool {
        let before = self.data.sessions.len();
        self.data
            .sessions
            .retain(|session| session.account_id != account_id);
        self.data.sessions.len() != before
    }
}

fn load_or_create_key(dir: &Path) -> Result<AccountKey> {
    let path = dir.join("vault.key");
    if path.exists() {
        let bytes = fs::read(&path)
            .map_err(|error| Error::Storage(format!("cannot read the vault key: {error}")))?;
        return AccountKey::from_slice(&bytes);
    }
    let key = AccountKey::generate();
    fs::write(&path, key.as_bytes())
        .map_err(|error| Error::Storage(format!("cannot write the vault key: {error}")))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unified_core::theme::ThemeMode;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unified-inbox-vault-{name}"));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_new_vault_starts_empty_and_survives_a_reopen() {
        let dir = temp_dir("roundtrip");
        let mut vault = Vault::open(&dir).unwrap();
        assert!(vault.data().sessions.is_empty());
        assert_eq!(vault.data().theme.theme_id, "default");

        vault.data_mut().theme = ThemeSelection::new("midnight", ThemeMode::Dark).unwrap();
        vault.save().unwrap();

        let reopened = Vault::open(&dir).unwrap();
        assert_eq!(reopened.data().theme.theme_id, "midnight");
        assert_eq!(reopened.data().theme.mode, ThemeMode::Dark);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_vault_file_does_not_contain_the_credentials() {
        let dir = temp_dir("sealed");
        let mut vault = Vault::open(&dir).unwrap();
        vault.put_session(SessionRecord {
            account_id: "acc-1".to_owned(),
            relay_url: "https://relay.example.workers.dev".to_owned(),
            device_token: "device-token-secret".to_owned(),
            device_id: "device-1".to_owned(),
            key_version: 1,
            sealed_key: SealedEnvelope {
                v: 1,
                alg: unified_crypto::Algorithm::Aes256Gcm,
                key_version: 1,
                nonce: vec![0u8; 12],
                ciphertext: vec![0u8; 16],
            },
            credentials: Credentials {
                channel: "whatsapp".to_owned(),
                external_id: "pn-1".to_owned(),
                display_name: "Business".to_owned(),
                // Fake token: this fixture exists to prove the vault does not write it to disk.
                access_token: "very-secret-token".to_owned(), // safe-anything:ignore secret.hardcoded-password
                ..Credentials::default()
            },
        });
        vault.save().unwrap();

        let raw = fs::read_to_string(dir.join("vault.json")).unwrap();
        assert!(!raw.contains("very-secret-token"));
        assert!(!raw.contains("device-token-secret"));

        let reopened = Vault::open(&dir).unwrap();
        assert_eq!(reopened.data().sessions.len(), 1);
        assert_eq!(
            reopened.data().sessions[0].credentials.access_token,
            "very-secret-token"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sessions_can_be_replaced_and_removed() {
        let dir = temp_dir("sessions");
        let mut vault = Vault::open(&dir).unwrap();
        let session = SessionRecord {
            account_id: "acc-1".to_owned(),
            relay_url: "https://relay.example.workers.dev".to_owned(),
            device_token: "token".to_owned(),
            device_id: "device-1".to_owned(),
            key_version: 1,
            sealed_key: SealedEnvelope {
                v: 1,
                alg: unified_crypto::Algorithm::Aes256Gcm,
                key_version: 1,
                nonce: vec![0u8; 12],
                ciphertext: vec![0u8; 16],
            },
            credentials: Credentials::default(),
        };
        vault.put_session(session.clone());
        vault.put_session(session);
        assert_eq!(vault.data().sessions.len(), 1);
        assert!(vault.remove_session("acc-1"));
        assert!(!vault.remove_session("acc-1"));
        let _ = fs::remove_dir_all(&dir);
    }
}
