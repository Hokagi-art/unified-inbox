//! The app's own sealing path, run against a relay on this machine.
//!
//! This is the proof without an emulator: the app crate draws the account pair, publishes the public
//! half, pulls a message the relay sealed to it, opens it, and files it where the thread list reads
//! it. What it does not exercise is the Android packaging and the intent, which is why it is not a
//! substitute for a run on a device.
//!
//! It needs a relay, so it is ignored unless the harness sets the environment:
//!
//!   PROOF_RELAY_URL=http://127.0.0.1:8799 \
//!   PROOF_BOOTSTRAP_TOKEN=... PROOF_TELEGRAM_SECRET=... \
//!     cargo test --test sealed_flow -- --ignored --nocapture

use std::sync::{Arc, Mutex};
use std::time::Duration;

use unified_inbox_app::relay;
use unified_inbox_app::state::AppState;

/// The sentence the relay is asked to carry. It must never appear in the relay's own row.
const SENTENCE: &str = "the relay stored this and cannot read it";

#[test]
#[ignore = "needs a relay: set PROOF_RELAY_URL, PROOF_BOOTSTRAP_TOKEN and PROOF_TELEGRAM_SECRET"]
fn the_app_draws_a_pair_publishes_it_and_opens_what_the_relay_sealed() {
    let relay_url = std::env::var("PROOF_RELAY_URL").expect("PROOF_RELAY_URL");
    let bootstrap_token = std::env::var("PROOF_BOOTSTRAP_TOKEN").expect("PROOF_BOOTSTRAP_TOKEN");
    let telegram_secret = std::env::var("PROOF_TELEGRAM_SECRET").expect("PROOF_TELEGRAM_SECRET");

    let dir = std::env::temp_dir().join(format!("sealed-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a data directory");
    let state = Arc::new(Mutex::new(
        AppState::boot(&dir).expect("the app state boots"),
    ));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");

    runtime.block_on(async {
        // The same call the account form makes.
        let created = relay::create_account(
            state.clone(),
            relay_url.clone(),
            bootstrap_token,
            "telegram".to_owned(),
            "bot-1".to_owned(),
            "Proof account".to_owned(),
            "proof device".to_owned(),
        )
        .await
        .expect("the account is created");
        eprintln!("account: {created}");

        let account_id = {
            let state = state.lock().unwrap();
            state
                .sessions
                .values()
                .find(|session| session.record.relay_url == relay_url)
                .map(|session| session.record.account_id.clone())
                .expect("the new session is in the vault")
        };

        // The first sync is where the pair is drawn and the public half is published.
        relay::sync_account(state.clone(), account_id.clone())
            .await
            .expect("the first sync runs");

        {
            let state = state.lock().unwrap();
            let session = state.sessions.get(&account_id).expect("the session");
            assert!(
                session.pair.is_some(),
                "the device drew no account key pair"
            );
            assert!(
                session.record.public_key_published,
                "the device did not publish its public key"
            );
            eprintln!("the device holds the pair and has published the public half");
        }

        // A real signed webhook, posted the way the provider would.
        let body = format!(
            r#"{{"update_id":1,"message":{{"message_id":9001,"chat":{{"id":555,"type":"private","first_name":"Ahmed"}},"date":1766400000,"text":"{SENTENCE}"}}}}"#
        );
        let posted = std::process::Command::new("curl")
            .args([
                "-sS",
                "-X",
                "POST",
                &format!("{relay_url}/v1/webhooks/telegram"),
                "-H",
                "content-type: application/json",
                "-H",
                &format!("x-telegram-bot-api-secret-token: {telegram_secret}"),
                "-d",
                &body,
            ])
            .output()
            .expect("curl runs");
        let answer = String::from_utf8_lossy(&posted.stdout);
        eprintln!("webhook: {answer}");
        assert!(
            answer.contains("\"accepted\":1"),
            "the relay did not accept the message: {answer}"
        );

        // The second sync is the pull: the app reads the sealed envelope and opens it with the pair.
        let mut applied = 0;
        for _ in 0..10 {
            applied = relay::sync_account(state.clone(), account_id.clone())
                .await
                .expect("the second sync runs");
            if applied > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        assert!(applied > 0, "the app applied no events");

        // What the app now shows: the thread list carries the text, which only exists once the app
        // opened the sealed body.
        let state = state.lock().unwrap();
        let found = state
            .threads
            .iter()
            .any(|thread| thread.last_text.as_deref() == Some(SENTENCE));
        assert!(
            found,
            "the thread list does not carry the opened text: {:?}",
            state
                .threads
                .iter()
                .map(|thread| thread.last_text.clone())
                .collect::<Vec<_>>()
        );
        eprintln!("the app opened the sealed body and the thread list shows: {SENTENCE}");
    });
}
