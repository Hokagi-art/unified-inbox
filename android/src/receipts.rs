//! Read receipts.
//!
//! Reading a message is a local act in this app: opening a conversation marks it read on this
//! device whatever the settings say. Telling the other side is a separate decision, and it is the
//! one this module makes - per conversation, per platform, or for the whole app, resolved in one
//! place in the store so the order cannot be got wrong here.
//!
//! Until now the app sent none at all. That was not a setting; there was no code for it, and the
//! WhatsApp adapter claimed the capability while answering `Unsupported`. This is that code.

use std::sync::{Arc, Mutex};

use unified_core::{Direction, ThreadId};

use crate::outbound::adapter_for;
use crate::state::AppState;

/// How many messages one visit reports. A conversation opened after a week away should not send a
/// hundred calls to say so, and the platform only cares that the newest ones were seen.
const PER_VISIT: usize = 5;

/// Report the newest inbound messages of a conversation as read, if the person allows it.
///
/// Returns how many receipts the provider accepted. Every path writes one line to the boot log: off,
/// sent, unsupported, or failed. A receipt that is silently not sent is the same on screen as one
/// that was, and only the log can tell them apart.
pub async fn report_read(shared: Arc<Mutex<AppState>>, thread: String) -> usize {
    let (account_id, ids) = {
        let Ok(state) = shared.lock() else { return 0 };
        let id = ThreadId::new(thread.clone());
        let enabled = match state.store.ui_settings() {
            Ok(settings) => state
                .store
                .read_receipts_for_thread(&id, settings.read_receipts)
                .unwrap_or(false),
            Err(_) => false,
        };
        if !enabled {
            crate::bootlog::note(&format!("receipt: off for {thread}, nothing sent"));
            return 0;
        }
        let Some(session) = state.session_for_thread(&id) else {
            crate::bootlog::note(&format!("receipt: no account holds {thread}"));
            return 0;
        };
        let account_id = session.account.account_id.as_str().to_owned();
        // The newest inbound messages that carry an id the provider will recognise. Oldest first,
        // so the newest receipt is the last call and a failure part-way still leaves the thread
        // looking read.
        let mut ids: Vec<String> = Vec::new();
        match state.store.thread_messages(&id, 50) {
            Ok(messages) => {
                for message in messages.iter().rev() {
                    if message.direction != Direction::Inbound {
                        continue;
                    }
                    if message.provider_id.is_empty() {
                        continue;
                    }
                    ids.push(message.provider_id.clone());
                    if ids.len() >= PER_VISIT {
                        break;
                    }
                }
            }
            Err(error) => {
                crate::bootlog::note(&format!("receipt: cannot read {thread}: {error}"));
                return 0;
            }
        }
        ids.reverse();
        (account_id, ids)
    };

    if ids.is_empty() {
        crate::bootlog::note(&format!("receipt: nothing inbound to report in {thread}"));
        return 0;
    }

    let (adapter, account) = {
        let Ok(state) = shared.lock() else { return 0 };
        match state.sessions.get(&account_id) {
            Some(session) => match adapter_for(session) {
                Ok(adapter) => (adapter, session.account.clone()),
                Err(error) => {
                    crate::bootlog::note(&format!("receipt: no adapter for {account_id}: {error}"));
                    return 0;
                }
            },
            None => {
                crate::bootlog::note(&format!("receipt: no session for {account_id}"));
                return 0;
            }
        }
    };

    // A channel that says it cannot report a receipt is not asked at all, and nothing is written to
    // the log for it. Before this, every conversation open ran the loop below against Telegram -
    // five calls that could not succeed, one line saying so, and another saying none were reported.
    if !adapter.capabilities().supports_read_receipts {
        return 0;
    }

    let mut sent = 0;
    for provider_id in &ids {
        match adapter.mark_read(&account, provider_id).await {
            Ok(()) => sent += 1,
            Err(unified_core::Error::Unsupported(note)) => {
                // Said once, and it stops: retrying a call the adapter does not make would be the
                // same answer five times in his log.
                crate::bootlog::note(&format!(
                    "receipt: {} cannot report a receipt: {note}",
                    account.channel
                ));
                break;
            }
            Err(error) => {
                crate::bootlog::note(&format!(
                    "receipt: the provider refused {provider_id}: {error}"
                ));
            }
        }
    }
    crate::bootlog::note(&format!(
        "receipt: {sent} of {} reported read in {thread}",
        ids.len()
    ));
    sent
}
