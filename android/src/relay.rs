//! Everything that talks to the relay: sync, pairing, the device list and revocation.
//!
//! Each function takes the shared state and does its own locking, so no lock is ever held across
//! an `await`. The UI thread takes the same lock on every refresh.

use std::sync::{Arc, Mutex, MutexGuard};

use unified_core::sync::DevicePlatform;
use unified_core::transport::{HttpTransport, ReqwestTransport};
use unified_core::DeviceId;
use unified_crypto::{unwrap_account_key, unwrap_from_device_token, AccountKeyPair, PairingSecret};
use unified_relay_client::{
    parse_qr_payload, DeviceInfo, DeviceRegistration, PairingClaim, RelayClient,
};

use crate::state::{AppError, AppState};
use crate::vault::{Credentials, SessionRecord};

/// How many stored events one pull asks for.
pub const SYNC_PAGE: u32 = 100;

/// How long a pairing QR code stays valid.
pub const PAIRING_TTL_SECONDS: u32 = 300;

fn transport() -> Arc<dyn HttpTransport> {
    Arc::new(ReqwestTransport::new())
}

fn lock(shared: &Arc<Mutex<AppState>>) -> Result<MutexGuard<'_, AppState>, AppError> {
    shared
        .lock()
        .map_err(|_| AppError::Other("the app state lock is poisoned".to_owned()))
}

pub(crate) fn client_for(record: &SessionRecord) -> Result<RelayClient, AppError> {
    Ok(RelayClient::new(record.relay_url.clone(), transport())?
        .with_device_token(record.device_token.clone()))
}

fn session_record(
    result_account: &unified_relay_client::PairedAccount,
    relay_url: String,
    device_id: String,
    device_token: String,
    key_version: u32,
    sealed_key: unified_crypto::SealedEnvelope,
) -> SessionRecord {
    SessionRecord {
        account_id: result_account.id.as_str().to_owned(),
        relay_url,
        device_token,
        device_id,
        key_version,
        sealed_key,
        // As the relay hands it over. `put_session` re-seals it under the vault key before it is
        // stored, so this marker only ever describes a record in flight.
        key_wrap: crate::vault::KEY_WRAP_TOKEN.to_owned(),
        credentials: Credentials {
            channel: result_account.channel.as_str().to_owned(),
            external_id: result_account.external_id.clone(),
            display_name: result_account.display_name.clone(),
            ..Credentials::default()
        },
        // Drawn on the first sync, not here: a device that never syncs never needs a pair, and a
        // pair drawn and never published is a secret with no use.
        sealed_account_pair: None,
        public_key_published: false,
        webhook_registered: false,
    }
}

