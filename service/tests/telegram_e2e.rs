//! Telegram, end to end, on this machine.
//!
//! Every case here runs the same code the phone runs: the real adapter, the real store, the real
//! send path from `unified-service`. What stands in for Telegram is a scripted transport that
//! answers the way the Bot API does, including refusing a revoked token and failing a connection.
//! What stands in for the phone is nothing: there is no device in this file.
//!
//! What this does NOT prove: that a real bot token works. That needs the token, and until a real
//! `setWebhook` + a real message + a real reply have happened against api.telegram.org, the
//! channel is not proven, only built.
//!
//! Run with `cargo test -p unified-service --test telegram_e2e -- --nocapture` for the table.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use serde_json::{json, Value};

use unified_channel_telegram::{BotConfig, TelegramBotChannel};
use unified_core::channel::{Channel, WebhookEvent, WebhookOutcome, WebhookRequest};
use unified_core::ids::AccountId;
use unified_core::transport::HttpTransport;
use unified_core::{AccountRef, ChannelId, Error, Message, ThreadId};
use unified_service::{drain_pending, send_text, MAX_ATTEMPTS};
use unified_storage::{AccountRecord, Store};

const TOKEN: &str = "123456:AAH-test-token";
const SECRET: &str = "hook-secret";
const CHAT_ID: &str = "555000111";

// -------------------------------------------------------------------------------------------
// The stand-in for api.telegram.org.

#[derive(Debug, Clone)]
enum Step {
    /// Answer with this JSON body.
    Json(Value),
    /// Fail the way a cut connection fails, before any HTTP status exists.
    Unreachable,
}

#[derive(Debug)]
struct ScriptedBotApi {
    steps: Mutex<VecDeque<Step>>,
    posts: Mutex<Vec<(String, Value)>>,
    next_message_id: Mutex<i64>,
}

impl ScriptedBotApi {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            posts: Mutex::new(Vec::new()),
            next_message_id: Mutex::new(700),
        }
    }

    fn healthy() -> Self {
        Self::new(Vec::new())
    }

    fn posts(&self) -> Vec<(String, Value)> {
        self.posts.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpTransport for ScriptedBotApi {
    async fn post_json(
        &self,
        url: &str,
        _bearer: Option<&str>,
        body: &Value,
    ) -> unified_core::Result<Value> {
        self.posts
            .lock()
            .unwrap()
            .push((url.to_owned(), body.clone()));
        let step = self.steps.lock().unwrap().pop_front();
        match step {
            Some(Step::Unreachable) => Err(Error::Transport("connection reset by peer".to_owned())),
            Some(Step::Json(value)) => Ok(value),
            None => {
                let mut next = self.next_message_id.lock().unwrap();
                *next += 1;
                Ok(json!({ "ok": true, "result": { "message_id": *next } }))
            }
        }
    }

    async fn get_json(&self, _url: &str, _bearer: Option<&str>) -> unified_core::Result<Value> {
        Ok(json!({ "ok": true, "result": {} }))
    }
}

// -------------------------------------------------------------------------------------------
// Fixtures.

fn account_ref() -> AccountRef {
    AccountRef::new(ChannelId::Telegram, AccountId::new("acc"), "bot-1")
}

fn store_with_account() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .register_account(&AccountRecord {
            id: AccountId::new("acc"),
            channel: ChannelId::Telegram,
            external_id: "bot-1".to_owned(),
            display_name: "Telegram".to_owned(),
            key_version: 1,
            created_at: Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap(),
        })
        .unwrap();
    store
}

fn channel(api: Arc<ScriptedBotApi>) -> TelegramBotChannel {
    TelegramBotChannel::single(
        account_ref(),
        BotConfig::new(TOKEN, SECRET).with_bot_user_id(999),
        api,
    )
}

/// One real Bot API update, the shape a webhook delivery carries.
fn update(message_id: i64, date: i64, text: &str) -> Value {
    json!({
        "update_id": message_id + 1000,
        "message": {
            "message_id": message_id,
            "from": { "id": 555000111, "is_bot": false, "first_name": "Ahmed" },
            "chat": { "id": 555000111, "type": "private", "first_name": "Ahmed" },
            "date": date,
            "text": text
        }
    })
}

fn delivery(payload: &Value) -> WebhookRequest {
    let mut request = WebhookRequest::new("POST", "/v1/webhooks/telegram");
    request.body = serde_json::to_vec(payload).unwrap();
    request
        .with_header("x-telegram-bot-api-secret-token", SECRET)
        .with_header("content-type", "application/json")
}

fn message_from(outcome: WebhookOutcome) -> Message {
    match outcome {
        WebhookOutcome::Events(events) => match events.into_iter().next() {
            Some(WebhookEvent::Message(message)) => message,
            other => panic!("expected a message event, got {other:?}"),
        },
        other => panic!("expected events, got {other:?}"),
    }
}

