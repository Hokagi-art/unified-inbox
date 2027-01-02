//! Everything the UI reads from, and the only place that talks to `unified-storage`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::Utc;

use unified_core::theme::{ThemeMode, ThemeSelection};
use unified_core::{
    AccountId, AccountRef, ChannelId, Direction, ThreadId, ThreadSummary, WebhookEvent,
};
use unified_crypto::{unwrap_from_device_token, AccountKeyPair, DeviceKeyRing};
use unified_storage::{AccountRecord, AtRestSummary, Store};

use crate::format;
use crate::vault::{SessionRecord, Vault};
use crate::{AccountRow, DeviceRow, FolderPill, MessageRow, ThreadRow};

/// Anything that can go wrong in the app layer.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// A core, crypto or channel error.
    #[error(transparent)]
    Core(#[from] unified_core::Error),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A JSON error.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// Anything the UI should show as a sentence.
    #[error("{0}")]
    Other(String),
}

/// One linked account, ready to use.
#[derive(Clone, Debug)]
pub struct Session {
    /// What the vault remembers.
    pub record: SessionRecord,
    /// The account reference the core wants.
    pub account: AccountRef,
    /// The account keys this device holds.
    pub keyring: DeviceKeyRing,
    /// The account's key pair, when this device holds it. A message sealed to the public half
    /// cannot be opened without it.
    pub pair: Option<AccountKeyPair>,
}

/// The app state: the local database, the vault and the derived view data.
pub struct AppState {
    /// Where fetched media lives, next to the database that describes it.
    pub media_dir: std::path::PathBuf,
    /// The device database.
    ///
    /// Kept inside the state lock rather than behind an `Arc`: a SQLite connection is `Send` but
    /// not `Sync`, so `Arc<Store>` would make the whole state unusable from a background task. A
    /// send therefore locks, queues, unlocks, sends, then locks again to record the outcome.
    pub store: Store,
    /// The sealed secret store.
    pub vault: Vault,
    /// Linked accounts by account id.
    pub sessions: HashMap<String, Session>,
    /// Threads, newest first.
    pub threads: Vec<ThreadSummary>,
    /// The open thread.
    pub selected: Option<ThreadId>,
    /// Which folder the strip has selected: "all", or an account id.
    pub folder: String,
    /// Which folders each conversation is in, refreshed on every reload so filtering the list does
    /// not query the database once per row.
    pub memberships: std::collections::HashMap<String, Vec<String>>,
    /// True when the interface language reads right to left, which is what picks the strip's
    /// "All" label and the status line's words.
    pub rtl: bool,
    /// Twelve-hour clock, from the settings. On by default.
    pub hour12: bool,
    /// What the search field holds. Empty means no search is active.
    pub query: String,
    /// What the platform says about light and dark. Android reports it; on desktop it is false.
    pub system_dark: bool,
    /// Where the database and vault live.
    pub data_dir: PathBuf,
    /// Counts the photos that have landed on the disk since the app started.
    ///
    /// A photo is downloaded on a background thread, and Slint draws only what the UI thread tells
    /// it to draw: without a number for the UI thread to notice, a file that arrives while a
    /// conversation is open stays invisible until something else rebuilds the list. He described
    /// exactly that - he had to press تحديث before the picture appeared.
    pub media_landed: u64,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("sessions", &self.sessions.len())
            .field("threads", &self.threads.len())
            .finish()
    }
}

/// Where the person was, in the store's meta table. See `AppState::remember_place`.
const PLACE_SCREEN: &str = "ui.place.screen";
const PLACE_THREAD: &str = "ui.place.thread";
const PLACE_DRAFT: &str = "ui.place.draft";

impl AppState {
    /// Open the database and vault, and register every linked account with the store.
    pub fn boot(data_dir: impl AsRef<Path>) -> Result<Self, AppError> {
        let data_dir = data_dir.as_ref().to_path_buf();
        let media_dir = data_dir.join("media");
        let store = Store::open(data_dir.join("inbox.sqlite"))?;
        let mut vault = Vault::open(&data_dir)?;
        // Before the sessions are read: a first run has to find the sample accounts in the vault.
        if let Err(error) = crate::sample::seed_if_needed(&store, &mut vault, &data_dir) {
            eprintln!("sample data could not be written: {error}");
        }

        let mut sessions = HashMap::new();
        for record in vault.data().sessions.clone() {
            // Records written before the vault key held the session key are re-sealed here, while
            // the token that opens them is still in the record.
            // A record that cannot be re-sealed stops the start, the same way an unreadable vault
            // key does. Continuing would leave a record that only the relay token can open, and the
            // next start, on a device without that token, would find it unreadable with no way to
            // say why. Loud now is cheaper than mysterious later.
            let record = Self::seal_session_key_static(&mut vault, record).map_err(|error| {
                AppError::Other(format!(
                    "a linked account cannot be opened on this device and was not silently \
                     dropped: {error}"
                ))
            })?;
            match Self::session_from_record(&store, &vault, record) {
                Ok(session) => {
                    sessions.insert(session.record.account_id.clone(), session);
                }
                Err(error) => {
                    // One unreadable session must not stop the app from opening the others.
                    eprintln!("skipping a session that could not be opened: {error}");
                }
            }
        }

        // A draft is marked approved before its send starts, so a double tap cannot send twice.
        // The other side of that: if the app dies mid-send, the row would sit approved and unsent
        // for ever. On boot, anything still approved goes back to pending, where a person can see
        // it and decide again. Sends are recorded as sent when they succeed, so nothing is lost.
        if let Err(error) = store.reopen_stranded_drafts() {
            eprintln!("could not return stranded drafts to pending: {error}");
        }

        // Read the language before the store moves into the state: the strip's "All" label and the
        // status line are worded from it.
        let rtl = store
            .ui_settings()
            .map(|settings| settings.language == "ar")
            .unwrap_or(false);
        // Twelve-hour unless the settings say otherwise; the default lives in the store.
        let hour12 = store
            .ui_settings()
            .map(|settings| settings.time_format != "24")
            .unwrap_or(true);

        let mut state = Self {
            store,
            vault,
            sessions,
            threads: Vec::new(),
            selected: None,
            folder: "all".to_owned(),
            memberships: std::collections::HashMap::new(),
            rtl,
            hour12,
            query: String::new(),
            system_dark: false,
            data_dir,
            media_dir,
            media_landed: 0,
        };
        state.reload()?;
        Ok(state)
    }