/// Pull new events for one account and apply them locally. Returns how many changed state.
pub async fn sync_account(
    shared: Arc<Mutex<AppState>>,
    account_id: String,
) -> Result<SyncOutcome, AppError> {
    let (client, keyring, pair, cursor, account) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(&account_id)
            .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
        // Defence in depth: a sample account has no relay, so a direct call must not try either.
        if is_sample(&session.record) {
            return Ok(SyncOutcome::default());
        }
        (
            client_for(&session.record)?,
            session.keyring.clone(),
            session.pair.clone(),
            state.store.cursor(&session.account.account_id)?,
            session.account.account_id.clone(),
        )
    };

    // The pair is drawn once per account and kept in the vault. Publishing the public half is what
    // lets the relay seal inbound messages to something it cannot open; until it has, the account
    // stays on the old format and this device still opens everything.
    let pair = match pair {
        Some(pair) => pair,
        None => ensure_account_pair(shared.clone(), &account)?,
    };
    if let Err(error) = publish_public_key_once(shared.clone(), &client, &account).await {
        // Not fatal: the account is still on the old format, so everything keeps working. It is the
        // one publish failure a person has to act on, though, so the line says what it means rather
        // than leaving the relay's own words to be decoded.
        eprintln!(
            "sealing: the relay did not accept this device's public key for {account}: {error}. \
             If it says the account is sealed to another key, this device does not hold the account \
             key and has to pair again from a device that does."
        );
    }

    let response = client.pull(&account, &cursor, SYNC_PAGE).await?;

    let mut applied = 0usize;
    let mut skipped = 0usize;
    // The newest message this pull landed, with the time its own provider gave it. Written to the
    // log once the page is stored, so every message carries its own end-to-end figure and nobody has
    // to estimate how long delivery takes.
    let mut newest: Option<(String, chrono::DateTime<chrono::Utc>)> = None;
    let pulled = response.messages.len();
    if !response.messages.is_empty() {
        let mut state = lock(&shared)?;
        for stored in &response.messages {
            // A message sealed with a key version this device does not hold is a rotation it has
            // not caught up with. Skip it instead of failing the whole page; the next sync after
            // `keys` succeeds will pick it up.
            match stored.open(&keyring, Some(&pair)) {
                Ok(event) => {
                    // The relay's sequence is how a draft names the message it answers, so the
                    // mapping is kept as the events land.
                    if let unified_core::WebhookEvent::Message(message) = &event {
                        let _ = state.store.record_relay_seq(
                            account.as_str(),
                            stored.seq,
                            message.id.as_str(),
                        );
                    }
                    if state.apply_event(&event)? {
                        applied += 1;
                        if let unified_core::WebhookEvent::Message(message) = &event {
                            if newest.as_ref().is_none_or(|(_, at)| message.sent_at > *at) {
                                newest = Some((message.id.to_string(), message.sent_at));
                            }
                        }
                    }
                }
                Err(error) => {
                    skipped += 1;
                    // The first one only: a rotation this device has not caught up with fails
                    // every message on the page, and nine copies of one sentence bury the count.
                    if skipped == 1 {
                        crate::bootlog::note(&format!(
                            "sync: skipped a message this device could not open: {error}"
                        ));
                    }
                    eprintln!("skipping a message this device cannot open: {error}");
                }
            }
        }
        state
            .store
            .store_cursor(&response.cursor(account.clone()))?;
        state.reload()?;
    }

    if let Some((id, sent_at)) = newest {
        let now = chrono::Utc::now();
        let seconds = (now - sent_at).num_milliseconds() as f64 / 1000.0;
        crate::bootlog::note(&format!(
            "sync: newest message {id} was sent at {}, read here at {} - {seconds:.1}s end to end, from the provider to this device",
            sent_at.to_rfc3339(),
            now.to_rfc3339()
        ));
    }

    // One line per account per pull, whatever it found. A build that never pulled and a build that
    // pulled and found nothing used to look identical in the log, and that is how two installs went
    // by with no sync running at all.
    crate::bootlog::note(&format!(
        "sync: pulled {pulled}, applied {applied}, skipped {skipped} from seq {} for {}",
        cursor.seq,
        account.as_str()
    ));

    // Drafts the agent proposed for this account. Their bodies come from the relay in the clear,
    // and each one names the relay sequence it answers; a draft whose message this device has not
    // seen yet is skipped rather than filed under a guess.
    if let Ok(page) = client.pull_drafts(&account, "").await {
        let mut state = lock(&shared)?;
        for draft in page.drafts {
            let Some(thread_id) = state
                .store
                .thread_for_seq(account.as_str(), draft.reply_to_seq)?
            else {
                continue;
            };
            // The relay holds only the sealed envelope; the words appear here, on the device that
            // holds the account key, and nowhere else.
            let body = match draft.open(&keyring) {
                Ok(body) => body,
                Err(error) => {
                    eprintln!("skipping a draft this device cannot open: {error}");
                    continue;
                }
            };
            let record = unified_storage::DraftRecord {
                id: draft.id,
                account_id: account.as_str().to_owned(),
                reply_to_seq: draft.reply_to_seq as i64,
                thread_id,
                status: draft.status,
                reply_kind: draft.reply_kind,
                body,
                model_id: draft.model_id,
                model_sha256: draft.model_sha256,
                vision_model: String::new(),
                prompt_version: draft.prompt_version,
                kb_version: draft.kb_version,
                used_rows: String::new(),
                generated_at: draft.generated_at,
                expires_at: draft.expires_at,
            };
            let _ = state.store.save_draft(&record);
        }
        state.reload()?;
    }

    if applied > 0 {
        // A sync just wrote a batch of rows; fold the write-ahead log back into the file.
        if let Ok(state) = lock(&shared) {
            if let Err(error) = state.store.checkpoint() {
                eprintln!("checkpoint after sync failed: {error}");
            }
        }
    }

    if response.next_seq > cursor.seq {
        client
            .acknowledge(&account, response.next_seq, Some(keyring.active_version()))
            .await?;
    }
    Ok(SyncOutcome {
        pulled,
        applied,
        skipped,
    })
}

