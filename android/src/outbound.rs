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
use unified_core::channel::{Channel, OutboundBody, SendRequest};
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
            WhatsAppConfig::new(
                external_id,
                access_token,
                app_secret,
                verify_token,
            ),
            transport,
        )),
        ChannelId::Messenger => Arc::new(MessengerChannel::single(
            account,
            MessengerConfig::new(
                external_id,
                access_token,
                app_secret,
                verify_token,
            ),
            transport,
        )),
        ChannelId::Instagram => Arc::new(InstagramChannel::single(
            account,
            InstagramConfig::new(
                external_id,
                access_token,
                app_secret,
                verify_token,
            ),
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
/// The message is queued in the outbox first, so a send that dies with the process is still
/// recorded and can be retried. On success the outbound message is written locally right away
/// instead of waiting for the provider to echo it back.
pub async fn send_text(
    shared: Arc<Mutex<AppState>>,
    thread_id: ThreadId,
    text: String,
) -> Result<(), AppError> {
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Ok(());
    }

    let (session, peer_id, outbox_id) = {
        let state = lock(&shared)?;
        let summary = state
            .threads
            .iter()
            .find(|summary| summary.id == thread_id)
            .ok_or_else(|| AppError::Other("that thread is gone".to_owned()))?;
        let session = state
            .sessions
            .get(summary.account.account_id.as_str())
            .ok_or_else(|| AppError::Other("the account for that thread is gone".to_owned()))?
            .clone();
        let peer_id = summary.peer_id.clone();
        let body = serde_json::to_vec(&OutboundBody::Text(text.clone()))?;
        let outbox_id =
            state
                .store
                .enqueue_outbound(&session.account, &thread_id, &peer_id, body, None)?;
        (session, peer_id, outbox_id)
    };

    let adapter = adapter_for(&session)?;
    let conversation = ConversationId::new(peer_id.clone());
    let request = SendRequest {
        account: session.account.clone(),
        conversation_id: conversation.clone(),
        peer_id,
        body: OutboundBody::Text(text.clone()),
        client_ref: Some(outbox_id.clone()),
    };

    match adapter.send(request).await {
        Ok(receipt) => {
            let message = Message::outbound(
                session.account.clone(),
                conversation,
                session.account.external_id.clone(),
            )
            .with_provider_id(receipt.provider_message_id)
            .with_text(text)
            .with_status(DeliveryStatus::Sent)
            .at(receipt.sent_at);

            {
                let mut state = lock(&shared)?;
                state.store.apply_message(&message)?;
                state.store.mark_outbound_sent(&outbox_id)?;
                state.reload()?;
            }
            // Tell the relay, so the other devices see this even when the provider never echoes
            // it. A failure here does not fail the send: the message is already out, and the
            // next pull on the other devices will pick it up if this one lands.
            push_to_relay(&session, &message, &outbox_id).await;
            Ok(())
        }
        Err(error) => {
            let message = error.to_string();
            let state = lock(&shared)?;
            state.store.mark_outbound_failed(&outbox_id, &message)?;
            Err(AppError::Core(error))
        }
    }
}

/// Seal an outbound message and push it to the relay, for the other devices.
async fn push_to_relay(session: &Session, message: &Message, client_ref: &str) {
    let event = unified_core::WebhookEvent::Message(message.clone());
    let sealed = match serde_json::to_vec(&event)
        .map_err(unified_core::Error::from)
        .and_then(|plaintext| session
            .keyring
            .seal(unified_relay_client::MESSAGE_CONTEXT, &plaintext))
    {
        Ok(sealed) => sealed,
        Err(error) => {
            eprintln!("outbound push: could not seal the event: {error}");
            return;
        }
    };
    let push = unified_relay_client::OutboundPush {
        client_ref: client_ref.to_owned(),
        provider_message_id: message.provider_id.clone(),
        conversation_id: message.conversation_id.as_str().to_owned(),
        kind: "message".to_owned(),
        sent_at: message.sent_at,
        key_version: sealed.key_version,
        envelope: sealed,
    };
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