    fn session_from_record(
        store: &Store,
        vault: &Vault,
        record: SessionRecord,
    ) -> Result<Session, AppError> {
        let channel: ChannelId = record.credentials.channel.parse()?;
        let account = AccountRef::new(
            channel,
            AccountId::new(record.account_id.clone()),
            record.credentials.external_id.clone(),
        );

        store.register_account(&AccountRecord {
            id: account.account_id.clone(),
            channel,
            external_id: record.credentials.external_id.clone(),
            display_name: record.credentials.display_name.clone(),
            key_version: record.key_version,
            created_at: Utc::now(),
        })?;

        // The vault key opens this, not the relay token: a device that has lost its token, or had
        // it revoked, can still read the key it already holds.
        let key = vault.open_session_key(&record)?;
        let version = record.key_version;

        let pair = vault.open_account_pair(&record)?;

        Ok(Session {
            record,
            account,
            keyring: DeviceKeyRing::with_active_version(key, version),
            pair,
        })
    }

    /// Add or replace a session and persist it.
    pub fn put_session(&mut self, record: SessionRecord) -> Result<(), AppError> {
        let record = self.seal_session_key(record)?;
        let session = Self::session_from_record(&self.store, &self.vault, record.clone())?;
        self.vault.put_session(record.clone());
        self.vault.save()?;
        self.sessions.insert(record.account_id.clone(), session);
        Ok(())
    }

    /// The same re-seal, for boot, where the state does not exist yet.
    fn seal_session_key_static(
        vault: &mut Vault,
        mut record: SessionRecord,
    ) -> Result<SessionRecord, AppError> {
        if record.key_wrap == crate::vault::KEY_WRAP_VAULT {
            return Ok(record);
        }
        let (key, version) = unwrap_from_device_token(
            &record.device_token,
            &record.account_id,
            &record.device_id,
            &record.sealed_key,
        )?;
        record.sealed_key = vault.seal_session_key(&record.account_id, &key, version)?;
        record.key_wrap = crate::vault::KEY_WRAP_VAULT.to_owned();
        record.key_version = version;
        vault.put_session(record.clone());
        vault.save()?;
        eprintln!(
            "vault: the key for {} is now sealed by the vault",
            record.account_id
        );
        Ok(record)
    }

    /// Re-seal a session's account key under the vault key, so the stored record no longer needs
    /// the relay token to open.
    ///
    /// A record that arrives sealed under the token is unwrapped once, here, and sealed again
    /// locally. If the token cannot open it, this fails with a message naming the account instead
    /// of storing a record that will break on the next start, when the token may be gone.
    fn seal_session_key(&mut self, mut record: SessionRecord) -> Result<SessionRecord, AppError> {
        if record.key_wrap == crate::vault::KEY_WRAP_VAULT {
            return Ok(record);
        }
        let (key, version) = unwrap_from_device_token(
            &record.device_token,
            &record.account_id,
            &record.device_id,
            &record.sealed_key,
        )
        .map_err(|error| {
            AppError::Other(format!(
                "the account key for {} could not be opened with this device's relay token, so it \
                 cannot be sealed for this vault: {error}",
                record.account_id
            ))
        })?;
        record.sealed_key = self
            .vault
            .seal_session_key(&record.account_id, &key, version)?;
        record.key_wrap = crate::vault::KEY_WRAP_VAULT.to_owned();
        record.key_version = version;
        Ok(record)
    }

    /// Reload the thread list from the database.
    pub fn reload(&mut self) -> Result<(), AppError> {
        self.memberships = self.store.folder_memberships().unwrap_or_default();
        self.threads = self.store.threads(None)?;
        Ok(())
    }

    /// The theme choice stored in the vault.
    pub fn theme(&self) -> ThemeSelection {
        self.vault.data().theme.clone()
    }

    /// Persist a theme choice.
    pub fn set_theme(&mut self, selection: ThemeSelection) -> Result<(), AppError> {
        self.vault.data_mut().theme = selection;
        self.vault.save()?;
        Ok(())
    }

    /// Apply one event from the relay to the local database.
    pub fn apply_event(&mut self, event: &WebhookEvent) -> Result<bool, AppError> {
        let changed = match event {
            WebhookEvent::Message(message) => self.store.apply_message(message)?,
            WebhookEvent::Status(update) => self.store.apply_status(update)?,
            WebhookEvent::Reaction(reaction) => self.store.apply_reaction(reaction)?,
            WebhookEvent::Unknown { .. } => false,
        };
        Ok(changed)
    }