fn now_seconds() -> i64 {
    Utc::now().timestamp()
}

// -------------------------------------------------------------------------------------------
// The cases.

#[test]
fn an_inbound_update_becomes_one_message_and_the_reply_reaches_the_provider() {
    let api = Arc::new(ScriptedBotApi::healthy());
    let adapter = channel(api.clone());
    let store = store_with_account();

    // 1. Telegram delivers an update; the adapter accepts it because the secret token matches.
    let outcome =
        adapter.verify_webhook(&delivery(&update(101, now_seconds(), "hi from telegram")));
    let message = message_from(outcome.expect("the delivery should be accepted"));
    assert_eq!(message.text.as_deref(), Some("hi from telegram"));
    assert_eq!(message.conversation_id.as_str(), CHAT_ID);

    // 2. It is stored, and the same update delivered twice stores once.
    assert!(
        store.apply_message(&message).unwrap(),
        "first delivery stores"
    );
    assert!(
        !store.apply_message(&message).unwrap(),
        "the same provider message id must not be stored twice"
    );

    // 3. The reply goes out through the same adapter the app uses.
    let thread = ThreadId::for_account_peer(&account_ref(), CHAT_ID);
    let sent = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            send_text(
                &store,
                &adapter,
                &account_ref(),
                &thread,
                CHAT_ID,
                "reply from the app",
            )
            .await
        })
        .expect("the reply should be accepted by the provider");

    let posts = api.posts();
    assert_eq!(posts.len(), 1, "exactly one provider call");
    assert_eq!(
        posts[0].0,
        format!("https://api.telegram.org/bot{TOKEN}/sendMessage")
    );
    assert_eq!(posts[0].1["chat_id"], json!(CHAT_ID));
    assert_eq!(posts[0].1["text"], json!("reply from the app"));
    assert_eq!(
        store.outbound_status(&sent.outbox_id).unwrap().unwrap().0,
        "sent"
    );
    println!(
        "inbound -> stored once -> reply sent: provider message {} , outbox {} state sent",
        sent.receipt.provider_message_id, sent.outbox_id
    );
}

#[test]
fn a_revoked_token_is_reported_and_the_message_is_set_aside_not_retried_forever() {
    let api = Arc::new(ScriptedBotApi::new(vec![Step::Json(json!({
        "ok": false,
        "error_code": 401,
        "description": "Unauthorized"
    }))]));
    let adapter = channel(api.clone());
    let store = store_with_account();
    let thread = ThreadId::for_account_peer(&account_ref(), CHAT_ID);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let error = runtime
        .block_on(async {
            send_text(&store, &adapter, &account_ref(), &thread, CHAT_ID, "hello").await
        })
        .expect_err("a revoked token must surface as an error");
    assert!(
        error.to_string().contains("Unauthorized"),
        "the provider's own words reach the caller: {error}"
    );

    // The row survives the failure with its attempt count and the provider's words, so nothing is
    // lost and the screen can show what happened.
    let rows = store.outbox_rows(10).unwrap();
    assert_eq!(rows.len(), 1);
    let row = rows[0].clone();
    assert!(!row.id.is_empty(), "the row has an id");
    let (state, attempts, last_error) = (row.state.clone(), row.attempts, row.last_error.clone());
    assert_eq!(attempts, 1, "the failed attempt is counted");
    assert_eq!(
        state, "failed",
        "a refused token is permanent, not queued forever"
    );
    assert!(last_error.unwrap().contains("Unauthorized"));

    // A drain leaves it alone rather than hammering the provider.
    let report = runtime
        .block_on(async { drain_pending(&store, &|_| Some(Arc::new(adapter.clone())), 10).await })
        .unwrap();
    assert_eq!(report.attempted(), 0, "a failed row is not attempted again");
    assert_eq!(
        api.posts().len(),
        1,
        "the provider saw one call, not a retry storm"
    );
    println!("revoked token: 1 provider call, row state failed, no retries");
}

#[test]
fn a_cut_connection_keeps_the_message_and_the_next_drain_sends_it() {
    let api = Arc::new(ScriptedBotApi::new(vec![Step::Unreachable]));
    let adapter = channel(api.clone());
    let store = store_with_account();
    let thread = ThreadId::for_account_peer(&account_ref(), CHAT_ID);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // The network is down when the person taps send.
    let error = runtime
        .block_on(async {
            send_text(
                &store,
                &adapter,
                &account_ref(),
                &thread,
                CHAT_ID,
                "queued while offline",
            )
            .await
        })
        .expect_err("a cut connection is an error");
    assert!(error.to_string().contains("connection reset"), "{error}");
    let id = store.pending_outbound(10).unwrap()[0].id.clone();
    assert_eq!(store.outbound_status(&id).unwrap().unwrap().0, "pending");
    assert_eq!(store.outbound_queue_len().unwrap(), 1);

    // The network comes back: the drain sends the same row, once.
    let adapter = channel(api.clone());
    let report = runtime
        .block_on(async { drain_pending(&store, &|_| Some(Arc::new(adapter.clone())), 10).await })
        .unwrap();
    assert_eq!(report.sent.len(), 1, "the queued message goes out");
    assert_eq!(report.failed.len(), 0);
    assert_eq!(store.outbound_status(&id).unwrap().unwrap().0, "sent");
    assert_eq!(store.outbound_queue_len().unwrap(), 0);
    assert_eq!(
        api.posts().len(),
        2,
        "one attempt while cut, one after recovery"
    );
    assert_eq!(api.posts()[1].1["text"], json!("queued while offline"));
    println!("cut connection: 2 provider calls, 1 row, sent after recovery");
}

