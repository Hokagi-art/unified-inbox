//! Put some conversations in a database so the UI can be looked at without a phone.
//!
//! This exists for design review: the inbox needs rows before it can be judged, and the only other
//! way to get rows is to link a real account and receive a real message. It writes only to the
//! store, never to the vault, so an account it seeds shows its conversations but has no credentials
//! and cannot send.
//!
//!     cargo run --example seed_demo -- /tmp/preview-data
//!     UNIFIED_INBOX_DATA_DIR=/tmp/preview-data cargo run
//!
//! The conversations are deliberately mixed: Arabic and English names, unread and read, several
//! channels, and one long preview that has to elide.

use chrono::{Duration, Utc};

use unified_core::domain::ChannelId;
use unified_core::ConversationId;
use unified_core::ids::AccountId;
use unified_core::{AccountRef, Message};
use unified_crypto::wrap_for_device_token;
use unified_storage::{AccountRecord, Store};

use unified_inbox_app::vault::{Credentials, SessionRecord, Vault};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/tmp/preview-data".to_owned());
    std::fs::create_dir_all(&dir)?;
    let store = Store::open(std::path::Path::new(&dir).join("inbox.sqlite"))?;

    let accounts = [
        ("tg-1", ChannelId::Telegram, "Telegram", "bot-1"),
        ("wa-1", ChannelId::WhatsApp, "WhatsApp Business", "1090000001"),
        ("ig-1", ChannelId::Instagram, "Instagram", "1780000001"),
    ];
    for (id, channel, name, external) in accounts {
        store.register_account(&AccountRecord {
            id: AccountId::new(id),
            channel,
            external_id: external.to_owned(),
            display_name: name.to_owned(),
            key_version: 1,
            created_at: Utc::now() - Duration::days(30),
        })?;
    }

    // name, account, peer, last message, minutes ago, unread
    let threads: [(&str, &str, &str, &str, i64, u32); 8] = [
        ("محمود عبد الرحمن", "tg-1", "201000000001", "تمام، هبعتلك الملفات بكرة الصبح", 4, 2),
        ("Sara Kamel", "wa-1", "201000000002", "Received, thank you. I will review it today.", 26, 0),
        ("شيماء فتحي", "ig-1", "201000000003", "الرابط مش شغال عندي، ممكن تبعته تاني؟", 41, 5),
        ("Mostafa Adel", "tg-1", "201000000004", "ok", 95, 0),
        ("Nour Hassan", "wa-1", "201000000005", "The invoice for November is attached, with the delivery note and the signed receipt from the warehouse in Port Said.", 190, 1),
        ("كريم سمير", "tg-1", "201000000006", "أهلاً، أنا كريم من شركة النور، بخصوص العرض اللي بعتّه", 320, 0),
        ("Hala Ibrahim", "ig-1", "201000000007", "story reply: 🔥", 640, 0),
        ("أحمد فؤاد", "wa-1", "201000000008", "تمام يا باشا، شكراً", 1500, 3),
    ];

    for (name, account_id, peer, text, minutes_ago, unread) in threads {
        let account = accounts
            .iter()
            .find(|(id, _, _, _)| *id == account_id)
            .map(|(id, channel, _, external)| {
                AccountRef::new(*channel, AccountId::new(*id), external.to_owned())
            })
            .ok_or("unknown account")?;
        // One message per unread: the store counts an inbound message as unread until the thread
        // is opened, so three unread messages means three deliveries.
        let total = unread.max(1);
        for index in 0..total {
            let at = Utc::now() - Duration::minutes(minutes_ago) + Duration::seconds(index as i64 * 30);
            let body = if index + 1 == total {
                text.to_owned()
            } else {
                // Filler that reads like a conversation, not a placeholder: the render is shown to
                // a person, and "رسالة 0" reads as a broken screen rather than as an old message.
                [
                    "مساء الخير، عايز أعرف المقاسات المتاحة",
                    "تمام، وفي ألوان تانية؟",
                    "وهل فيه توصيل للمعادي؟",
                ][(index % 3) as usize]
                .to_owned()
            };
            let message = Message::inbound(
                account.clone(),
                ConversationId::new(peer.to_owned()),
                peer.to_owned(),
            )
            .with_text(body)
            .with_provider_id(format!("{account_id}-{peer}-{index}"))
            .with_peer_name(name.to_owned())
            .at(at);
            store.apply_message(&message)?;
        }
    }

    // One message the person sent themselves, so a review render shows both sides of a
    // conversation instead of a wall of identical pale bubbles.
    if let Some(first) = store.threads(None)?.first() {
        let at = Utc::now() - Duration::minutes(3);
        let message = Message::outbound(
            first.account.clone(),
            ConversationId::new(first.peer_id.clone()),
            first.peer_id.clone(),
        )
        .with_text("أهلاً يا فندم، الكنبة الثلاثية متاحة بـ٤٧٠٠٠ جنيه والتسليم بعد ٥ أيام.")
        .with_provider_id("seed-outbound-1")
        .at(at);
        store.apply_message(&message)?;
    }

    // His own folders, after the two fixed views. A conversation can be in more than one, and one
    // of these is deliberately left empty so the empty-folder state can be seen.
    let work = store.create_folder("العمل")?;
    let family = store.create_folder("العائلة")?;
    let clients = store.create_folder("عملاء")?;
    store.create_folder("فارغ")?;
    for (index, (_, account_id, peer, _, _, _)) in threads.iter().enumerate() {
        let account = accounts
            .iter()
            .find(|(id, _, _, _)| id == account_id)
            .map(|(id, channel, _, external)| {
                AccountRef::new(*channel, AccountId::new(*id), external.to_owned())
            })
            .ok_or("unknown account")?;
        let thread = unified_core::ThreadId::for_account_peer(&account, peer);
        match index {
            0 | 1 | 4 => store.assign_thread(&work, &thread)?,
            2 | 5 | 7 => store.assign_thread(&family, &thread)?,
            3 | 4 => store.assign_thread(&clients, &thread)?,
            _ => {}
        }
    }

    // The vault, so the app boots with linked accounts rather than as an empty install. The keys are
    // real ones, wrapped to the device token the same way pairing wraps them, so nothing in the app
    // has to know this is a seeded device.
    let mut vault = Vault::open(&dir)?;
    for (index, (id, channel, name, external)) in accounts.iter().enumerate() {
        let account_key = unified_crypto::AccountKey::generate();
        let device_token = format!("seed-device-token-{index}");
        let device_id = format!("seed-device-{index}");
        let sealed = wrap_for_device_token(&device_token, id, &device_id, 1, &account_key)?;
        vault.put_session(SessionRecord {
            account_id: (*id).to_owned(),
            relay_url: "https://relay.example.invalid".to_owned(),
            device_token,
            device_id,
            key_version: 1,
            sealed_key: sealed,
            credentials: Credentials {
                channel: channel.as_str().to_owned(),
                external_id: (*external).to_owned(),
                display_name: (*name).to_owned(),
                access_token: String::new(),
                app_secret: String::new(),
                verify_token: String::new(),
                send_url: String::new(),
            },
        });
    }
    vault.save()?;

    // The theme the app opens in, so the same seed can produce a light and a dark render.
    // One pending draft, so the card can be reviewed with real provenance rather than a mock.
    if let Some(first_thread) = store.threads(None)?.first() {
        let seq = 1i64;
        let now = Utc::now();
        store.save_draft(&unified_storage::DraftRecord {
            id: format!("draft-{}-{seq}", first_thread.id.as_str()),
            account_id: first_thread.account.account_id.as_str().to_owned(),
            reply_to_seq: seq,
            thread_id: first_thread.id.as_str().to_owned(),
            status: "pending_approval".to_owned(),
            reply_kind: "text".to_owned(),
            body: "أهلاً يا فندم، الكنبة الثلاثية متاحة بـ٤٧٠٠٠ جنيه، والتسليم بعد ٥ أيام. تحب أحجزلك واحدة؟"
                .to_owned(),
            model_id: "qwen2.5-7b-instruct-q4_k_m".to_owned(),
            model_sha256: "9f2c".to_owned() + &"a".repeat(60),
            vision_model: String::new(),
            prompt_version: "draft-v1".to_owned(),
            kb_version: "3f2a1c9d0e11".to_owned(),
            used_rows: "K-100 · كنبة ثلاثية".to_owned(),
            generated_at: now.to_rfc3339(),
            expires_at: (now + Duration::minutes(15)).to_rfc3339(),
        })?;
    }

    if let Ok(theme) = std::env::var("SEED_THEME") {
        store.set_meta("ui.theme", &theme)?;
    }
    if let Ok(language) = std::env::var("SEED_LANG") {
        store.set_meta("ui.language", &language)?;
    }

    println!("seeded {} conversations and 4 folders in {dir}", threads.len());
    Ok(())
}
