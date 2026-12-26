//! The app's own secret store: account keys, device tokens and provider credentials.
//!
//! Everything here is sealed with one vault key before it touches the filesystem, so a copy of the
//! app's data directory without that key is useless.
//!
//! The vault key itself is the thing that has to be protected, and how depends on the platform:
//!
//! - On Android it is wrapped by a key inside the Android Keystore, hardware backed where the phone
//!   has a StrongBox. The Keystore never exports its key, so the wrapped file beside the vault is
//!   useless to anyone who copies the app's data directory.
//! - Everywhere else, and as a fallback when the Keystore is unusable, it is a plain 32 byte file in
//!   app-private storage. That is the older behaviour and it is kept deliberately: a device that
//!   cannot wrap must still open its vault rather than look wiped.
//!
//! A vault written by an older build has the plain file and no wrapped one, so the first start after
//! the upgrade migrates it: wrap, read the blob back, and only then remove the plain file. If any of
//! that fails the plain file stays and the app keeps working from it.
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
use unified_crypto::{AccountKey, AccountKeyPair, SealedEnvelope};

/// Associated data context for the vault envelope.
pub const VAULT_CONTEXT: &str = "app-vault-v1";

/// The vault format version.
pub const VAULT_VERSION: u32 = 1;

/// The vault key, wrapped by whatever protects it on this device.
const WRAPPED_KEY_FILE: &str = "vault.key.wrapped";

/// The vault key as a plain file: what builds before the Keystore wrap wrote, and the fallback.
const PLAIN_KEY_FILE: &str = "vault.key";

/// The session's account key is sealed under the vault key, so this device can open its own key.
pub const KEY_WRAP_VAULT: &str = "vault-key";

/// The session's account key is sealed under the relay token: what builds before stage 1 wrote.
/// A record with this marker is migrated the first time the vault is opened.
pub const KEY_WRAP_TOKEN: &str = "relay-token";

/// Context the session key is sealed under, bound to the account so a sealed key cannot be
/// moved from one session to another.
fn session_key_context(account_id: &str) -> String {
    format!("session-key-v1:{account_id}")
}

/// What protects the vault key on this device.
///
/// The point of the trait is that the migration is ordinary Rust that a test can drive: the Keystore
/// half is three JNI calls and cannot be tested off a phone, so everything that decides whether a
/// key is safe to delete lives here instead.
pub trait KeyGuard: std::fmt::Debug {
    /// Seal the raw 32 byte key into a blob that is safe to write to the filesystem.
    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>>;
    /// Recover the raw key from such a blob.
    fn unwrap(&self, blob: &[u8]) -> Result<Vec<u8>>;
    /// One short phrase for the log and the Settings line: what holds the key here.
    fn describe(&self) -> String;
}

/// The key is stored as it is. Used off Android, and as the fallback when the Keystore fails.
#[derive(Debug, Default)]
pub struct FileGuard;

impl KeyGuard for FileGuard {
    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>> {
        Ok(key.to_vec())
    }

    fn unwrap(&self, blob: &[u8]) -> Result<Vec<u8>> {
        Ok(blob.to_vec())
    }

    fn describe(&self) -> String {
        "a plain file in app-private storage".to_owned()
    }
}

/// The Android Keystore holds a wrapping key that it will not export.
#[cfg(target_os = "android")]
#[derive(Debug, Default)]
pub struct KeystoreGuard;

#[cfg(target_os = "android")]
impl KeyGuard for KeystoreGuard {
    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>> {
        crate::keystore::wrap(key)
    }

    fn unwrap(&self, blob: &[u8]) -> Result<Vec<u8>> {
        crate::keystore::unwrap(blob)
    }

    fn describe(&self) -> String {
        "a key in the Android Keystore".to_owned()
    }
}

