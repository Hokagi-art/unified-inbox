//! WhatsApp, end to end, on this machine.
//!
//! Every case runs the code the phone runs: the real WhatsApp adapter, the real store, the real
//! send path from `unified-service`. What stands in for graph.facebook.com is a scripted transport
//! that answers the way the Graph API does, including refusing a bad token. The webhook payloads
//! are the crate's own fixtures, signed the way Meta signs them.
//!
//! What this does NOT prove: that a real phone number, a real access token and a real Meta app
//! secret work together. That needs his credentials and a real delivery, and until those exist the
//! channel is built, not proven.
//!
//! Run with `cargo test -p unified-service --test whatsapp_e2e -- --nocapture`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

use unified_channel_whatsapp::{WhatsAppChannel, WhatsAppConfig, GRAPH_API_BASE, GRAPH_API_VERSION};
use unified_core::channel::{Channel, WebhookEvent, WebhookOutcome, WebhookRequest};
use unified_core::ids::AccountId;
use unified_core::transport::HttpTransport;
use unified_core::{AccountRef, ChannelId, Error, Message, ThreadId};
use unified_service::{drain_pending, send_text};
use unified_storage::{AccountRecord, Store};

const PHONE_NUMBER_ID: &str = "123456123456";
const ACCESS_TOKEN: &str = "EAAG-test-access-token";
const APP_SECRET: &str = "test-app-secret";
const VERIFY_TOKEN: &str = "test-verify-token";
const WA_ID: &str = "201000000000";

const INBOUND: &str =
    include_str!("../../channels/whatsapp/tests/fixtures/whatsapp_text.json");
const STATUS: &str =
    include_str!("../../channels/whatsapp/tests/fixtures/whatsapp_status.json");

// -------------------------------------------------------------------------------------------
// The stand-in for graph.facebook.com.

#[derive(Debug, Clone)]
enum Step {
    Json(Value),
    Unreachable,
}

#[derive(Debug)]
struct ScriptedGraph {
    steps: Mutex<VecDeque<Step>>,
    posts: Mutex<Vec<(String, Option<String>, Value)>>,
}

impl ScriptedGraph {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            posts: Mutex::new(Vec::new()),
        }
    }

    fn healthy() -> Self {
        Self::new(Vec::new())
    }

    fn posts(&self) -> Vec<(String, Option<String>, Value)> {
        self.posts.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpTransport for ScriptedGraph {
    async fn post_json(
        &self,
        url: &str,
        bearer: Option<&str>,
        body: &Value,
    ) -> unified_core::Result<Value> {
        self.posts
            .lock()
            .unwrap()
            .push((url.to_owned(), bearer.map(str::to_owned), body.clone()));
        match self.steps.lock().unwrap().pop_front() {
            Some(Step::Unreachable) => Err(Error::Transport("connection reset by peer".to_owned())),
            Some(Step::Json(value)) => {
                // The Graph API reports a refusal in the body with a 4xx status; the transport
                // turns that into an error carrying the provider's own words.
                if let Some(error) = value.get("error") {
                    let message = error
                        .get("message")
                        .and_then(|value| value.as_str())
                        .unwrap_or("the Graph API refused the request");
                    return Err(Error::Auth(message.to_owned()));
                }
                Ok(value)
            }
            None => Ok(json!({ "messages": [{ "id": "wamid.OUT1" }] })),
        }
    }

    async fn get_json(&self, _url: &str, _bearer: Option<&str>) -> unified_core::Result<Value> {
        Ok(json!({}))
    }
}

// -------------------------------------------------------------------------------------------
// Fixtures.

fn account_ref() -> AccountRef {
    AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), PHONE_NUMBER_ID)
}

fn store_with_account() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .register_account(&AccountRecord {
            id: AccountId::new("acc"),
            channel: ChannelId::WhatsApp,
            external_id: PHONE_NUMBER_ID.to_owned(),
            display_name: "WhatsApp".to_owned(),
            key_version: 1,
            created_at: Utc.with_ymd_and_hms(2026, 12, 27, 1, 0, 0).unwrap(),
        })
        .unwrap();
    store
}

fn channel(api: Arc<ScriptedGraph>) -> WhatsAppChannel {
    WhatsAppChannel::single(
        account_ref(),
        WhatsAppConfig::new(PHONE_NUMBER_ID, ACCESS_TOKEN, APP_SECRET, VERIFY_TOKEN),
        api,
    )
}