/// Draw this account's key pair if the device has none, and keep it in the vault.
///
/// One pair per account, drawn on the device that first needs it. It is what a sealed message is
/// sealed to, so losing it means losing every message the relay stored sealed to it: there is no
/// recovery path until the phrase work exists, and that is the honest cost of the design.
fn ensure_account_pair(
    shared: Arc<Mutex<AppState>>,
    account: &unified_core::AccountId,
) -> Result<AccountKeyPair, AppError> {
    let mut state = lock(&shared)?;
    if let Some(pair) = state
        .sessions
        .get(account.as_str())
        .and_then(|s| s.pair.clone())
    {
        return Ok(pair);
    }

    let mut record = state
        .sessions
        .get(account.as_str())
        .map(|session| session.record.clone())
        .ok_or_else(|| AppError::Other(format!("no session for {account}")))?;

    let pair = AccountKeyPair::generate();
    record.sealed_account_pair = Some(state.vault.seal_account_pair(
        &record.account_id,
        pair.secret_bytes(),
        record.key_version,
    )?);
    record.public_key_published = false;
    state.vault.put_session(record.clone());
    state.vault.save()?;
    if let Some(session) = state.sessions.get_mut(account.as_str()) {
        session.record = record;
        session.pair = Some(pair.clone());
    }
    eprintln!("sealing: drew the account key pair for {account}");
    Ok(pair)
}

/// Publish the public half once, and remember that it was published.
///
/// A failure here is not a failed sync: the account stays on the old format and every message is
/// still readable, so the caller logs it and carries on.
async fn publish_public_key_once(
    shared: Arc<Mutex<AppState>>,
    client: &RelayClient,
    account: &unified_core::AccountId,
) -> Result<(), AppError> {
    let (pair, published) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(account.as_str())
            .ok_or_else(|| AppError::Other(format!("no session for {account}")))?;
        (session.pair.clone(), session.record.public_key_published)
    };
    let Some(pair) = pair else {
        return Ok(());
    };
    if published {
        return Ok(());
    }

    let answer = client
        .publish_public_key(account, &pair.public_key_text())
        .await?;

    let mut state = lock(&shared)?;
    if let Some(session) = state.sessions.get_mut(account.as_str()) {
        session.record.public_key_published = true;
        let record = session.record.clone();
        state.vault.put_session(record);
    }
    state.vault.save()?;
    eprintln!(
        "sealing: the relay now stores this account as {} ({} devices without a key)",
        answer.seal_format, answer.devices_missing_public_key
    );
    Ok(())
}

/// The relay address the sample accounts point at. It cannot resolve, on purpose.
const SAMPLE_RELAY: &str = "https://relay.invalid";

/// Whether this session is one of the sample accounts.
///
/// They exist to show the interface with something in it, and they have no relay. They must never
/// enter the sync path: attempting it produced eight "sync failed" lines per pass, nineteen
/// seconds after launch, for accounts that are working exactly as intended.
pub fn is_sample(record: &crate::vault::SessionRecord) -> bool {
    record.relay_url.trim_end_matches('/') == SAMPLE_RELAY
}