/// What this build can use on this device.
pub fn platform_guard() -> Box<dyn KeyGuard> {
    #[cfg(target_os = "android")]
    {
        if crate::keystore::available() {
            return Box::new(KeystoreGuard);
        }
    }
    Box::new(FileGuard)
}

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
    /// The account key, sealed under the vault key (see [`KEY_WRAP_VAULT`]). Records written
    /// before that existed carry [`KEY_WRAP_TOKEN`] and are re-sealed on the next open.
    pub sealed_key: SealedEnvelope,
    /// Which key `sealed_key` is sealed under. Missing in older vaults, which means the token.
    #[serde(default = "default_key_wrap")]
    pub key_wrap: String,
    /// Provider credentials.
    pub credentials: Credentials,
    /// The account's X25519 secret, sealed under the vault key.
    ///
    /// This is the half that makes a sealed message unreadable to the relay, so it lives where the
    /// account key lives. A record written before sealed messages existed has none, and the app
    /// draws one on the next connect.
    #[serde(default)]
    pub sealed_account_pair: Option<SealedEnvelope>,
    /// Whether this device has published the public half to the relay. Missing in older vaults,
    /// which means it has not.
    #[serde(default)]
    pub public_key_published: bool,
    /// Whether this device has registered the account's webhook with the provider. Only Telegram
    /// needs it, and only a device that holds the bot token can do it. Missing in older vaults,
    /// which means it has not, so the app tries once more the next time it starts.
    #[serde(default)]
    pub webhook_registered: bool,
}

/// Associated data for the account key pair: per account, so a pair sealed for one account cannot
/// be opened as another's.
fn account_pair_context(account_id: &str) -> String {
    format!("unified-inbox/account-pair/v1/{account_id}")
}

