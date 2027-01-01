//! Sending a message: this device to the provider, with the account's own token.
//!
//! The relay is not in this path. Provider tokens stay on devices, and sending keeps working while
//! the relay is unreachable, at the cost of doing retries and rate limiting here.

use std::sync::{Arc, Mutex, MutexGuard};

use unified_channel_instagram::{InstagramChannel, InstagramConfig};
use unified_channel_messenger::{MessengerChannel, MessengerConfig};
use unified_channel_telegram::{BotConfig, TelegramBotChannel};
use unified_channel_tiktok::{TikTokChannel, TikTokConfig};
use unified_channel_whatsapp::{WhatsAppChannel, WhatsAppConfig};
use unified_core::channel::{Channel, ReactionRequest};
use unified_core::transport::{HttpTransport, ReqwestTransport};
use unified_core::{
    AccountRef, ChannelId, ConversationId, DeliveryStatus, Message, Reaction, ThreadId,
};

use crate::state::{AppError, AppState, Session};

pub(crate) fn transport() -> Arc<dyn HttpTransport> {
    Arc::new(ReqwestTransport::new())
}

/// Build the adapter for one account from the credentials in the vault.
///
/// A channel whose token is missing produces an error the UI shows, not a panic: a device that
/// paired but never received the provider token can read and cannot send.
pub fn adapter_for(session: &Session) -> Result<Arc<dyn Channel>, AppError> {
    let credentials = &session.record.credentials;
    if credentials.access_token.trim().is_empty() {
        return Err(AppError::Other(
            "this device has no provider token for the account. Add one on the accounts screen."
                .to_owned(),
        ));
    }
    let transport = transport();
    let account = session.account.clone();
    let external_id = credentials.external_id.clone();
    let access_token = credentials.access_token.clone();
    let app_secret = credentials.app_secret.clone();
    let verify_token = credentials.verify_token.clone();

    let adapter: Arc<dyn Channel> = match session.account.channel {
        ChannelId::WhatsApp => Arc::new(WhatsAppChannel::single(
            account,
            WhatsAppConfig::new(external_id, access_token, app_secret, verify_token),
            transport,
        )),
        ChannelId::Messenger => Arc::new(MessengerChannel::single(
            account,
            MessengerConfig::new(external_id, access_token, app_secret, verify_token),
            transport,
        )),
        ChannelId::Instagram => Arc::new(InstagramChannel::single(
            account,
            InstagramConfig::new(external_id, access_token, app_secret, verify_token),
            transport,
        )),
        ChannelId::TikTok => {
            if credentials.send_url.trim().is_empty() {
                return Err(AppError::Other(
                    "TikTok needs its send endpoint on this device. Paste it from the channel runbook."
                        .to_owned(),
                ));
            }
            Arc::new(TikTokChannel::single(
                account,
                TikTokConfig::new(
                    external_id,
                    access_token,
                    app_secret,
                    credentials.send_url.clone(),
                )?,
                transport,
            ))
        }
        ChannelId::Telegram => Arc::new(TelegramBotChannel::single(
            account,
            BotConfig::new(access_token, verify_token),
            transport,
        )),
    };

    Ok(adapter)
}

fn lock(shared: &Arc<Mutex<AppState>>) -> Result<MutexGuard<'_, AppState>, AppError> {
    shared
        .lock()
        .map_err(|_| AppError::Other("the app state lock is poisoned".to_owned()))
}

/// A message written into the conversation before the provider has answered.
///
/// Everything the send needs once the row exists. Held across the await on purpose: it is the whole
/// state of one send, and nothing else may touch it.
pub struct PendingSend {
    session: Session,
    prepared: unified_service::Prepared,
    adapter: Arc<dyn Channel>,
    message_id: unified_core::MessageId,
    started: std::time::Instant,
}