    /// The inbox list.
    /// The rows the inbox shows, filtered by the folder the strip has selected.
    /// Set the search query and reload the list.
    pub fn set_query(&mut self, query: String) -> Result<(), AppError> {
        self.query = query;
        self.reload()
    }

    /// The search field's placeholder, in the interface language.
    pub fn search_placeholder(&self) -> String {
        if self.rtl {
            "ابحث في المحادثات".to_owned()
        } else {
            "Search conversations".to_owned()
        }
    }

    /// What the result line says while a query is active: how many conversations match.
    pub fn search_line(&self) -> String {
        let n = self.threads.iter().filter(|t| self.matches(t)).count();
        match (self.rtl, n) {
            (true, 0) => "لا نتائج".to_owned(),
            (true, 1) => "محادثة واحدة".to_owned(),
            (true, n) => format!("{n} محادثات"),
            (false, 0) => "No results".to_owned(),
            (false, 1) => "One conversation".to_owned(),
            (false, n) => format!("{n} conversations"),
        }
    }

    /// Whether a conversation matches the query: the title and the preview, ignoring case and
    /// Arabic diacritics.
    fn matches(&self, thread: &unified_core::inbox::ThreadSummary) -> bool {
        let query = normalise(&self.query);
        if query.is_empty() {
            return true;
        }
        let title = thread
            .peer_name
            .clone()
            .unwrap_or_else(|| thread.peer_id.clone());
        let preview = format::preview(thread.last_text.as_deref());
        normalise(&title).contains(&query) || normalise(&preview).contains(&query)
    }

    pub fn thread_rows(&self) -> Vec<ThreadRow> {
        let now = Utc::now();
        self.threads
            .iter()
            .filter(|thread| self.matches(thread))
            .filter(|thread| !thread.archived)
            .filter(|thread| match self.folder.as_str() {
                "all" => true,
                // The second fixed view: conversations with something unread. It cannot be edited
                // or deleted, and it is not a folder of his.
                "unread" => thread.unread > 0,
                folder_or_account => {
                    if let Some(folders) = self.memberships.get(thread.id.as_str()) {
                        if folders.iter().any(|id| id == folder_or_account) {
                            return true;
                        }
                    }
                    thread.account.account_id.as_str() == folder_or_account
                }
            })
            .map(|thread| {
                let channel = self
                    .sessions
                    .get(thread.account.account_id.as_str())
                    .map(|session| session.account.channel.as_str())
                    .unwrap_or("unknown");
                let title = thread
                    .peer_name
                    .clone()
                    .unwrap_or_else(|| thread.peer_id.clone());
                let unread = thread.unread.min(i32::MAX as u32) as i32;
                // The store writes a neutral "[media]" for a message with no words; the inbox says
                // it in the app's language instead of showing an English placeholder in an Arabic
                // list.
                let last_text = match thread.last_text.as_deref() {
                    Some("[media]") => Some(if self.rtl { "مرفق" } else { "Attachment" }),
                    other => other,
                };
                let preview = format::preview(last_text);
                ThreadRow {
                    id: thread.id.as_str().into(),
                    title: title.clone().into(),
                    preview: preview.clone().into(),
                    time: format::short_time_in(thread.last_message_at, now, self.rtl, self.hour12)
                        .into(),
                    unread,
                    // Slint has no implicit int to string conversion, so the badge text is built here.
                    unread_text: if unread > 99 {
                        "99+".to_owned()
                    } else {
                        unread.to_string()
                    }
                    .into(),
                    channel: channel.into(),
                    initial: format::initial(&title).into(),
                    channel_key: channel.into(),
                    code: format::channel_code(channel).into(),
                    text_rtl: reads_rtl(&title, &preview).into(),
                }
            })
            .collect()
    }