/// The header Meta sends: sha256= plus the hex HMAC of the body under the app secret.
fn signature(body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(APP_SECRET.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let hex: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256={hex}")
}

fn delivery(body: &str, signature: &str) -> WebhookRequest {
    let mut request = WebhookRequest::new("POST", "/v1/webhooks/whatsapp");
    request.body = body.as_bytes().to_vec();
    request
        .with_header("x-hub-signature-256", signature)
        .with_header("content-type", "application/json")
        .with_header("x-forwarded-proto", "https")
}

fn events(outcome: WebhookOutcome) -> Vec<WebhookEvent> {
    match outcome {
        WebhookOutcome::Events(events) => events,
        other => panic!("expected events, got {other:?}"),
    }
}

fn message_from(events: &[WebhookEvent]) -> Message {
    events
        .iter()
        .find_map(|event| match event {
            WebhookEvent::Message(message) => Some(message.clone()),
            _ => None,
        })
        .expect("a message event")
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// -------------------------------------------------------------------------------------------
// The cases.

#[test]
fn an_inbound_whatsapp_message_becomes_a_thread_and_the_reply_reaches_the_graph_api() {
    let api = Arc::new(ScriptedGraph::healthy());
    let adapter = channel(api.clone());
    let store = store_with_account();

    // 1. Meta delivers the fixture, signed the way Meta signs it.
    let outcome = adapter
        .verify_webhook(&delivery(INBOUND, &signature(INBOUND)))
        .expect("a correctly signed delivery is accepted");
    let message = message_from(&events(outcome));
    assert_eq!(message.text.as_deref(), Some("hello from the fixture"));
    assert_eq!(message.conversation_id.as_str(), WA_ID);
    assert_eq!(
        message.peer_name.as_deref(),
        Some("Ahmed"),
        "the contact's own name comes from the payload, which is what the inbox shows"
    );

    // 2. It is stored once, and the thread it lands in is the one the app opens.
    assert!(store.apply_message(&message).unwrap());
    assert!(!store.apply_message(&message).unwrap());
    let thread = ThreadId::for_account_peer(&account_ref(), WA_ID);
    let stored = store.thread_messages(&thread, 10).unwrap();
    assert_eq!(stored.len(), 1, "one row in the conversation");
    assert_eq!(store.threads(None).unwrap().len(), 1, "one thread");

    // 3. The reply goes out through the same adapter the phone uses.
    let sent = runtime()
        .block_on(async {
            send_text(
                &store,
                &adapter,
                &account_ref(),
                &thread,
                WA_ID,
                "reply from the app",
            )
            .await
        })
        .expect("the Graph API accepts the reply");

    let posts = api.posts();
    assert_eq!(posts.len(), 1, "exactly one provider call");
    assert_eq!(
        posts[0].0,
        format!("{GRAPH_API_BASE}/{GRAPH_API_VERSION}/{PHONE_NUMBER_ID}/messages"),
        "the send goes to this number's message endpoint"
    );
    assert_eq!(
        posts[0].1.as_deref(),
        Some(ACCESS_TOKEN),
        "the call carries the account's own token, not a relay secret"
    );
    assert_eq!(posts[0].2["messaging_product"], json!("whatsapp"));
    assert_eq!(posts[0].2["to"], json!(WA_ID));
    assert_eq!(posts[0].2["type"], json!("text"));
    assert_eq!(posts[0].2["text"]["body"], json!("reply from the app"));
    assert_eq!(sent.receipt.provider_message_id, "wamid.OUT1");
    assert_eq!(
        store.outbound_status(&sent.outbox_id).unwrap().unwrap().0,
        "sent"
    );
    println!(
        "inbound -> thread {} -> reply {} accepted, outbox sent",
        thread.as_str(),
        sent.receipt.provider_message_id
    );
}

#[test]
fn a_delivery_meta_did_not_sign_is_refused() {
    let api = Arc::new(ScriptedGraph::healthy());
    let adapter = channel(api);
    let store = store_with_account();

    let error = adapter
        .verify_webhook(&delivery(INBOUND, "sha256=deadbeef"))
        .expect_err("an unsigned or wrongly signed delivery must not become a message");
    assert!(
        matches!(error, Error::SignatureMismatch),
        "the refusal is a signature mismatch, not a parse failure: {error:?}"
    );
    assert_eq!(store.threads(None).unwrap().len(), 0, "nothing was stored");

    // The body cannot be edited in flight either: a valid signature over different bytes is a
    // different signature.
    let tampered = INBOUND.replace("hello from the fixture", "hello from someone else");
    let error = adapter
        .verify_webhook(&delivery(&tampered, &signature(INBOUND)))
        .expect_err("a body that changed after signing is refused");
    assert!(matches!(error, Error::SignatureMismatch));
    println!("unsigned and tampered deliveries: both refused, nothing stored");
}

#[test]
fn the_subscribe_handshake_answers_with_the_challenge_and_nothing_else() {
    let api = Arc::new(ScriptedGraph::healthy());
    let adapter = channel(api);

    let mut good = WebhookRequest::new("GET", "/v1/webhooks/whatsapp");
    good = good.with_header("x-forwarded-proto", "https");
    good.query.insert("hub.mode".to_owned(), "subscribe".to_owned());
    good.query
        .insert("hub.verify_token".to_owned(), VERIFY_TOKEN.to_owned());
    good.query
        .insert("hub.challenge".to_owned(), "1158201444".to_owned());
    match adapter
        .verify_webhook(&good)
        .expect("the handshake is accepted")
    {
        WebhookOutcome::Challenge(challenge) => assert_eq!(challenge, "1158201444"),
        other => panic!("expected the challenge back, got {other:?}"),
    }

    let mut wrong = WebhookRequest::new("GET", "/v1/webhooks/whatsapp");
    wrong = wrong.with_header("x-forwarded-proto", "https");
    wrong
        .query
        .insert("hub.mode".to_owned(), "subscribe".to_owned());
    wrong
        .query
        .insert("hub.verify_token".to_owned(), "not-the-token".to_owned());
    wrong
        .query
        .insert("hub.challenge".to_owned(), "1158201444".to_owned());
    let error = adapter
        .verify_webhook(&wrong)
        .expect_err("a wrong verify token is refused");
    assert!(matches!(error, Error::SignatureMismatch));
    println!("handshake: right token answered with the challenge, wrong token refused");
}

#[test]
fn a_refused_token_is_reported_and_the_message_is_not_retried_forever() {
    let api = Arc::new(ScriptedGraph::new(vec![Step::Json(json!({
        "error": {
            "message": "Invalid OAuth access token - Cannot parse access token",
            "type": "OAuthException",
            "code": 190
        }
    }))]));
    let adapter = channel(api.clone());
    let store = store_with_account();
    let thread = ThreadId::for_account_peer(&account_ref(), WA_ID);

    let error = runtime()
        .block_on(async {
            send_text(&store, &adapter, &account_ref(), &thread, WA_ID, "hello").await
        })
        .expect_err("a refused token must surface as an error");
    assert!(
        error.to_string().contains("Invalid OAuth access token"),
        "the provider's own words reach the caller: {error}"
    );

    let rows = store.outbox_rows(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "failed", "a bad token is permanent");
    assert!(rows[0]
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("Invalid OAuth access token"));

    let report = runtime()
        .block_on(async { drain_pending(&store, &|_| Some(Arc::new(adapter.clone())), 10).await })
        .unwrap();
    assert_eq!(report.attempted(), 0, "a failed row is not attempted again");
    assert_eq!(api.posts().len(), 1, "one call, not a retry storm");
    println!("refused token: 1 call, row failed with the provider's words, no retries");
}

#[test]
fn a_delivery_status_from_meta_marks_the_sent_message_delivered() {
    let api = Arc::new(ScriptedGraph::healthy());
    let adapter = channel(api);
    let store = store_with_account();

    // The reply the app sent, stored with the provider's id.
    let thread = ThreadId::for_account_peer(&account_ref(), WA_ID);
    let sent = runtime()
        .block_on(async {
            send_text(&store, &adapter, &account_ref(), &thread, WA_ID, "reply").await
        })
        .expect("the reply goes out");
    let message = Message::outbound(
        account_ref(),
        unified_core::ConversationId::new(WA_ID),
        WA_ID,
    )
    .with_provider_id(sent.receipt.provider_message_id.clone())
    .with_text("reply")
    .with_status(unified_core::DeliveryStatus::Sent)
    .at(Utc::now());
    store.apply_message(&message).unwrap();

    // Meta reports the delivery later, in a second webhook.
    let outcome = adapter
        .verify_webhook(&delivery(STATUS, &signature(STATUS)))
        .expect("a signed status delivery is accepted");
    let mut changed = 0;
    for event in events(outcome) {
        if let WebhookEvent::Status(update) = event {
            if store.apply_status(&update).unwrap() {
                changed += 1;
            }
        }
    }
    assert_eq!(changed, 1, "one status row updated the message");
    let stored = store.thread_messages(&thread, 10).unwrap();
    let row = stored
        .iter()
        .find(|row| row.provider_id == "wamid.OUT1")
        .expect("the sent message is in the thread");
    assert_eq!(
        row.status,
        Some(unified_core::DeliveryStatus::Delivered),
        "the row the app draws now says delivered"
    );
    println!("status webhook: wamid.OUT1 moved from sent to delivered");
}