/// One event the relay's socket delivered whole, so the app can show it without a pull.
///
/// The envelope is the same sealed blob `/v1/accounts/:id/messages` would have returned for that
/// sequence, produced by the same sealing call that wrote it to the relay's store. The socket is a
/// faster way to receive it, not a different kind of thing.
#[derive(Debug, serde::Deserialize)]
pub struct SocketEvent {
    /// The relay's sequence for this event. It calls the field `sequence` on the wire and `seq` in
    /// the pull's response, so both are accepted rather than betting on one.
    #[serde(alias = "sequence")]
    pub seq: u64,
    pub key_version: u32,
    pub received_at: chrono::DateTime<chrono::Utc>,
    pub envelope: unified_relay_client::StoredEnvelope,
}

/// Apply one event the socket delivered, with no pull and no cursor movement.
///
/// The cursor is deliberately untouched: it is the pull's, and only the pull's. If this event cannot
/// be opened - a key rotation this device has not caught up with, a format it does not know - the
/// pull finds the same sequence and handles it the way it handles every other one. Advancing the
/// cursor here would turn a single unopenable envelope into a permanent hole, because the pull
/// starts after the cursor.
///
/// Returns whether anything in the store changed. The event is applied through the same
/// `apply_event` a pull uses, so a message, a status and a reaction all take the same path they
/// always did.
pub async fn apply_socket_event(
    shared: Arc<Mutex<AppState>>,
    account_id: &str,
    event: SocketEvent,
) -> Result<Option<String>, AppError> {
    let (keyring, pair, account) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(account_id)
            .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
        (
            session.keyring.clone(),
            session.pair.clone(),
            session.account.clone(),
        )
    };
    let seq = event.seq;
    let stored = unified_relay_client::StoredMessage {
        seq: event.seq,
        received_at: event.received_at,
        key_version: event.key_version,
        envelope: event.envelope,
    };
    let opened = match stored.open(&keyring, pair.as_ref()) {
        Ok(opened) => opened,
        Err(error) => {
            // One line, one attempt, no retry: the pull is what resolves this.
            crate::bootlog::note(&format!(
                "socket: could not open {account_id}#{seq}, leaving it to the pull: {error}"
            ));
            return Ok(None);
        }
    };
    let is_reaction = matches!(&opened, unified_core::WebhookEvent::Reaction(_));
    let mut state = lock(&shared)?;
    if let unified_core::WebhookEvent::Message(message) = &opened {
        let _ = state
            .store
            .record_relay_seq(account_id, seq, message.id.as_str());
    }
    let changed = state.apply_event(&opened)?;
    let applied_thread = if changed {
        state.reload()?;
        match &opened {
            // The conversation this landed in, so the caller can say it was read if it is the one
            // on screen. A message that arrives in front of him is read; a badge for it is a lie.
            unified_core::WebhookEvent::Message(message) => Some(
                unified_core::ThreadId::for_account_peer(&account, &message.peer_id)
                    .as_str()
                    .to_owned(),
            ),
            _ => None,
        }
    } else {
        None
    };
    drop(state);
    if is_reaction && !changed {
        // A reaction can arrive before the message it reacts to. Nothing to do here: the pull
        // applies in sequence order and will file it. Said out loud so the ordering is visible.
        crate::bootlog::note(&format!(
            "socket: a reaction on {account_id}#{seq} arrived before its message; the next pull files it"
        ));
    }
    Ok(applied_thread)
}

/// The callback a pass uses to show an account's rows before the rest of the pass has finished.
pub type SyncNotifier = Option<Box<dyn FnMut(&str, SyncOutcome) + Send>>;

/// Sync every linked account once.
pub async fn sync_all(shared: Arc<Mutex<AppState>>) -> Result<SyncReport, AppError> {
    sync_all_notifying(shared, None).await
}