/// Write the message into the thread, and hand back what the send needs.
///
/// The row is the point. It is written before any network call, so what the person typed appears in
/// the conversation they typed it in straight away, and the provider's answer only fills in its id
/// and its status afterwards. `None` means there is nothing left to do: an empty line, or a sample
/// account, which completes on the device without contacting anybody.
pub fn prepare_send(
    shared: Arc<Mutex<AppState>>,
    thread_id: ThreadId,
    text: String,
) -> Result<Option<PendingSend>, AppError> {
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Ok(None);
    }
    let started = std::time::Instant::now();

    let (session, peer_id, prepared, adapter) = {
        let mut state = lock(&shared)?;
        let (account, peer_id) = {
            let summary = state
                .threads
                .iter()
                .find(|summary| summary.id == thread_id)
                .ok_or_else(|| AppError::Other("that thread is gone".to_owned()))?;
            (summary.account.clone(), summary.peer_id.clone())
        };
        let session = state
            .sessions
            .get(account.account_id.as_str())
            .ok_or_else(|| AppError::Other("the account for that thread is gone".to_owned()))?
            .clone();

        // A sample account exists to show the app on a first run. It has no provider token and its
        // relay does not exist, so a send finishes here: the message appears in the thread as sent,
        // and nothing is attempted against a provider that was never linked.
        if crate::sample::is_sample_account(account.account_id.as_str()) {
            let message = Message::outbound(
                account.clone(),
                ConversationId::new(peer_id.clone()),
                peer_id.clone(),
            )
            .with_provider_id(format!(
                "sample-out-{}",
                chrono::Utc::now().timestamp_millis()
            ))
            .with_text(text)
            .with_status(DeliveryStatus::Sent)
            .at(chrono::Utc::now());
            state.store.apply_message(&message)?;
            state.reload()?;
            return Ok(None);
        }

        let adapter = adapter_for(&session)?;
        let prepared = unified_service::queue_text(
            &state.store,
            adapter.as_ref(),
            &session.account,
            &thread_id,
            &peer_id,
            &text,
        )?;
        (session, peer_id, prepared, adapter)
    };

    let message = Message::outbound(
        session.account.clone(),
        ConversationId::new(peer_id.clone()),
        peer_id,
    )
    .with_text(text)
    .with_status(DeliveryStatus::Queued)
    .at(chrono::Utc::now());
    let message_id = message.id.clone();
    {
        let mut state = lock(&shared)?;
        state.store.apply_message(&message)?;
        state.reload()?;
    }
    crate::bootlog::note(&format!(
        "send: row in the thread after {}ms, before any network call",
        started.elapsed().as_millis()
    ));
    Ok(Some(PendingSend {
        session,
        prepared,
        adapter,
        message_id,
        started,
    }))
}

/// Send what `prepare_send` wrote, and settle the row with what the provider said.
pub async fn finish_send(
    shared: Arc<Mutex<AppState>>,
    pending: PendingSend,
) -> Result<(), AppError> {
    let PendingSend {
        session,
        prepared,
        adapter,
        message_id,
        started,
    } = pending;

    let outcome = adapter.send(prepared.request()).await;
    let provider_ms = started.elapsed().as_millis();
    let failure = {
        let state = lock(&shared)?;
        unified_service::settle(&state.store, &prepared.outbox_id, 0, &outcome)?
    };

    match outcome {
        Ok(receipt) => {
            let stored = {
                let mut state = lock(&shared)?;
                state.store.finish_outbound(
                    &message_id,
                    &receipt.provider_message_id,
                    DeliveryStatus::Sent,
                )?;
                state.reload()?;
                state.store.message(&message_id)?
            };
            crate::bootlog::note(&format!(
                "send: the provider answered {provider_ms}ms after the tap, row marked sent"
            ));
            // The other devices learn about this from the relay. The person waiting on the screen
            // does not: the push runs on its own, so its round trip is never part of the send.
            if let Some(message) = stored {
                let session = session.clone();
                let outbox_id = prepared.outbox_id.clone();
                crate::runtime::spawn(async move {
                    let pushed = std::time::Instant::now();
                    push_to_relay(&session, &message, &outbox_id).await;
                    crate::bootlog::note(&format!(
                        "send: relay push took {}ms, not waited on",
                        pushed.elapsed().as_millis()
                    ));
                });
            }
            Ok(())
        }
        Err(error) => {
            debug_assert!(failure.is_some());
            {
                let mut state = lock(&shared)?;
                state
                    .store
                    .finish_outbound(&message_id, "", DeliveryStatus::Failed)?;
                state.reload()?;
            }
            crate::bootlog::note(&format!(
                "send: the provider refused {provider_ms}ms after the tap: {error}"
            ));
            Err(AppError::Core(error))
        }
    }
}

