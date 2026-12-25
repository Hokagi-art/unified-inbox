//! Two devices, one account, and the check that matters.
//!
//! The property is not "both devices show the message". It is: **a device that joined after the
//! account flipped to sealed storage opens a message the relay stored before it joined.** That can
//! only happen if the account's key pair travelled from the device that held it, through a blob the
//! relay cannot open, into the new device.
//!
//! It needs a relay, so it is ignored unless the harness sets the environment:
//!
//!   PROOF_RELAY_URL=http://127.0.0.1:8798 PROOF_BOOTSTRAP_TOKEN=... PROOF_TELEGRAM_SECRET=... \
//!     cargo test --test two_device_pairing -- --ignored --nocapture

use std::sync::Arc;

use unified_core::transport::{HttpTransport, ReqwestTransport};
use unified_core::{AccountId, SyncCursor};
use unified_crypto::pairing::{unwrap_pairing_blob, wrap_pairing_blob, PairingBlob, PairingSecret};
use unified_crypto::{unwrap_from_device_token, AccountKey, AccountKeyPair, DeviceKeyRing};
use unified_relay_client::{RelayClient, StoredEnvelope};

const SENTENCE: &str = "the relay stored this and cannot read it";

fn client(relay_url: &str) -> RelayClient {
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new());
    RelayClient::new(relay_url.to_owned(), transport).expect("a client")
}

/// Post a signed Telegram webhook carrying the sentence.
fn post_webhook(relay_url: &str, secret: &str) {
    let body = format!(
        r#"{{"update_id":1,"message":{{"message_id":9201,"chat":{{"id":555,"type":"private","first_name":"Ahmed"}},"date":1766400000,"text":"{SENTENCE}"}}}}"#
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
            &format!("x-telegram-bot-api-secret-token: {secret}"),
            "-d",
            &body,
        ])
        .output()
        .expect("curl runs");
    let answer = String::from_utf8_lossy(&posted.stdout);
    assert!(
        answer.contains("\"accepted\":1"),
        "the relay refused it: {answer}"
    );
    eprintln!("the relay stored the message: {answer}");
}

#[test]
#[ignore = "needs a relay: set PROOF_RELAY_URL, PROOF_BOOTSTRAP_TOKEN and PROOF_TELEGRAM_SECRET"]
fn a_device_that_joined_after_the_flip_opens_what_was_stored_before_it() {
    let relay_url = std::env::var("PROOF_RELAY_URL").expect("PROOF_RELAY_URL");
    let bootstrap_token = std::env::var("PROOF_BOOTSTRAP_TOKEN").expect("PROOF_BOOTSTRAP_TOKEN");
    let telegram_secret = std::env::var("PROOF_TELEGRAM_SECRET").expect("PROOF_TELEGRAM_SECRET");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");

    runtime.block_on(async {
        // ---- Device A: creates the account, draws the pair, publishes it, flips the account.
        let boot = client(&relay_url)
            .bootstrap_account(
                &bootstrap_token,
                "telegram",
                "bot-1",
                "Two device proof",
                "Device A",
                "android",
            )
            .await
            .expect("the account is created");
        let account = boot.account.id.clone();
        let device_a = client(&relay_url).with_device_token(boot.device_token.clone());

        let (account_key, key_version) = unwrap_from_device_token(
            &boot.device_token,
            account.as_str(),
            boot.device_id.as_str(),
            &boot.sealed_key,
        )
        .expect("device A holds the account key");
        let pair_a = AccountKeyPair::generate();
        let published = device_a
            .publish_public_key(&account, &pair_a.public_key_text())
            .await
            .expect("the public key is published");
        assert_eq!(published.seal_format, "sealed-v1", "the account flipped");
        eprintln!(
            "device A: account {} is {}",
            account.as_str(),
            published.seal_format
        );

        // ---- A message stored while device A is the only device.
        post_webhook(&relay_url, &telegram_secret);

        // ---- Device A mints a ticket: it draws the secret and wraps the key material itself.
        let pairing_id = uuid_like();
        let secret = PairingSecret::generate();
        let blob = PairingBlob {
            pair: AccountKeyPair::from_secret_bytes(*pair_a.secret_bytes()),
            account_key: AccountKey::from_slice(account_key.as_bytes()).expect("a key"),
            key_version,
        };
        let sealed_blob = wrap_pairing_blob(&secret, &pairing_id, &blob).expect("wrap");
        let ticket = device_a
            .create_pairing_with_blob(
                &account,
                300,
                &pairing_id,
                &secret,
                &serde_json::to_string(&sealed_blob).expect("json"),
            )
            .await
            .expect("the ticket is created");
        assert_eq!(ticket.pairing_id, pairing_id);
        assert_eq!(ticket.pairing_secret, secret.to_base64());
        assert!(
            ticket.code.is_empty(),
            "a client-minted ticket carries no code"
        );
        eprintln!(
            "device A: ticket {} minted with a secret only it and the QR know",
            pairing_id
        );

        // ---- Device B claims it with the secret from the QR, and gets the blob back.
        let claimed = client(&relay_url)
            .claim_pairing(&unified_relay_client::PairingClaim {
                pairing_id: ticket.pairing_id.clone(),
                pairing_secret: ticket.pairing_secret.clone(),
                code: None,
                device: unified_relay_client::DeviceRegistration {
                    label: "Device B".to_owned(),
                    platform: unified_core::sync::DevicePlatform::Android,
                },
            })
            .await
            .expect("device B claims the ticket");
        assert!(
            claimed.sealed_key.is_none(),
            "the relay must not have sealed anything for a client-minted ticket"
        );
        let blob_text = claimed.key_blob.clone().expect("the blob came back");
        let opened = unwrap_pairing_blob(
            &secret,
            &ticket.pairing_id,
            &serde_json::from_str(&blob_text).expect("the blob is an envelope"),
        )
        .expect("device B opens the blob");
        assert_eq!(
            opened.pair.secret_bytes(),
            pair_a.secret_bytes(),
            "the pair that arrived is not the account's pair"
        );
        eprintln!("device B: opened the blob and holds the account pair");

        // ---- The check that matters: B pulls a message stored before it existed and opens it.
        let device_b = client(&relay_url).with_device_token(claimed.device_token.clone());
        let keyring =
            DeviceKeyRing::with_active_version(opened.account_key.clone(), opened.key_version);
        let page = device_b
            .pull(
                &AccountId::new(account.as_str().to_owned()),
                &SyncCursor::initial(AccountId::new(account.as_str().to_owned())),
                50,
            )
            .await
            .expect("device B pulls");
        assert!(!page.messages.is_empty(), "device B pulled nothing");

        let mut found = None;
        for stored in &page.messages {
            assert!(
                matches!(stored.envelope, StoredEnvelope::Sealed(_)),
                "the stored message is not in the sealed shape"
            );
            let event = stored
                .open(&keyring, Some(&opened.pair))
                .expect("device B opens a message stored before it joined");
            if let unified_core::WebhookEvent::Message(message) = event {
                found = message.text.clone();
            }
        }
        assert_eq!(found.as_deref(), Some(SENTENCE));
        eprintln!("device B opened the message stored before it joined: {SENTENCE}");
    });
}

/// A UUID v4, drawn here so the device can wrap the blob to the id before the relay sees it.
fn uuid_like() -> String {
    let mut bytes = [0u8; 16];
    // The same OS source the app draws keys from, reached through the crypto crate's dependency.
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