    /// The words for the empty state.
    ///
    /// Three states that look alike and mean different things, so they get different sentences and
    /// different buttons: nothing linked at all, an account linked with nothing in it yet, and a
    /// folder that is empty while other folders are not. Every word is here, in the language the
    /// app is set to, so nothing is written twice and nothing is translated in the UI.
    /// The words for the empty state, plus the label of the second action: bringing the sample
    /// data back. Offered whenever the inbox has nothing in it, because that is exactly when a
    /// tester needs something to look at.
    pub fn empty_copy(&self) -> (String, String, String, bool, String) {
        let ar = self.rtl;
        let accounts = self.sessions.len();
        let in_other_folders = self
            .threads
            .iter()
            .filter(|thread| !thread.archived)
            .count();

        // The sample action is offered only when it can do something: nothing linked, and the
        // sample set not already on screen. It used to be offered in every empty state, including
        // the one the sample data itself produces, where pressing it could not change anything.
        let sample_action = if self.sessions.is_empty() && !self.sample_active() {
            if ar {
                "تحميل بيانات تجريبية".to_owned()
            } else {
                "Load sample data".to_owned()
            }
        } else {
            String::new()
        };

        if accounts == 0 {
            return (
                if ar {
                    "لا حسابات بعد".to_owned()
                } else {
                    "No accounts yet".to_owned()
                },
                if ar {
                    "اربط حسابًا واحدًا ليصل كل ما فيه إلى هنا.".to_owned()
                } else {
                    "Link one account and everything it holds lands here.".to_owned()
                },
                if ar {
                    "ربط حساب".to_owned()
                } else {
                    "Link an account".to_owned()
                },
                true,
                sample_action.clone(),
            );
        }

        if self.folder == "unread" {
            return (
                if ar {
                    "لا شيء غير مقروء".to_owned()
                } else {
                    "Nothing unread".to_owned()
                },
                if ar {
                    "كل المحادثات مقروءة. تعود هذه القائمة عندما تصل رسالة جديدة.".to_owned()
                } else {
                    "Every conversation is read. This list fills up when something new arrives."
                        .to_owned()
                },
                if ar {
                    "عرض الكل".to_owned()
                } else {
                    "Show all".to_owned()
                },
                false,
                sample_action.clone(),
            );
        }

        if self.folder != "all" && in_other_folders > 0 {
            return (
                if ar {
                    "هذا المجلد فارغ".to_owned()
                } else {
                    "This folder is empty".to_owned()
                },
                if ar {
                    "لا محادثات في هذا المجلد الآن. المحادثات الأخرى في «الكل».".to_owned()
                } else {
                    "Nothing in this folder right now. The other conversations are under All."
                        .to_owned()
                },
                if ar {
                    "عرض الكل".to_owned()
                } else {
                    "Show all".to_owned()
                },
                false,
                sample_action.clone(),
            );
        }

        // An account that arrived through a pairing ticket has a relay and a key but no channel:
        // nothing will ever arrive until one is connected, so saying "the account is quiet" would
        // be a promise the app cannot keep.
        let channel_connected = self
            .sessions
            .values()
            .filter(|session| !crate::relay::is_sample(&session.record))
            .any(|session| {
                !session.record.credentials.channel.is_empty()
                    && !session.record.credentials.access_token.is_empty()
            });
        if !channel_connected {
            return (
                if ar {
                    "الحساب مربوط، ومفيش قناة متوصّلة".to_owned()
                } else {
                    "Account linked, no channel connected".to_owned()
                },
                if ar {
                    "الحساب موجود على السيرفر، لكن مفيش مزوّد بيبعت له رسايل لسه، والجهاز ده مفيهوش توكن إرسال. اربط القناة من شاشة الحسابات.".to_owned()
                } else {
                    "The account exists on the relay, but no provider is delivering messages to it yet, and this device has no send token. Connect the channel on the accounts screen.".to_owned()
                },
                if ar {
                    "ربط قناة".to_owned()
                } else {
                    "Connect a channel".to_owned()
                },
                true,
                sample_action.clone(),
            );
        }

        (
            if ar {
                "لا محادثات بعد".to_owned()
            } else {
                "Nothing here yet".to_owned()
            },
            if ar {
                "الحساب مربوط ولا شيء فيه حتى الآن. تظهر الرسائل هنا لحظة وصولها.".to_owned()
            } else {
                "The account is linked and quiet. Messages appear here as they arrive.".to_owned()
            },
            if ar {
                "إدارة الحسابات".to_owned()
            } else {
                "Manage accounts".to_owned()
            },
            true,
            sample_action.clone(),
        )
    }

    /// The pending draft for a conversation, as the card shows it: the proposed reply, one line of
    /// provenance, and whether it has gone stale.
    ///
    /// The provenance line is the point of the card. It names the model, the KB version and the
    /// product rows, so a person can see at a glance whether the agent answered from the price list
    /// or from its own head.
    pub fn draft_card(&self, thread_id: &str) -> Option<(String, String, bool)> {
        let draft = self.store.pending_draft(thread_id).ok().flatten()?;
        let ar = self.rtl;
        let expired = chrono::DateTime::parse_from_rfc3339(&draft.expires_at)
            .map(|at| at.with_timezone(&chrono::Utc) < Utc::now())
            .unwrap_or(false);
        // The model id used to be printed here. It is a machine's fingerprint, not provenance a
        // person can use, and nothing internal belongs on a screen: it goes to the log instead.
        // What stays is the audit trail he can act on: which price list produced the draft, and
        // which of its rows the reply leaned on.
        eprintln!(
            "draft provenance: model {} vision {}",
            draft.model_id, draft.vision_model
        );
        let rows = if draft.used_rows.is_empty() {
            if ar {
                "بدون صفوف".to_owned()
            } else {
                "no rows".to_owned()
            }
        } else {
            draft.used_rows.clone()
        };
        // The hash is wrapped in isolate marks: without them the bidi algorithm attaches a Latin
        // hash to the Arabic word before it and the space between them disappears.
        // Two lines rather than one: the model id is long enough to eat the product row, and the
        // product row is the part a person needs to see whole.
        // The sample set's name is an internal token, not something a person should read. The card
        // says what the list is, in words, when the list is the trial one.
        let trial = draft.kb_version == crate::sample::MARKER_NAME;
        let meta = if ar {
            let list = if trial {
                "قاعدة تجريبية".to_owned()
            } else {
                format!("قاعدة المعرفة \u{2066}{}\u{2069}", draft.kb_version)
            };
            format!("{list}\n{rows}")
        } else {
            let list = if trial {
                "trial price list".to_owned()
            } else {
                format!("KB {}", draft.kb_version)
            };
            format!("{list}\n{rows}")
        };
        Some((draft.body, meta, expired))
    }