#[test]
fn an_oversized_message_is_refused_before_it_is_queued_or_sent() {
    let api = Arc::new(ScriptedBotApi::healthy());
    let adapter = channel(api.clone());
    let store = store_with_account();
    let thread = ThreadId::for_account_peer(&account_ref(), CHAT_ID);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let too_long = "ا".repeat(5000);
    let error = runtime
        .block_on(async {
            send_text(
                &store,
                &adapter,
                &account_ref(),
                &thread,
                CHAT_ID,
                &too_long,
            )
            .await
        })
        .expect_err("Telegram takes 4096 characters, so 5000 must be refused here");
    assert!(error.to_string().contains("4096"), "{error}");
    assert_eq!(api.posts().len(), 0, "the provider is never called");
    assert_eq!(store.outbound_queue_len().unwrap(), 0, "nothing is queued");
    println!("oversized: refused locally, 0 provider calls, 0 queued rows");
}

#[test]
fn a_delayed_update_keeps_the_time_the_provider_gave_it() {
    let api = Arc::new(ScriptedBotApi::healthy());
    let adapter = channel(api.clone());
    let store = store_with_account();

    // Sent two hours ago, delivered now: the ordering must come from the provider's clock.
    let two_hours_ago = now_seconds() - 7200;
    let message = message_from(
        adapter
            .verify_webhook(&delivery(&update(102, two_hours_ago, "late")))
            .unwrap(),
    );
    assert_eq!(message.sent_at.timestamp(), two_hours_ago);
    assert!(store.apply_message(&message).unwrap());
    assert!(
        (Utc::now().timestamp() - message.sent_at.timestamp()) >= 7199,
        "the message is not restamped with the time it arrived"
    );
    println!("delayed update: stored with the provider time, 7200s behind arrival");
}

#[test]
fn a_message_that_keeps_failing_is_set_aside_at_the_attempt_cap() {
    let store = store_with_account();
    let thread = ThreadId::for_account_peer(&account_ref(), CHAT_ID);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // A transport that is always unreachable, so every attempt fails the same way.
    let api = Arc::new(ScriptedBotApi::new(vec![Step::Unreachable; 20]));
    let adapter = channel(api.clone());
    let error = runtime
        .block_on(async {
            send_text(
                &store,
                &adapter,
                &account_ref(),
                &thread,
                CHAT_ID,
                "never lands",
            )
            .await
        })
        .expect_err("the first attempt fails");
    assert!(error.to_string().contains("connection reset"));
    let id = store.pending_outbound(10).unwrap()[0].id.clone();

    let mut attempts = 1;
    while attempts < MAX_ATTEMPTS {
        runtime
            .block_on(async {
                drain_pending(&store, &|_| Some(Arc::new(adapter.clone())), 10).await
            })
            .unwrap();
        attempts += 1;
    }
    let (state, counted, last_error) = store.outbound_status(&id).unwrap().unwrap();
    assert_eq!(state, "failed", "it stops being pending at the cap");
    assert_eq!(counted, MAX_ATTEMPTS);
    assert!(last_error.is_some());

    // One more drain does not touch it, and the provider sees no further calls.
    let before = api.posts().len();
    let report = runtime
        .block_on(async { drain_pending(&store, &|_| Some(Arc::new(adapter.clone())), 10).await })
        .unwrap();
    assert_eq!(report.attempted(), 0);
    assert_eq!(api.posts().len(), before);
    println!(
        "attempt cap: {MAX_ATTEMPTS} attempts then set aside, provider calls stopped at {before}"
    );
}

#[test]
fn a_wrong_secret_token_is_refused_before_the_update_is_read() {
    let api = Arc::new(ScriptedBotApi::healthy());
    let adapter = channel(api.clone());

    let mut request = delivery(&update(103, now_seconds(), "spoofed"));
    request.headers.insert(
        "x-telegram-bot-api-secret-token".to_owned(),
        "not-the-secret".to_owned(),
    );
    let error = adapter
        .verify_webhook(&request)
        .expect_err("a wrong secret token must not be accepted");
    assert!(matches!(error, Error::SignatureMismatch), "{error}");
    println!("wrong secret: refused with SignatureMismatch");
}