/// Sync every linked account once, calling `after` as soon as an account has stored something.
///
/// Accounts are pulled one after another, and the whole pass used to finish before anything reached
/// the screen: his log shows the account the socket named was done one second after the nudge, and
/// the row still waited three more seconds for a second account that had nothing to say. The
/// callback is how the row gets on the glass while the rest of the pass finishes quietly.
pub async fn sync_all_notifying(
    shared: Arc<Mutex<AppState>>,
    mut after: SyncNotifier,
) -> Result<SyncReport, AppError> {
    let accounts: Vec<(String, String)> = {
        let state = lock(&shared)?;
        let mut pairs: Vec<(String, String)> = state
            .sessions
            .iter()
            .filter(|(_, session)| !is_sample(&session.record))
            .map(|(id, session)| (id.clone(), session.record.relay_url.clone()))
            .collect();
        pairs.sort();
        pairs
    };
    let mut report = SyncReport::default();
    let account_count = accounts.len();
    for (account, relay_url) in accounts {
        match sync_account(shared.clone(), account.clone()).await {
            Ok(outcome) => {
                report.pulled += outcome.pulled;
                report.applied += outcome.applied;
                report.skipped += outcome.skipped;
                if outcome.applied > 0 {
                    if let Some(after) = after.as_mut() {
                        after(&account, outcome);
                    }
                }
            }
            // A failed account is a fact the screen has to state. Swallowing it here is how an
            // unreachable relay came out as "Up to date." with nothing to explain the empty list.
            Err(error) => {
                let failure = format!("{relay_url}: {error}");
                crate::bootlog::note(&format!("sync: failed: {failure}"));
                report.failures.push(failure);
            }
        }
    }
    crate::bootlog::note(&format!(
        "sync: {account_count} account(s): pulled {}, applied {}, skipped {}, failed {}",
        report.pulled,
        report.applied,
        report.skipped,
        report.failures.len()
    ));
    Ok(report)
}

/// What one account's pull did, counted: what the relay served, what landed, and what this device
/// could not open.
#[derive(Default, Debug, Clone, Copy)]
pub struct SyncOutcome {
    pub pulled: usize,
    pub applied: usize,
    pub skipped: usize,
}

/// What one sync pass did: how many events landed, and which relays refused to answer.
#[derive(Default, Debug, Clone)]
pub struct SyncReport {
    pub pulled: usize,
    pub applied: usize,
    pub skipped: usize,
    pub failures: Vec<String>,
}

/// Ask the relay for a pairing ticket and return what the screen shows: the QR payload and the six
/// characters for a machine that cannot scan.
pub async fn start_pairing(
    shared: Arc<Mutex<AppState>>,
    account_id: String,
) -> Result<(String, String), AppError> {
    crate::bootlog::note(&format!(
        "pairing: minting a ticket for account {account_id} at {}/v1/accounts/{account_id}/pairing",
        {
            let state = lock(&shared)?;
            state
                .sessions
                .get(&account_id)
                .map(|session| session.record.relay_url.clone())
                .unwrap_or_else(|| "<no session>".to_owned())
        }
    ));
    let (client, account, pair, account_key, key_version) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(&account_id)
            .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
        (
            client_for(&session.record)?,
            session.account.account_id.clone(),
            session.pair.clone(),
            session.keyring.key(session.record.key_version).cloned(),
            session.record.key_version,
        )
    };

    // A device that holds the account's key pair mints the ticket itself: it draws the secret,
    // wraps the pair and the message key into a blob, and the relay stores only the hash and the
    // blob. A device without a pair has nothing to hand over, so it asks the relay for the old
    // kind of ticket and gets a code with it.
    if let (Some(pair), Some(account_key)) = (pair, account_key) {
        let pairing_id = new_uuid();
        let secret = PairingSecret::generate();
        let blob = unified_crypto::pairing::PairingBlob {
            pair,
            account_key,
            key_version,
        };
        let sealed = unified_crypto::pairing::wrap_pairing_blob(&secret, &pairing_id, &blob)?;
        let text = serde_json::to_string(&sealed).map_err(|error| {
            AppError::Other(format!("the pairing blob is not writable: {error}"))
        })?;
        let ticket = client
            .create_pairing_with_blob(&account, PAIRING_TTL_SECONDS, &pairing_id, &secret, &text)
            .await?;
        // No code: the relay never sees this secret, so it cannot derive a typed one from it. The
        // pairing screen hides the code field when this is empty.
        return Ok((ticket.qr_payload, String::new()));
    }

    let ticket = client.create_pairing(&account, PAIRING_TTL_SECONDS).await?;
    Ok((ticket.qr_payload, ticket.code))
}

