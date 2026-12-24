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
use unified_core::channel::Channel;
use unified_core::transport::{HttpTransport, ReqwestTransport};
use unified_core::{AccountRef, ChannelId, ConversationId, DeliveryStatus, Message, ThreadId};

use crate::state::{AppError, AppState, Session};

fn transport() -> Arc<dyn HttpTransport> {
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

/// Send a text message in the open thread.
///
/// The length check, the queueing and the outbox bookkeeping are `unified-service`'s, so the
/// harness in `service/tests/telegram_e2e.rs` exercises exactly what runs here. What stays in the
/// app is what only the app can do: hold the state lock as little as possible (the store is a
/// SQLite connection and the UI thread must never wait on the network), write the message into the
/// local thread, and tell the relay.
pub async fn send_text(
    shared: Arc<Mutex<AppState>>,
    thread_id: ThreadId,
    text: String,
) -> Result<(), AppError> {
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Ok(());
    }

    let adapter = {
        let mut state = lock(&shared)?;
        let summary = state
            .threads
            .iter()
            .find(|summary| summary.id == thread_id)
            .ok_or_else(|| AppError::Other("that thread is gone".to_owned()))?;
        let session = state
            .sessions
            .get(summary.account.account_id.as_str())
            .ok_or_else(|| AppError::Other("the account for that thread is gone".to_owned()))?;
        // A sample account exists to show the app on a first run. It has no provider token and
        // its relay does not exist, so a send finishes here: the message appears in the thread as
        // sent, and nothing is attempted against a provider that was never linked.
        if crate::sample::is_sample_account(summary.account.account_id.as_str()) {
            let message = Message::outbound(
                summary.account.clone(),
                ConversationId::new(summary.peer_id.clone()),
                summary.account.external_id.clone(),
            )
            .with_provider_id(format!("sample-out-{}", chrono::Utc::now().timestamp_millis()))
            .with_text(text)
            .with_status(DeliveryStatus::Sent)
            .at(chrono::Utc::now());
            state.store.apply_message(&message)?;
            state.reload()?;
            return Ok(());
        }
        let peer_id = summary.peer_id.clone();
        let prepared = unified_service::queue_text(
            &state.store,
            adapter_for(session)?.as_ref(),
            &session.account,
            &thread_id,
            &peer_id,
            &text,
        )?;
        (session.clone(), peer_id, prepared, adapter_for(session)?)
    };
    let (session, peer_id, prepared, adapter) = adapter;

    let outcome = adapter.send(prepared.request()).await;
    let failure = {
        let state = lock(&shared)?;
        unified_service::settle(&state.store, &prepared.outbox_id, 0, &outcome)?
    };

    match outcome {
        Ok(receipt) => {
            let message = Message::outbound(
                session.account.clone(),
                ConversationId::new(peer_id),
                session.account.external_id.clone(),
            )
            .with_provider_id(receipt.provider_message_id)
            .with_text(text)
            .with_status(DeliveryStatus::Sent)
            .at(receipt.sent_at);

            {
                let mut state = lock(&shared)?;
                state.store.apply_message(&message)?;
                state.reload()?;
            }
            // Tell the relay, so the other devices see this even when the provider never echoes
            // it. A failure here does not fail the send: the message is already out, and the
            // next pull on the other devices will pick it up if this one lands.
            push_to_relay(&session, &message, &prepared.outbox_id).await;
            Ok(())
        }
        Err(error) => {
            debug_assert!(failure.is_some());
            Err(AppError::Core(error))
        }
    }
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
                session.account.external_id.clone(),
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