/// Send a text message in the open thread, waiting for the provider.
///
/// Kept for the paths that want the whole send before they say anything - approving a draft, where
/// the card's own buttons are the feedback. The conversation composer uses prepare and finish, so
/// the row is on screen before the network is touched.
pub async fn send_text(
    shared: Arc<Mutex<AppState>>,
    thread_id: ThreadId,
    text: String,
) -> Result<(), AppError> {
    match prepare_send(shared.clone(), thread_id, text)? {
        Some(pending) => finish_send(shared, pending).await,
        None => Ok(()),
    }
}

/// The emoji the picker offers for a channel, or an empty list when it cannot react.
///
/// This is read from the channel's own declaration rather than from a connected account, so the
/// picker is right before any account is linked, and a sample account offers exactly what its
/// channel can send.
pub fn reaction_emoji_for(channel: ChannelId) -> &'static [&'static str] {
    match channel {
        ChannelId::WhatsApp => unified_channel_whatsapp::api::REACTIONS,
        ChannelId::Messenger => unified_channel_messenger::api::REACTIONS,
        ChannelId::Instagram => unified_channel_instagram::api::REACTIONS,
        ChannelId::Telegram => unified_channel_telegram::api::REACTIONS,
        // TikTok receives reactions as webhook events and has no way to send one.
        ChannelId::TikTok => &[],
    }
}

/// React to a message in the open thread, or take the reaction back.
///
/// Nothing is written until the provider answers, so the row can only show a reaction that
/// happened. The one exception is the sample account, which completes on the device and contacts
/// nobody, the same way a sample send does.
///
/// A reaction is not pushed to the relay: the relay's outbound route accepts only a message
/// event, so the other devices learn about this reaction from the provider's own echo, if the
/// provider sends one.
pub async fn send_reaction(
    shared: Arc<Mutex<AppState>>,
    thread_id: ThreadId,
    provider_message_id: String,
    emoji: Option<String>,
) -> Result<(), AppError> {
    let removed = emoji.is_none();
    let (session, peer_id, adapter) = {
        let mut state = lock(&shared)?;
        let (account, peer_id) = {
            let summary = state
                .threads
                .iter()
                .find(|summary| summary.id == thread_id)
                .ok_or_else(|| AppError::Other("that thread is gone".to_owned()))?;
            (summary.account.clone(), summary.peer_id.clone())
        };
        let session = state
            .sessions
            .get(account.account_id.as_str())
            .cloned()
            .ok_or_else(|| AppError::Other("the account for that thread is gone".to_owned()))?;

        if crate::sample::is_sample_account(account.account_id.as_str()) {
            let reaction = Reaction {
                account,
                conversation_id: ConversationId::new(peer_id),
                provider_message_id,
                emoji,
                removed,
                at: chrono::Utc::now(),
            };
            state.store.apply_reaction_from(&reaction, true)?;
            state.reload()?;
            return Ok(());
        }

        let adapter = adapter_for(&session)?;
        if !adapter.capabilities().supports_reactions {
            return Err(AppError::Other(
                "this channel can receive reactions but cannot send them".to_owned(),
            ));
        }
        (session, peer_id, adapter)
    };

    let request = ReactionRequest {
        account: session.account.clone(),
        conversation_id: ConversationId::new(peer_id.clone()),
        peer_id: peer_id.clone(),
        provider_message_id: provider_message_id.clone(),
        emoji: emoji.clone(),
    };
    // The ids this is about to send, in the log before the provider is asked. A refusal that says
    // "message to react not found" is unanswerable without knowing which chat and which message id
    // were sent, and both are decided here.
    crate::bootlog::note(&format!(
        "react: sending {emoji:?} to chat {peer_id} for message {provider_message_id} on account {}",
        session.account.account_id.as_str()
    ));
    adapter
        .send_reaction(request)
        .await
        .map_err(AppError::Core)?;

    let reaction = Reaction {
        account: session.account.clone(),
        conversation_id: ConversationId::new(peer_id),
        provider_message_id,
        emoji,
        removed,
        at: chrono::Utc::now(),
    };
    let emoji_for_log = reaction.emoji.clone();
    let id_for_log = reaction.provider_message_id.clone();
    let mut state = lock(&shared)?;
    // Written locally as soon as the provider has taken it. Telegram does not send a bot its own
    // reactions back as updates, so waiting for an echo would mean waiting forever: the reaction
    // is in the store and on the row the moment this returns, and the provider's echo, if one ever
    // arrives, confirms the entry rather than creating it.
    let applied = state.store.apply_reaction_from(&reaction, true)?;
    state.reload()?;
    crate::bootlog::note(&format!(
        "react: {emoji_for_log:?} on {id_for_log} applied locally, {}",
        if applied {
            "the row will draw it now".to_owned()
        } else {
            "but that message is not in the store, so nothing changed".to_owned()
        }
    ));
    Ok(())
}