/// A UUID v4 for a pairing ticket id, which is the salt the blob is wrapped with.
fn new_uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Claim a pairing payload produced by another device.
///
/// The account key arrives sealed under the pairing secret, so it is unwrapped here and stored
/// again under this device's own relay token.
/// Describe a pairing payload for the boot log, without the secret it carries.
///
/// A log is a file a person sends to someone else, so it may say what shape the payload had and
/// which account it names, and never the secret itself.
pub fn describe_link(payload: &str) -> String {
    match parse_qr_payload(payload) {
        Ok(parsed) => format!(
            "a ticket for account {} on {}",
            parsed.account_id.as_str(),
            parsed.relay_url
        ),
        Err(error) => format!("not a ticket: {error}"),
    }
}

/// Register any Telegram webhook this device still owes the relay.
///
/// Called once when the app starts: a registration that failed on a bad network, or that never ran
/// because the app was closed at the wrong moment, gets another try without the person retyping the
/// token. Silence when there is nothing to do.
pub fn register_missing_webhooks(shared: Arc<Mutex<AppState>>) {
    let pending: Vec<String> = match lock(&shared) {
        Ok(state) => state
            .sessions
            .values()
            .filter(|session| session.record.credentials.channel == "telegram")
            // Registered every start, not only when this device has no record of it: the relay's
            // side of a registration can drift - a webhook registered before the relay had a
            // delivery secret keeps delivering unsigned, and every delivery is then rejected -
            // and setWebhook is idempotent. One call per launch is cheap next to a silent outage.
            .filter(|session| !session.record.credentials.access_token.trim().is_empty())
            .map(|session| session.record.account_id.clone())
            .collect(),
        Err(_) => Vec::new(),
    };
    if pending.is_empty() {
        return;
    }
    crate::bootlog::note(&format!(
        "webhook: registering {} telegram account(s) at startup",
        pending.len()
    ));
    crate::runtime::spawn(async move {
        for account_id in pending {
            let _ = register_telegram_webhook(shared.clone(), account_id).await;
        }
    });
}

/// Ask the relay to register this account's Telegram webhook, using the bot token this device holds.
///
/// The token goes to the relay once, over TLS, and the relay does not keep it: it calls Telegram
/// with its own delivery secret and forgets the token. Without this a bot's messages never reach
/// the relay, because a bot's updates do not say which bot they arrived at.
pub async fn register_telegram_webhook(
    shared: Arc<Mutex<AppState>>,
    account_id: String,
) -> Result<String, AppError> {
    let (client, account, token) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(&account_id)
            .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
        (
            client_for(&session.record)?,
            session.account.account_id.clone(),
            session.record.credentials.access_token.clone(),
        )
    };
    if token.trim().is_empty() {
        return Err(AppError::Other(
            "the bot token was not saved on this device".to_owned(),
        ));
    }
    crate::bootlog::note(&format!(
        "webhook: registering for account {}",
        account.as_str()
    ));
    match client.register_webhook(&account, &token).await {
        Ok(url) => {
            crate::bootlog::note(&format!("webhook: registered at {url}"));
            // Remembered so the app does not register again on every start, and so a failure is
            // retried next time instead of being forgotten.
            if let Ok(mut state) = lock(&shared) {
                if let Some(session) = state.sessions.get(&account_id) {
                    let mut record = session.record.clone();
                    record.webhook_registered = true;
                    if let Err(error) = state.put_session(record) {
                        crate::bootlog::note(&format!(
                            "webhook: registered but the record was not saved: {error}"
                        ));
                    }
                }
            }
            Ok(url)
        }
        Err(error) => {
            crate::bootlog::note(&format!("webhook: refused: {error}"));
            Err(AppError::Core(error))
        }
    }
}