    /// The account menu's words: the line naming the active account, the line counting the
    /// accounts, and the three entries, in the interface language.
    ///
    /// The active account is named in words, not only by the avatar's letter: a letter cannot tell
    /// two WhatsApp numbers apart, and the menu is the one place that has to say which account the
    /// list below belongs to.
    pub fn account_menu(&self) -> (String, String, String, String, String) {
        let ar = self.rtl;
        let active = self
            .sessions
            .values()
            .min_by(|a, b| {
                a.account
                    .account_id
                    .as_str()
                    .cmp(b.account.account_id.as_str())
            })
            .and_then(|session| {
                self.store
                    .account(&session.account.account_id)
                    .ok()
                    .flatten()
                    .map(|record| record.display_name)
            })
            .unwrap_or_else(|| {
                if ar {
                    "لا يوجد حساب".to_owned()
                } else {
                    "No account".to_owned()
                }
            });
        let count = self.sessions.len();
        let line = if ar {
            format!("الحساب النشط: {active}")
        } else {
            format!("Active account: {active}")
        };
        let counts = match (ar, count) {
            (true, 0) => "لا حسابات مرتبطة".to_owned(),
            (true, 1) => "حساب واحد مرتبط".to_owned(),
            (true, n) => format!("{n} حسابات مرتبطة"),
            (false, 0) => "No accounts linked".to_owned(),
            (false, 1) => "One account linked".to_owned(),
            (false, n) => format!("{n} accounts linked"),
        };
        let accounts = if ar { "الحسابات" } else { "Accounts" };
        let devices = if ar {
            "الأجهزة المرتبطة"
        } else {
            "Linked devices"
        };
        let settings = if ar { "الإعدادات" } else { "Settings" };
        (
            line,
            counts,
            accounts.to_owned(),
            devices.to_owned(),
            settings.to_owned(),
        )
    }

    /// The letter on the header's account avatar: the first linked account, or a dot when there is
    /// none, which reads as "you have nothing here yet" without another icon.
    pub fn account_initial(&self) -> String {
        // The first account by id, not whichever the hash map hands over first: the header's letter
        // must not change between two launches of the same install.
        self.sessions
            .values()
            .min_by(|a, b| {
                a.account
                    .account_id
                    .as_str()
                    .cmp(b.account.account_id.as_str())
            })
            .map(|session| {
                self.store
                    .account(&session.account.account_id)
                    .ok()
                    .flatten()
                    .map(|record| format::initial(&record.display_name))
                    .unwrap_or_else(|| format::initial(&session.account.channel.to_string()))
            })
            .unwrap_or_else(|| "•".to_owned())
    }

    /// The folder strip: everything, then one pill per linked account.
    ///
    /// The counts are the two the spec asks for, in its order: how many conversations are in the
    /// folder, then how many of them are unread. A pill is selected when it is the folder the inbox
    /// is showing.
    pub fn folder_pills(&self) -> Vec<FolderPill> {
        let live: Vec<&ThreadSummary> = self
            .threads
            .iter()
            .filter(|thread| !thread.archived)
            .collect();
        let mut pills = vec![FolderPill {
            id: "all".into(),
            name: if self.rtl {
                "الكل".into()
            } else {
                "All".into()
            },
            total: live.len().min(i32::MAX as usize) as i32,
            // Conversations with something unread, the same unit the header uses.
            unread: live.iter().filter(|thread| thread.unread > 0).count() as i32,
            selected: self.folder == "all",
        }];

        pills.push(FolderPill {
            id: "unread".into(),
            name: if self.rtl {
                "غير المقروء".into()
            } else {
                "Unread".into()
            },
            total: live.iter().filter(|thread| thread.unread > 0).count() as i32,
            // The second number would only repeat the first here, so it is dropped.
            unread: 0,
            selected: self.folder == "unread",
        });

        // His own folders, after the two fixed views.
        let memberships = self.store.folder_memberships().unwrap_or_default();
        for folder in self.store.folders().unwrap_or_default() {
            let mine: Vec<&ThreadSummary> = live
                .iter()
                .filter(|thread| {
                    memberships
                        .get(thread.id.as_str())
                        .map(|folders| folders.iter().any(|id| id == &folder.id))
                        .unwrap_or(false)
                })
                .copied()
                .collect();
            pills.push(FolderPill {
                id: folder.id.clone().into(),
                name: folder.name.into(),
                total: mine.len() as i32,
                unread: mine.iter().filter(|thread| thread.unread > 0).count() as i32,
                selected: self.folder == folder.id,
            });
        }

        for session in self.sessions.values() {
            let account_id = session.account.account_id.as_str();
            let mine: Vec<&&ThreadSummary> = live
                .iter()
                .filter(|thread| thread.account.account_id.as_str() == account_id)
                .collect();
            // An account with nothing in it is not worth a pill: it would be a folder that is
            // always empty, which reads as a bug rather than as a filter.
            if mine.is_empty() {
                continue;
            }
            let name = self
                .store
                .account(&session.account.account_id)
                .ok()
                .flatten()
                .map(|record| record.display_name)
                .unwrap_or_else(|| session.account.channel.to_string());
            pills.push(FolderPill {
                id: account_id.to_owned().into(),
                name: name.into(),
                total: mine.len().min(i32::MAX as usize) as i32,
                unread: mine.iter().filter(|thread| thread.unread > 0).count() as i32,
                selected: self.folder == account_id,
            });
        }
        pills
    }