fn default_key_wrap() -> String {
    KEY_WRAP_TOKEN.to_owned()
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
    /// What protects the key here, for the Settings line. Says what is true on this device.
    protection: String,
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
        Self::open_with(dir, platform_guard().as_ref())
    }

    /// Open the vault with a specific guard. Tests use this to drive the migration.
    pub fn open_with(dir: impl AsRef<Path>, guard: &dyn KeyGuard) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)
            .map_err(|error| Error::Storage(format!("cannot create {}: {error}", dir.display())))?;

        let (key, protection) = load_or_create_key(&dir, guard)?;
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

        Ok(Self {
            dir,
            key,
            data,
            protection,
        })
    }

    /// Seal an account key for a session, under the vault key.
    ///
    /// The relay hands out its copy sealed under the device token, which ties the device's own
    /// key to a credential the relay issues. This is the local form: the vault key opens it, so a
    /// device with no relay token, or a revoked one, can still read the key it already holds.
    pub fn seal_session_key(
        &self,
        account_id: &str,
        key: &AccountKey,
        version: u32,
    ) -> Result<SealedEnvelope> {
        // `version` is the key version, and it is inside the associated data, so it is sealed
        // with rather than written on afterwards.
        SealedEnvelope::seal(
            &self.key,
            version,
            &session_key_context(account_id),
            key.as_bytes(),
        )
    }

    /// Open a session's account key. Fails for a record that is still sealed under the token.
    pub fn open_session_key(&self, session: &SessionRecord) -> Result<AccountKey> {
        if session.key_wrap != KEY_WRAP_VAULT {
            return Err(Error::Storage(format!(
                "the key for {} is still sealed under its relay token and has not been migrated; \
                 it cannot be opened without that token",
                session.account_id
            )));
        }
        let plaintext = session
            .sealed_key
            .open(&self.key, &session_key_context(&session.account_id))?;
        AccountKey::from_slice(&plaintext)
    }

    /// Seal an account key pair for a session, under the vault key.
    pub fn seal_account_pair(
        &self,
        account_id: &str,
        secret: &[u8; 32],
        version: u32,
    ) -> Result<SealedEnvelope> {
        SealedEnvelope::seal(
            &self.key,
            version,
            &account_pair_context(account_id),
            secret,
        )
    }

    /// Open a session's account key pair, if this device has one.
    pub fn open_account_pair(&self, session: &SessionRecord) -> Result<Option<AccountKeyPair>> {
        let Some(sealed) = session.sealed_account_pair.as_ref() else {
            return Ok(None);
        };
        let plaintext = sealed.open(&self.key, &account_pair_context(&session.account_id))?;
        let bytes: [u8; 32] = plaintext.as_slice().try_into().map_err(|_| {
            Error::Storage(format!(
                "the account key pair for {} is not 32 bytes",
                session.account_id
            ))
        })?;
        Ok(Some(AccountKeyPair::from_secret_bytes(bytes)))
    }

    /// What protects the vault key on this device, in a phrase for the Settings line.
    pub fn key_protection(&self) -> &str {
        &self.protection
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

fn load_or_create_key(dir: &Path, guard: &dyn KeyGuard) -> Result<(AccountKey, String)> {
    let wrapped_path = dir.join(WRAPPED_KEY_FILE);
    let plain_path = dir.join(PLAIN_KEY_FILE);

    // The normal path: a key that is already sealed by whatever protects it here.
    if wrapped_path.exists() {
        let blob = fs::read(&wrapped_path)
            .map_err(|error| Error::Storage(format!("cannot read the vault key: {error}")))?;
        let raw = guard.unwrap(&blob).map_err(|error| {
            // Deliberately not recoverable by starting again: a new key would open an empty vault
            // and the app would look like every account had been wiped. Say what happened instead.
            Error::Storage(format!(
                "the vault key is sealed with {} and this device cannot open it ({error}). The \
                 accounts in this vault need that key; nothing has been deleted.",
                guard.describe()
            ))
        })?;
        return Ok((AccountKey::from_slice(&raw)?, guard.describe()));
    }

    // An older build kept the key as a plain file. Wrap it, prove the blob opens, then remove it.
    if plain_path.exists() {
        let raw = fs::read(&plain_path)
            .map_err(|error| Error::Storage(format!("cannot read the vault key: {error}")))?;
        let key = AccountKey::from_slice(&raw)?;
        match wrap_and_store(dir, guard, &key) {
            Ok(()) => {
                scrub_and_remove(&plain_path);
                eprintln!(
                    "vault: the key is now sealed with {}, the plain file is gone",
                    guard.describe()
                );
                return Ok((key, guard.describe()));
            }
            Err(error) => {
                // Keeping the old file is the whole point: an upgrade that loses the vault is
                // worse than an upgrade that wraps later.
                eprintln!(
                    "vault: the key could not be sealed with {} ({error}); it stays a plain file \
                     and the app keeps working",
                    guard.describe()
                );
                return Ok((key, FileGuard.describe()));
            }
        }
    }

    // First run.
    let key = AccountKey::generate();
    match wrap_and_store(dir, guard, &key) {
        Ok(()) => Ok((key, guard.describe())),
        Err(error) => {
            eprintln!(
                "vault: a new key could not be sealed with {} ({error}); storing it as a plain \
                 file so the app works",
                guard.describe()
            );
            fs::write(&plain_path, key.as_bytes())
                .map_err(|error| Error::Storage(format!("cannot write the vault key: {error}")))?;
            Ok((key, FileGuard.describe()))
        }
    }
}

/// Wrap `key`, read the blob back, and only then write it.
///
/// The read-back is the point: a blob that was written but cannot be opened is worse than no blob
/// at all, because the plain file it replaced is already gone by the time anyone finds out.
fn wrap_and_store(dir: &Path, guard: &dyn KeyGuard, key: &AccountKey) -> Result<()> {
    let blob = guard.wrap(key.as_bytes())?;
    let check = guard.unwrap(&blob)?;
    if check != key.as_bytes() {
        return Err(Error::Storage(
            "the sealed vault key did not survive a round trip".to_owned(),
        ));
    }
    let path = dir.join(WRAPPED_KEY_FILE);
    let temporary = dir.join("vault.key.wrapped.tmp");
    fs::write(&temporary, &blob)
        .map_err(|error| Error::Storage(format!("cannot write the vault key: {error}")))?;
    fs::rename(&temporary, &path)
        .map_err(|error| Error::Storage(format!("cannot replace the vault key: {error}")))?;
    Ok(())
}

/// Overwrite the old key file before unlinking it.
///
/// On flash storage this is not a guarantee, since the old blocks may survive the overwrite. It is
/// still worth doing: the alternative is leaving 32 readable bytes named `vault.key` on disk for
/// the life of the install.
fn scrub_and_remove(path: &Path) {
    if let Ok(metadata) = fs::metadata(path) {
        let _ = fs::write(path, vec![0u8; metadata.len() as usize]);
    }
    let _ = fs::remove_file(path);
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

    /// A guard that really transforms the key, so a test can tell a wrapped blob from a raw one.
    #[derive(Debug, Default)]
    struct XorGuard;

    const XOR_TAG: &[u8] = b"wrapped:";

    impl KeyGuard for XorGuard {
        fn wrap(&self, key: &[u8]) -> Result<Vec<u8>> {
            let mut blob = XOR_TAG.to_vec();
            blob.extend(key.iter().map(|byte| byte ^ 0xa5));
            Ok(blob)
        }

        fn unwrap(&self, blob: &[u8]) -> Result<Vec<u8>> {
            let body = blob
                .strip_prefix(XOR_TAG)
                .ok_or_else(|| Error::Storage("not a wrapped key".to_owned()))?;
            Ok(body.iter().map(|byte| byte ^ 0xa5).collect())
        }

        fn describe(&self) -> String {
            "a test guard".to_owned()
        }
    }

    /// A guard that cannot wrap at all, which is what a phone with a broken Keystore looks like.
    #[derive(Debug, Default)]
    struct BrokenGuard;

    impl KeyGuard for BrokenGuard {
        fn wrap(&self, _key: &[u8]) -> Result<Vec<u8>> {
            Err(Error::Crypto("the keystore refused".to_owned()))
        }

        fn unwrap(&self, _blob: &[u8]) -> Result<Vec<u8>> {
            Err(Error::Crypto("the keystore refused".to_owned()))
        }

        fn describe(&self) -> String {
            "a broken keystore".to_owned()
        }
    }

    #[test]
    fn a_new_vault_seals_its_key_and_reopens() {
        let dir = temp_dir("wrapped-new");
        let guard = XorGuard;
        let mut vault = Vault::open_with(&dir, &guard).unwrap();
        vault.data_mut().theme = ThemeSelection::new("midnight", ThemeMode::Dark).unwrap();
        vault.save().unwrap();

        let blob = fs::read(dir.join(WRAPPED_KEY_FILE)).unwrap();
        assert!(blob.starts_with(XOR_TAG), "the key must be sealed, not raw");
        assert!(
            !dir.join(PLAIN_KEY_FILE).exists(),
            "no plain key may be written"
        );
        assert_eq!(vault.key_protection(), "a test guard");

        let reopened = Vault::open_with(&dir, &guard).unwrap();
        assert_eq!(reopened.data().theme.theme_id, "midnight");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plain_key_from_an_older_build_is_migrated_without_losing_the_vault() {
        let dir = temp_dir("wrapped-migrate");
        // What the previous build left behind: a raw key file and a vault sealed with it.
        let key = AccountKey::generate();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PLAIN_KEY_FILE), key.as_bytes()).unwrap();
        let plaintext = serde_json::to_vec(&VaultData::default()).unwrap();
        let envelope =
            SealedEnvelope::seal(&key, VAULT_VERSION, VAULT_CONTEXT, &plaintext).unwrap();
        fs::write(
            dir.join("vault.json"),
            serde_json::to_string(&envelope).unwrap(),
        )
        .unwrap();

        let vault = Vault::open_with(&dir, &XorGuard).unwrap();

        // The vault opened with the same key, so its contents are intact rather than recreated.
        assert_eq!(vault.data().theme.theme_id, "default");
        assert_eq!(vault.key_protection(), "a test guard");
        // And the plain file is gone, replaced by a blob that is not the raw key.
        assert!(
            !dir.join(PLAIN_KEY_FILE).exists(),
            "the plain key must be removed"
        );
        let blob = fs::read(dir.join(WRAPPED_KEY_FILE)).unwrap();
        assert!(blob.starts_with(XOR_TAG));
        assert_ne!(&blob[XOR_TAG.len()..], key.as_bytes());

        // A second open reads the wrapped key, so the migration is done once.
        let again = Vault::open_with(&dir, &XorGuard).unwrap();
        assert_eq!(again.data().theme.theme_id, "default");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_migration_that_cannot_wrap_keeps_the_plain_key_and_the_app_still_opens() {
        let dir = temp_dir("wrapped-broken");
        let key = AccountKey::generate();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PLAIN_KEY_FILE), key.as_bytes()).unwrap();
        let plaintext = serde_json::to_vec(&VaultData::default()).unwrap();
        let envelope =
            SealedEnvelope::seal(&key, VAULT_VERSION, VAULT_CONTEXT, &plaintext).unwrap();
        fs::write(
            dir.join("vault.json"),
            serde_json::to_string(&envelope).unwrap(),
        )
        .unwrap();

        let vault = Vault::open_with(&dir, &BrokenGuard).unwrap();

        assert_eq!(vault.data().theme.theme_id, "default");
        assert_eq!(vault.key_protection(), FileGuard.describe());
        assert!(
            dir.join(PLAIN_KEY_FILE).exists(),
            "the plain key must survive"
        );
        assert!(
            !dir.join(WRAPPED_KEY_FILE).exists(),
            "nothing sealed was written"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_that_cannot_be_unwrapped_stops_the_app_instead_of_starting_empty() {
        let dir = temp_dir("wrapped-unreadable");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(WRAPPED_KEY_FILE),
            b"not a key this device can open",
        )
        .unwrap();
        fs::write(dir.join("vault.json"), "{}").unwrap();

        let error = Vault::open_with(&dir, &XorGuard).unwrap_err();
        let message = format!("{error}");
        assert!(message.contains("cannot open it"), "got: {message}");
        assert!(
            message.contains("nothing has been deleted"),
            "got: {message}"
        );
        // Nothing was created in its place: no new key, no new vault.
        assert_eq!(
            fs::read(dir.join(WRAPPED_KEY_FILE)).unwrap(),
            b"not a key this device can open"
        );
        assert!(!dir.join(PLAIN_KEY_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_key_is_sealed_under_the_vault_key_and_opens_without_a_token() {
        let dir = temp_dir("session-key");
        let vault = Vault::open_with(&dir, &XorGuard).unwrap();
        let key = AccountKey::generate();
        let sealed = vault.seal_session_key("acc-1", &key, 3).unwrap();

        let record = SessionRecord {
            account_id: "acc-1".to_owned(),
            relay_url: "https://relay.example.workers.dev".to_owned(),
            // A token this device will not have any more, which is the point of the change.
            device_token: String::new(),
            device_id: "device-1".to_owned(),
            key_version: 3,
            sealed_key: sealed,
            key_wrap: KEY_WRAP_VAULT.to_owned(),
            credentials: Credentials::default(),
        };
        let opened = vault.open_session_key(&record).unwrap();
        assert_eq!(opened.as_bytes(), key.as_bytes());

        // Bound to the account: the same envelope must not open under a different id.
        let mut other = record.clone();
        other.account_id = "acc-2".to_owned();
        assert!(vault.open_session_key(&other).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_still_sealed_under_its_token_is_refused_with_a_specific_message() {
        let dir = temp_dir("session-token");
        let vault = Vault::open_with(&dir, &XorGuard).unwrap();
        let record = SessionRecord {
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
            key_wrap: KEY_WRAP_TOKEN.to_owned(),
            credentials: Credentials::default(),
        };
        let error = format!("{}", vault.open_session_key(&record).unwrap_err());
        assert!(error.contains("has not been migrated"), "got: {error}");
        assert!(error.contains("acc-1"), "got: {error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_first_run_that_cannot_wrap_still_gives_a_working_vault() {
        let dir = temp_dir("wrapped-first-broken");
        let mut vault = Vault::open_with(&dir, &BrokenGuard).unwrap();
        vault.data_mut().theme = ThemeSelection::new("midnight", ThemeMode::Dark).unwrap();
        vault.save().unwrap();

        assert!(dir.join(PLAIN_KEY_FILE).exists());
        assert_eq!(vault.key_protection(), FileGuard.describe());
        let reopened = Vault::open_with(&dir, &BrokenGuard).unwrap();
        assert_eq!(reopened.data().theme.theme_id, "midnight");
        let _ = fs::remove_dir_all(&dir);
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
            key_wrap: KEY_WRAP_VAULT.to_owned(),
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
            key_wrap: KEY_WRAP_VAULT.to_owned(),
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