pub async fn claim_pairing(
    shared: Arc<Mutex<AppState>>,
    payload: String,
    label: String,
) -> Result<String, AppError> {
    let parsed = parse_qr_payload(&payload)?;
    let client = RelayClient::new(parsed.relay_url.clone(), transport())?;
    let result = client
        .claim_pairing(&PairingClaim {
            pairing_id: parsed.pairing_id.clone(),
            pairing_secret: parsed.pairing_secret.clone(),
            code: None,
            device: DeviceRegistration {
                label: label.clone(),
                platform: DevicePlatform::Android,
            },
        })
        .await?;

    let secret = PairingSecret::from_base64(&parsed.pairing_secret)?;

    // Two ways the key material arrives. The old one: the relay sealed the account key under the
    // pairing secret, and this device opens it. The sealed-account one: the device that held the
    // pair wrapped everything this device needs into a blob, and the relay passed it through
    // without being able to open it. Either way the device ends up holding the account key.
    let mut pair: Option<unified_crypto::AccountKeyPair> = None;
    let (account_key, version, sealed_key) = match result.key_blob.as_deref() {
        Some(text) => {
            let envelope: unified_crypto::SealedEnvelope =
                serde_json::from_str(text).map_err(|error| {
                    AppError::Other(format!("the pairing blob is not readable: {error}"))
                })?;
            let blob = unified_crypto::pairing::unwrap_pairing_blob(
                &secret,
                &parsed.pairing_id,
                &envelope,
            )?;
            pair = Some(blob.pair.clone());
            let sealed = {
                let state = lock(&shared)?;
                state.vault.seal_session_key(
                    result.account.id.as_str(),
                    &blob.account_key,
                    blob.key_version,
                )?
            };
            (blob.account_key, blob.key_version, sealed)
        }
        None => {
            let sealed = result.sealed_key.clone().ok_or_else(|| {
                AppError::Other(
                    "the relay returned neither a sealed key nor a wrapped key for this ticket"
                        .to_owned(),
                )
            })?;
            let (key, version) = unwrap_account_key(&secret, &parsed.pairing_id, &label, &sealed)?;
            (key, version, sealed)
        }
    };
    let mut record = session_record(
        &result.account,
        parsed.relay_url,
        result.device_id.as_str().to_owned(),
        result.device_token.clone(),
        version,
        sealed_key,
    );

    let mut state = lock(&shared)?;
    if let Some(pair) = pair {
        // Arrived in the blob, so it is already the account's pair and is kept beside the key.
        record.sealed_account_pair = Some(state.vault.seal_account_pair(
            &record.account_id,
            pair.secret_bytes(),
            version,
        )?);
        record.public_key_published = false;
        record.webhook_registered = false;
        record.key_wrap = crate::vault::KEY_WRAP_VAULT.to_owned();
    } else {
        // The relay wrapped this key under the pairing secret, not under this device's token, so the
        // record cannot be stored as it arrived: put_session would try to open it with the token and
        // fail with "envelope did not open", which is what a person joining an account that was
        // created somewhere else used to hit. The key is in hand here, so seal it under the vault
        // now, exactly as the blob path above does.
        record.sealed_key = state
            .vault
            .seal_session_key(&record.account_id, &account_key, version)?;
        record.key_wrap = crate::vault::KEY_WRAP_VAULT.to_owned();
    }
    state.put_session(record)?;
    state.reload()?;
    Ok(format!(
        "Linked {} ({}). Paste its provider token on the accounts screen to send from this device.",
        result.account.display_name,
        result.account.channel.display_name()
    ))
}