    /// The line under the inbox title: how many accounts are linked, and when the app last synced.
    pub fn status_line(&self) -> String {
        let accounts = self.sessions.len();
        // Conversations, not messages. Every count the person sees counts the same thing, so the
        // header, the folder pills and any unread total can be compared with each other.
        let unread: u64 = self
            .threads
            .iter()
            .filter(|thread| !thread.archived && thread.unread > 0)
            .count() as u64;
        let accounts_part = match accounts {
            0 => {
                if self.rtl {
                    "لا حسابات".to_owned()
                } else {
                    "No accounts".to_owned()
                }
            }
            1 => {
                if self.rtl {
                    "حساب واحد".to_owned()
                } else {
                    "1 account".to_owned()
                }
            }
            n => {
                if self.rtl {
                    format!("{n} حسابات")
                } else {
                    format!("{n} accounts")
                }
            }
        };
        let unread_part = if unread == 0 {
            if self.rtl {
                "لا جديد".to_owned()
            } else {
                "nothing unread".to_owned()
            }
        } else if self.rtl {
            format!("{unread} محادثة غير مقروءة")
        } else {
            format!("{unread} conversations unread")
        };
        format!("{accounts_part} · {unread_part}")
    }

    /// The messages of the open thread, oldest first.
    /// Where the person was: the screen, the conversation, and what they had typed but not sent.
    ///
    /// The system tears the activity down and builds it again, and this app has no Java, so
    /// Android's own saved state is empty: it reported a saved-state size of 0 on every create.
    /// Keeping the place in the store instead survives both an activity rebuild and a full process
    /// death, which is the case that loses the most.
    pub fn remember_place(&mut self, screen: i32, draft: &str) -> Result<(), AppError> {
        self.store.set_meta(PLACE_SCREEN, &screen.to_string())?;
        let thread = self
            .selected
            .as_ref()
            .map(|id| id.as_str().to_owned())
            .unwrap_or_default();
        self.store.set_meta(PLACE_THREAD, &thread)?;
        self.store.set_meta(PLACE_DRAFT, draft)?;
        Ok(())
    }

    /// The screen, conversation and unsent text from last time.
    ///
    /// A conversation that no longer exists is dropped rather than restored: an empty thread screen
    /// would look like the app had lost the messages.
    pub fn restore_place(&mut self) -> (i32, String) {
        let read = |key: &str| self.store.meta(key).ok().flatten().unwrap_or_default();
        let screen: i32 = read(PLACE_SCREEN).trim().parse().unwrap_or(0);
        let draft = read(PLACE_DRAFT);
        let thread = read(PLACE_THREAD);
        if !thread.is_empty() {
            // `row.id` is the Slint string type, not a Rust String: compare through &str.
            let exists = self
                .thread_rows()
                .iter()
                .any(|row| row.id.as_str() == thread);
            if exists {
                self.selected = Some(ThreadId::new(thread.clone()));
            }
        }
        // One line, because the feature is otherwise invisible: from a logcat there was no way to
        // tell whether the restore ran, found anything, or dropped a conversation that had gone.
        let outcome = match (thread.is_empty(), self.selected.is_some()) {
            (true, _) => "no thread was saved",
            (false, true) => "thread restored",
            (false, false) => "thread no longer exists, dropped",
        };
        eprintln!(
            "restore: saved screen={screen} thread={thread} draft={} chars, {outcome}",
            draft.chars().count()
        );

        if self.selected.is_none() && screen == 1 {
            // A conversation that has gone leaves the stored place pointing at it, and the next
            // start would read it and drop it again. Correct the record on the way past.
            if !thread.is_empty() {
                let _ = self.remember_place(0, &draft);
            }
            return (0, draft);
        }
        (screen, draft)
    }

    /// Whether the conversations on screen are the sample set rather than real messages.
    pub fn sample_active(&self) -> bool {
        self.store
            .meta(crate::sample::MARKER)
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    }

    /// Remove the sample data and reload, so the screen empties immediately.
    /// Put the sample conversations back, deliberately, when the person asks for them.
    ///
    /// The first run seeds them on its own; once they are removed there was no way back, which
    /// left a tester with an empty screen and nothing to look at. This is the way back, behind a
    /// visible button rather than a gesture nobody would guess.
    pub fn load_sample(&mut self) -> Result<(), AppError> {
        let started = std::time::Instant::now();
        crate::sample::reseed(&self.store, &mut self.vault, &self.data_dir)
            .map_err(|error| AppError::Other(error.to_string()))?;
        self.reload()?;
        // How long the load took, in the log: it is the number that decides whether this can stay
        // on the thread that draws, or has to move off it.
        eprintln!("sample: load took {} ms", started.elapsed().as_millis());
        Ok(())
    }

    pub fn clear_sample(&mut self) -> Result<usize, AppError> {
        let removed = crate::sample::clear(&self.store, &mut self.vault)
            .map_err(|error| AppError::Other(error.to_string()))?;
        self.selected = None;
        self.reload()?;
        Ok(removed)
    }

    /// Approve the pending draft for a thread: hand back its id and the words to send.
    ///
    /// The draft is marked approved before the send starts, so a second tap cannot send the same
    /// reply twice. If the send fails the row says so and the person can retry from the thread.
    pub fn approve_draft(&mut self, thread_id: &str) -> Result<(String, String), AppError> {
        let draft = self.store.pending_draft(thread_id)?.ok_or_else(|| {
            AppError::Other("there is no draft waiting for this conversation".to_owned())
        })?;
        if draft.status != "pending_approval" {
            return Err(AppError::Other(format!(
                "that draft is already {}",
                draft.status
            )));
        }
        self.store.set_draft_status(&draft.id, "approved")?;
        Ok((draft.id, draft.body))
    }

    /// Mark a draft as sent once the message actually went out.
    pub fn mark_draft_sent(&self, draft_id: &str) -> Result<(), AppError> {
        self.store.set_draft_status(draft_id, "sent")?;
        Ok(())
    }