/// Try to send whatever is still queued.
///
/// Called when the app comes back to the foreground, which is the moment a connection that was
/// gone is most likely to be back. A message that failed while the phone was offline goes out
/// here; one the provider will never take is set aside by the service rather than retried forever.
pub async fn retry_pending(shared: Arc<Mutex<AppState>>) {
    let (pending, skipped, adapters) = {
        let Ok(state) = shared.lock() else { return };
        let adapters: Vec<(String, Arc<dyn Channel>)> = state
            .sessions
            .values()
            .filter_map(|session| {
                adapter_for(session)
                    .ok()
                    .map(|adapter| (session.account.account_id.as_str().to_owned(), adapter))
            })
            .collect();
        let (pending, skipped) = match unified_service::prepare_pending(&state.store, 20) {
            Ok(batch) => batch,
            Err(error) => {
                eprintln!("retry pending: {error}");
                return;
            }
        };
        (pending, skipped, adapters)
    };

    let mut settled = Vec::new();
    for row in pending {
        let Some(adapter) = adapters
            .iter()
            .find(|(id, _)| id == row.account.account_id.as_str())
            .map(|(_, adapter)| Arc::clone(adapter))
        else {
            continue;
        };
        let outcome = adapter.send(row.request()).await;
        let failure = {
            let Ok(state) = shared.lock() else { return };
            let attempts = state
                .store
                .outbound_status(&row.outbox_id)
                .ok()
                .flatten()
                .map(|status| status.1)
                .unwrap_or(0);
            unified_service::settle(&state.store, &row.outbox_id, attempts, &outcome).ok().flatten()
        };
        let _ = failure;
        if let Ok(receipt) = outcome {
            settled.push((row, receipt));
        }
    }

    if skipped.is_empty() && settled.is_empty() {
        return;
    }
    {
        let Ok(mut state) = shared.lock() else { return };
        for (row, receipt) in settled {
            let Some(session) = state.sessions.get(row.account.account_id.as_str()).cloned() else {
                continue;
            };
            let message = Message::outbound(
                session.account.clone(),
                ConversationId::new(row.peer_id.clone()),
                row.peer_id.clone(),
            )
            .with_provider_id(receipt.provider_message_id)
            .with_status(DeliveryStatus::Sent)
            .at(receipt.sent_at);
            if let Err(error) = state.store.apply_message(&message) {
                eprintln!("retry pending: could not store the sent message: {error}");
            }
        }
        if let Err(error) = state.reload() {
            eprintln!("retry pending: reload failed: {error}");
        }
    }
}

/// Seal an outbound message and push it to the relay, for the other devices.
async fn push_to_relay(session: &Session, message: &Message, client_ref: &str) {
    let event = unified_core::WebhookEvent::Message(message.clone());
    let sealed = match serde_json::to_vec(&event)
        .map_err(unified_core::Error::from)
        .and_then(|plaintext| {
            session
                .keyring
                .seal(unified_relay_client::MESSAGE_CONTEXT, &plaintext)
        }) {
        Ok(sealed) => sealed,
        Err(error) => {
            eprintln!("outbound push: could not seal the event: {error}");
            return;
        }
    };
    let push = unified_relay_client::OutboundPush::for_message(client_ref, message, sealed);
    let client = match crate::relay::client_for(&session.record) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("outbound push: no relay client: {error}");
            return;
        }
    };
    if let Err(error) = client
        .push_outbound(&message.account.account_id, &push)
        .await
    {
        eprintln!("outbound push failed, the message is still sent: {error}");
    }
}

/// The account reference for a session.
pub fn account_ref(session: &Session) -> AccountRef {
    session.account.clone()
}