/// Create a new account on the relay and become its first device.
#[allow(clippy::too_many_arguments)]
pub async fn create_account(
    shared: Arc<Mutex<AppState>>,
    relay_url: String,
    bootstrap_token: String,
    channel: String,
    external_id: String,
    display_name: String,
    label: String,
) -> Result<String, AppError> {
    let client = RelayClient::new(relay_url.clone(), transport())?;
    // A wrong bootstrap token is the likeliest thing to go wrong on a first account, and the raw
    // 401 says nothing a person can act on.
    let result = client
        .bootstrap_account(
            &bootstrap_token,
            &channel,
            &external_id,
            &display_name,
            &label,
            "android",
        )
        .await
        .map_err(|error| {
            let text = error.to_string();
            let lower = text.to_lowercase();
            if text.contains("401") || lower.contains("unauthor") || lower.contains("bootstrap") {
                AppError::Other(
                    "The bootstrap token was not accepted. Copy it again from the computer and paste it here; it must match exactly."
                        .to_owned(),
                )
            } else {
                AppError::Other(text)
            }
        })?;

    let record = session_record(
        &result.account,
        relay_url,
        result.device_id.as_str().to_owned(),
        result.device_token.clone(),
        result.key_version,
        result.sealed_key.clone(),
    );

    let mut state = lock(&shared)?;
    state.put_session(record)?;
    state.reload()?;
    Ok(format!("Added {display_name}"))
}

/// Attach provider credentials to an account that is already linked.
///
/// Pairing carries the account key, never the provider token: the relay must not see provider
/// tokens, so each device keeps its own copy.
pub fn attach_credentials(
    shared: Arc<Mutex<AppState>>,
    account_id: String,
    credentials: Credentials,
) -> Result<(), AppError> {
    let mut state = lock(&shared)?;
    let session = state
        .sessions
        .get(&account_id)
        .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
    let mut record = session.record.clone();
    record.credentials.access_token = credentials.access_token;
    record.credentials.app_secret = credentials.app_secret;
    record.credentials.verify_token = credentials.verify_token;
    record.credentials.send_url = credentials.send_url;
    if !credentials.display_name.is_empty() {
        record.credentials.display_name = credentials.display_name;
    }
    state.put_session(record)?;
    Ok(())
}

/// The devices linked to an account, plus this device's own id.
pub async fn devices(
    shared: Arc<Mutex<AppState>>,
    account_id: String,
) -> Result<(Vec<DeviceInfo>, String), AppError> {
    let (client, account, current) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(&account_id)
            .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
        (
            client_for(&session.record)?,
            session.account.account_id.clone(),
            session.record.device_id.clone(),
        )
    };
    let devices = client.devices(&account).await?;
    Ok((devices, current))
}

/// Revoke a device and adopt the rotated account key.
pub async fn revoke_device(
    shared: Arc<Mutex<AppState>>,
    account_id: String,
    device_id: String,
) -> Result<u32, AppError> {
    let (client, account, token, current_device) = {
        let state = lock(&shared)?;
        let session = state
            .sessions
            .get(&account_id)
            .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
        (
            client_for(&session.record)?,
            session.account.account_id.clone(),
            session.record.device_token.clone(),
            session.record.device_id.clone(),
        )
    };

    let envelope = client
        .revoke_device(&account, &DeviceId::new(device_id))
        .await?;
    let (key, version) = unwrap_from_device_token(
        &token,
        account.as_str(),
        &current_device,
        &envelope.sealed_key,
    )?;

    let mut state = lock(&shared)?;
    let session = state
        .sessions
        .get_mut(&account_id)
        .ok_or_else(|| AppError::Other(format!("no session for {account_id}")))?;
    session.keyring.insert(version, key)?;
    session.record.key_version = version;
    session.record.sealed_key = envelope.sealed_key.clone();
    let record = session.record.clone();
    state.put_session(record)?;
    Ok(version)
}