    /// Reject the pending draft for a thread, so the card goes away and nothing is sent.
    pub fn reject_draft(&mut self, thread_id: &str) -> Result<(), AppError> {
        if let Some(draft) = self.store.pending_draft(thread_id)? {
            self.store.set_draft_status(&draft.id, "rejected")?;
        }
        Ok(())
    }

    pub fn message_rows(&self) -> Vec<MessageRow> {
        let Some(thread) = &self.selected else {
            return Vec::new();
        };
        match self.store.thread_messages(thread, 300) {
            Ok(messages) => messages
                .into_iter()
                .map(|message| {
                    // A fetched photo is drawn from the disk on every view; a message whose bytes
                    // are not here yet keeps its label, which is what the screen showed before
                    // there was any media path at all.
                    let on_disk = message
                        .attachments
                        .first()
                        .filter(|attachment| {
                            attachment.kind == unified_core::domain::AttachmentKind::Image
                        })
                        .and_then(|attachment| attachment.provider_id.as_deref())
                        .and_then(|provider_id| {
                            // The full size when it is here, the small one while it is not: a photo
                            // that has only its preview is still a photo, and drawing nothing for it
                            // would be worse than drawing it small.
                            crate::media::cached_file(&self.media_dir, provider_id).or_else(|| {
                                crate::media::preview_file(&self.media_dir, provider_id)
                            })
                        });
                    let has_image = on_disk.is_some();
                    // A picture that is coming, as opposed to one that is here or one that never
                    // will be: the row holds its space open for it instead of showing a word.
                    let image_pending = !has_image
                        && message.attachments.iter().any(|attachment| {
                            attachment.kind == unified_core::domain::AttachmentKind::Image
                        });
                    // The small copy when it exists, the original when it does not. The copy is an
                    // optimisation and must never be a precondition: a photo whose copy has not been
                    // made yet is still a photo, and drawing nothing for it is worse than drawing it
                    // the expensive way. The pass that makes the copy redraws once when it lands, so
                    // the expensive path is a one-time cost per picture, not a permanent one.
                    let image = on_disk
                        .as_deref()
                        .and_then(|path| crate::media::thumb(path).or_else(|| crate::media::load(path)))
                        .unwrap_or_default();
                    MessageRow {
                    id: message.id.as_str().into(),
                    text: message.text.clone().unwrap_or_default().into(),
                    image,
                    has_image,
                    image_pending,
                    kind_label: Self::media_label(&message).into(),
                    reactions: Self::reaction_line(&message.raw).into(),
                    provider_id: message.provider_id.clone().into(),
                    my_reaction: Self::my_reaction(&message.raw).into(),
                    time: format::message_time(message.sent_at).into(),
                    outbound: message.direction == Direction::Outbound,
                    failed: matches!(message.status, Some(unified_core::DeliveryStatus::Failed)),
                    status: message
                        .status
                        .map(|status| format!("{status:?}").to_lowercase())
                        .unwrap_or_default()
                        .into(),
                    }
                })
                .collect(),
            Err(error) => {
                eprintln!("cannot load messages: {error}");
                Vec::new()
            }
        }
    }

    /// What a message carries, in the language the app is showing, for the messages that carry no
    /// words of their own. A caption is words, so a photo with a caption is not labelled: the
    /// caption is what the person wrote and the label would only push it down the bubble.
    fn media_label(message: &unified_core::Message) -> String {
        if message.text.as_deref().map(str::trim).is_some_and(|text| !text.is_empty()) {
            return String::new();
        }
        use unified_core::domain::AttachmentKind;
        let kind = message.attachments.first().map(|attachment| attachment.kind);
        let rtl = crate::app::APP_RTL.load(std::sync::atomic::Ordering::Relaxed);
        let (ar, en) = match kind {
            Some(AttachmentKind::Image) => ("صورة", "Photo"),
            Some(AttachmentKind::Video) => ("فيديو", "Video"),
            Some(AttachmentKind::Audio) => ("تسجيل صوتي", "Audio"),
            Some(AttachmentKind::Voice) => ("رسالة صوتية", "Voice message"),
            Some(AttachmentKind::Sticker) => ("ملصق", "Sticker"),
            Some(AttachmentKind::Document) => ("ملف", "File"),
            Some(AttachmentKind::Location) => ("موقع", "Location"),
            Some(AttachmentKind::Contact) => ("جهة اتصال", "Contact"),
            Some(AttachmentKind::Unknown) => ("مرفق", "Attachment"),
            None if message.kind == unified_core::MessageKind::Media => ("مرفق", "Attachment"),
            None => return String::new(),
        };
        if rtl { ar.to_owned() } else { en.to_owned() }
    }

    /// The reactions on one message, counted and in the order they first appeared.
    ///
    /// The envelope carries the emoji, whether it was taken away, and when; it does not carry who
    /// reacted, so two people with the same emoji read as one count. That is a limit of what is
    /// stored, not of this function, and changing it would change the envelope.
    /// The reaction this person has on the message, from his own slot.
    ///
    /// The picker compares against this so a second tap on the same emoji takes it away.
    fn my_reaction(raw: &Option<serde_json::Value>) -> String {
        raw.as_ref()
            .and_then(|raw| raw.get("mine"))
            .and_then(|mine| mine.get("emoji"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    }

    fn reaction_line(raw: &Option<serde_json::Value>) -> String {
        // His own slot alone is a reaction line, so an empty list is not an early exit.
        let empty: Vec<serde_json::Value> = Vec::new();
        let list = raw
            .as_ref()
            .and_then(|raw| raw.get("reactions"))
            .and_then(|value| value.as_array())
            .unwrap_or(&empty);
        let mut order: Vec<String> = Vec::new();
        let mut counts: Vec<i64> = Vec::new();
        let mine = Self::my_reaction(raw);
        if !mine.is_empty() {
            order.push(mine);
            counts.push(1);
        }
        for entry in list.iter() {
            let Some(emoji) = entry.get("emoji").and_then(|value| value.as_str()) else {
                continue;
            };
            if emoji.is_empty() {
                continue;
            }
            let removed = entry
                .get("removed")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            match order.iter().position(|seen| seen == emoji) {
                Some(index) => counts[index] += if removed { -1 } else { 1 },
                // A removal with nothing before it is not a reaction anyone made.
                None if removed => {}
                None => {
                    order.push(emoji.to_owned());
                    counts.push(1);
                }
            }
        }
        order
            .iter()
            .zip(counts.iter())
            .filter(|(_, count)| **count > 0)
            .map(|(emoji, count)| {
                if *count > 1 {
                    format!("{emoji} {count}")
                } else {
                    emoji.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    }

    /// The linked accounts.
    pub fn account_rows(&self) -> Vec<AccountRow> {
        let mut rows: Vec<AccountRow> = self
            .sessions
            .values()
            .map(|session| AccountRow {
                id: session.record.account_id.clone().into(),
                name: session.record.credentials.display_name.clone().into(),
                channel: session.account.channel.as_str().into(),
                handle: session.record.credentials.external_id.clone().into(),
                key_version: session.record.key_version.min(i32::MAX as u32) as i32,
            })
            .collect();
        rows.sort_by(|left, right| left.name.cmp(&right.name));
        rows
    }

    /// The devices of one account, for the devices screen.
    pub fn device_rows(
        &self,
        current_device: &str,
        devices: Vec<unified_relay_client::DeviceInfo>,
    ) -> Vec<DeviceRow> {
        devices
            .into_iter()
            .map(|device| DeviceRow {
                id: device.device_id.as_str().into(),
                label: device.label.into(),
                platform: format!("{:?}", device.platform).to_lowercase().into(),
                last_seq: device.last_seq.min(i32::MAX as u64) as i32,
                revoked: device.revoked,
                current: device.device_id.as_str() == current_device,
            })
            .collect()
    }

    /// The settings screen's storage line.
    pub fn at_rest_line(&self) -> String {
        let stats = self.store.stats().unwrap_or_default();
        let at_rest = AtRestSummary::current(false);
        let file_size = std::fs::metadata(self.data_dir.join("inbox.sqlite"))
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        format!(
            "{} accounts, {} threads, {} messages, {} on disk. {at_rest}. Provider tokens are sealed in the vault, not in the database, and the vault key is held by {}.",
            stats.accounts,
            stats.threads,
            stats.messages,
            format::bytes(file_size),
            self.vault.key_protection()
        )
    }

    /// The session that owns a thread.
    pub fn session_for_thread(&self, thread: &ThreadId) -> Option<&Session> {
        let summary = self.threads.iter().find(|summary| &summary.id == thread)?;
        self.sessions.get(summary.account.account_id.as_str())
    }

    /// Mark the open thread read.
    pub fn mark_selected_read(&mut self) -> Result<(), AppError> {
        if let Some(thread) = self.selected.clone() {
            self.store.mark_read(&thread)?;
            self.reload()?;
        }
        Ok(())
    }

    /// The mode the settings screen shows.
    pub fn mode_index(&self) -> i32 {
        crate::theme::mode_index(self.theme().mode)
    }

    /// Read the mode back from the settings screen.
    pub fn set_mode(&mut self, index: i32) -> Result<(), AppError> {
        let mut selection = self.theme();
        selection.mode = crate::theme::mode_from_index(index);
        self.set_theme(selection)
    }

    /// Switch preset.
    pub fn set_theme_id(&mut self, theme_id: &str) -> Result<(), AppError> {
        let selection = ThemeSelection::new(theme_id, self.theme().mode)?;
        self.set_theme(selection)
    }

    /// The current preset id.
    pub fn theme_id(&self) -> String {
        self.theme().theme_id
    }

    /// The mode as an enum, for the theme applier.
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme().mode
    }
}

/// True when the first strong character of the row's text is right to left.
///
/// This is the only thing about a row that follows its content. The columns are the same in
/// every row; only the alignment of the text inside the text column moves. A row that opens
/// with Latin text (a name in English, a preview in English) reads left to right and aligns
/// left even in an Arabic interface, which is what the person sees in every other inbox.
fn reads_rtl(title: &str, preview: &str) -> bool {
    for c in title.chars().chain(preview.chars()) {
        if c.is_alphabetic() {
            return matches!(c as u32,
                0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF);
        }
    }
    false
}

/// Fold a string for searching: lower case, Arabic diacritics removed, and the letter variants
/// that people type interchangeably folded together.
///
/// Arabic search fails for one reason more than any other: the same word is written with أ, إ, آ or
/// ا, with or without its harakat, and with ة or ه at the end. Folding those means a query typed
/// without diacritics still finds a name stored with them, which is how people actually type.
fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{064B}'..='\u{0652}' | '\u{0670}' | '\u{06D6}'..='\u{06ED}' => continue,
            '\u{0623}' | '\u{0625}' | '\u{0622}' => out.push('\u{0627}'),
            '\u{0649}' => out.push('\u{064A}'),
            '\u{0629}' => out.push('\u{0647}'),
            other => out.extend(other.to_lowercase()),
        }
    }
    out
}
