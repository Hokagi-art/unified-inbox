//! Sample data for a first run, so the app has something to show before a real account is linked.
//!
//! Three rules hold this together:
//!   - it runs once. A marker in the store's meta table decides that, and clearing the data writes
//!     the same marker as "0" so clearing is not undone on the next launch;
//!   - it never touches a store that already has an account, because that is someone's real inbox;
//!   - everything it creates is an ordinary account, conversation, folder and draft, so removing
//!     them is the same code path a person's own data would take, not a parallel world.
//!
//! The accounts it registers carry no credentials and point at an invalid relay, so nothing here
//! can send or receive. That is deliberate: sample data must not be able to become real traffic.

use chrono::{Duration, Utc};
use std::path::Path;

use unified_core::domain::ChannelId;
use unified_core::ids::AccountId;
use unified_core::{AccountRef, ConversationId, Message};
use unified_storage::{AccountRecord, DraftRecord, Store};

use crate::vault::{Credentials, SessionRecord, Vault};

/// The meta key that says whether this install has been through a first run.
pub const MARKER: &str = "sample.data";

/// Whether an account id belongs to the sample set.
///
/// Sample accounts point at a relay that does not exist and carry no provider token on purpose, so
/// anything outbound has to finish on the device instead of trying to reach a provider.
pub fn is_sample_account(id: &str) -> bool {
    id.starts_with("sample-")
}

/// The name the sample knowledge base carries in a draft's provenance. It is a token, so a screen
/// must never print it: `state::draft_card` turns it into words.
pub const MARKER_NAME: &str = "sample";

/// Seed the sample data when this is a fresh install. Returns whether anything was written.
pub fn seed_if_needed(
    store: &Store,
    vault: &mut Vault,
    dir: &Path,
) -> Result<bool, Box<dyn std::error::Error>> {
    // Any value at all, "1" or "0", means the decision was already made once.
    if store.meta(MARKER)?.is_some() {
        return Ok(false);
    }
    // A store with an account in it belongs to someone who has already linked a channel.
    if !store.accounts()?.is_empty() {
        return Ok(false);
    }
    seed(store, vault, dir)?;
    store.set_meta(MARKER, "1")?;
    Ok(true)
}

/// Put the sample set back when the person asks for it.
///
/// `seed_if_needed` refuses any store that already carries the marker, which is right for a first
/// run and wrong for the button that says "load sample data": after the delete button the marker
/// is "0", and pressing load is the person asking for the data back. This ignores the marker for
/// that case and still refuses a store holding a real account, because that is someone's inbox.
pub fn reseed(
    store: &Store,
    vault: &mut Vault,
    dir: &Path,
) -> Result<bool, Box<dyn std::error::Error>> {
    // Already on screen. Seeding again would write a second pair of folders and a second draft,
    // because those are created rather than upserted.
    if store.meta(MARKER)?.as_deref() == Some("1") {
        return Ok(false);
    }
    if !store.accounts()?.is_empty() {
        return Ok(false);
    }
    seed(store, vault, dir)?;
    store.set_meta(MARKER, "1")?;
    Ok(true)
}

fn seed(store: &Store, vault: &mut Vault, dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let accounts = [
        (
            "sample-wa",
            ChannelId::WhatsApp,
            "WhatsApp Business",
            "1090000001",
        ),
        ("sample-ms", ChannelId::Messenger, "Messenger", "1780000001"),
        ("sample-ig", ChannelId::Instagram, "Instagram", "1780000002"),
        ("sample-tt", ChannelId::TikTok, "TikTok", "1780000003"),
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
    let threads: [(&str, &str, &str, &str, i64, u32); 7] = [
        ("محمود عبد الرحمن", "sample-wa", "201000000001", "تمام، هبعتلك الملفات بكرة الصبح", 4, 2),
        ("Sara Kamel", "sample-ms", "201000000002", "Received, thank you. I will review it today.", 26, 0),
        ("شيماء فتحي", "sample-ig", "201000000003", "الرابط مش شغال عندي، ممكن تبعته تاني؟", 41, 1),
        ("Mostafa Adel", "sample-tt", "201000000004", "ok", 95, 0),
        ("Nour Hassan", "sample-wa", "201000000005", "The invoice for November is attached, with the delivery note and the signed receipt from the warehouse.", 190, 0),
        ("كريم سمير", "sample-ms", "201000000006", "أهلاً، أنا كريم من شركة النور، بخصوص العرض اللي بعتّه", 320, 0),
        ("Hala Ibrahim", "sample-ig", "201000000007", "story reply: thanks!", 640, 0),
    ];

    // The long one, so the list has something to scroll. A conversation that is two lines deep
    // cannot show whether the list scrolls, which is exactly what a first run needs to show.
    let long: [(&str, bool); 16] = [
        ("مساء الخير، عايز أعرف المقاسات المتاحة عندكم", false),
        ("متاح عندنا مقاس ٢ متر و٢.٢٠ و٢.٤٠", true),
        ("والتسليم بياخد قد إيه؟", false),
        ("من ٥ إلى ٧ أيام عمل", true),
        ("طيب والألوان؟", false),
        ("رمادي، بيج، وكحلي", true),
        ("الكحلي متاح دلوقتي؟", false),
        ("أيوة، آخر قطعة", true),
        ("والسعر؟", false),
        ("٤٧٠٠٠ جنيه شامل التركيب", true),
        ("التركيب كام يوم بعد التسليم؟", false),
        ("يوم واحد", true),
        ("طيب هبدأ بالمقاس ٢.٢٠ الكحلي", false),
        ("تمام، هجهز الأوردر وأبعتلك التأكيد", true),
        ("شكراً، مستني التأكيد", false),
        ("هوصللك خلال ساعة", true),
    ];

    for (index, (name, account_id, peer, text, minutes_ago, unread)) in threads.iter().enumerate() {
        let account = accounts
            .iter()
            .find(|(id, _, _, _)| id == account_id)
            .map(|(id, channel, _, external)| {
                AccountRef::new(*channel, AccountId::new(*id), external.to_owned())
            })
            .ok_or("unknown account in the sample set")?;

        if index == 0 {
            // Oldest first, so the times read downwards the way a conversation does.
            for (position, (body, outbound)) in long.iter().enumerate() {
                let at = Utc::now()
                    - Duration::minutes(*minutes_ago)
                    - Duration::minutes(((long.len() - position) as i64) * 3);
                let message = if *outbound {
                    Message::outbound(
                        account.clone(),
                        ConversationId::new((*peer).to_owned()),
                        (*peer).to_owned(),
                    )
                    .with_text((*body).to_owned())
                    .with_provider_id(format!("{account_id}-{peer}-out-{position}"))
                    .at(at)
                } else {
                    Message::inbound(
                        account.clone(),
                        ConversationId::new((*peer).to_owned()),
                        (*peer).to_owned(),
                    )
                    .with_text((*body).to_owned())
                    .with_provider_id(format!("{account_id}-{peer}-in-{position}"))
                    .with_peer_name((*name).to_owned())
                    .at(at)
                };
                store.apply_message(&message)?;
            }
            continue;
        }

        // One message per unread: the store counts an inbound message as unread until the thread is
        // opened, so three unread means three deliveries.
        let total = (*unread).max(1);
        for position in 0..total {
            let at = Utc::now() - Duration::minutes(*minutes_ago)
                + Duration::seconds(position as i64 * 30);
            let body = if position + 1 == total {
                (*text).to_owned()
            } else {
                [
                    "مساء الخير، عايز أعرف المقاسات المتاحة",
                    "تمام، وفي ألوان تانية؟",
                    "وهل فيه توصيل؟",
                ][(position % 3) as usize]
                    .to_owned()
            };
            let message = Message::inbound(
                account.clone(),
                ConversationId::new((*peer).to_owned()),
                (*peer).to_owned(),
            )
            .with_text(body)
            .with_provider_id(format!("{account_id}-{peer}-{position}"))
            .with_peer_name((*name).to_owned())
            .at(at);
            store.apply_message(&message)?;
        }
    }

    // Two folders, so the strip has more than the fixed views.
    let work = store.create_folder("العمل")?;
    let clients = store.create_folder("عملاء")?;
    for (index, (_, account_id, peer, _, _, _)) in threads.iter().enumerate() {
        let account = accounts
            .iter()
            .find(|(id, _, _, _)| id == account_id)
            .map(|(id, channel, _, external)| {
                AccountRef::new(*channel, AccountId::new(*id), external.to_owned())
            })
            .ok_or("unknown account in the sample set")?;
        let thread = unified_core::ThreadId::for_account_peer(&account, peer);
        match index {
            0 | 1 | 4 => store.assign_thread(&work, &thread)?,
            2 | 5 => store.assign_thread(&clients, &thread)?,
            _ => {}
        }
    }

    // Sessions, so the account sheet shows four linked channels instead of an empty list. The
    // tokens are placeholders and the relay address is invalid on purpose: these accounts cannot
    // reach anything.
    for (index, (id, channel, name, external)) in accounts.iter().enumerate() {
        let account_key = unified_crypto::AccountKey::generate();
        let device_token = format!("sample-device-token-{index}");
        let device_id = format!("sample-device-{index}");
        // Sealed by the vault, not by a relay token: sample accounts never reach a relay, and a
        // token-wrapped key here would be a record the vault refuses to open.
        let sealed = vault.seal_session_key(id, &account_key, 1)?;
        vault.put_session(SessionRecord {
            account_id: (*id).to_owned(),
            relay_url: "https://relay.invalid".to_owned(),
            device_token,
            device_id,
            key_version: 1,
            sealed_key: sealed,
            key_wrap: crate::vault::KEY_WRAP_VAULT.to_owned(),
            // A sample account has no relay, so it never draws a pair and never publishes one.
            sealed_account_pair: None,
            public_key_published: false,
            webhook_registered: false,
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

    // One draft waiting for approval, so the card is visible on a first run without a model.
    if let Some(first) = store.threads(None)?.first() {
        let now = Utc::now();
        store.save_draft(&DraftRecord {
            id: format!("sample-draft-{}", first.id.as_str()),
            account_id: first.account.account_id.as_str().to_owned(),
            reply_to_seq: 1,
            thread_id: first.id.as_str().to_owned(),
            status: "pending_approval".to_owned(),
            reply_kind: "text".to_owned(),
            body: "أهلاً يا فندم، المقاس ٢.٢٠ متاح بـ٤٧٠٠٠ جنيه شامل التركيب، والتسليم من ٥ إلى ٧ أيام. تحب أحجزلك؟"
                .to_owned(),
            model_id: "sample".to_owned(),
            model_sha256: "0".repeat(64),
            vision_model: String::new(),
            prompt_version: "draft-v1".to_owned(),
            kb_version: "sample".to_owned(),
            used_rows: "K-100 · كنبة ثلاثية".to_owned(),
            generated_at: now.to_rfc3339(),
            expires_at: (now + Duration::minutes(15)).to_rfc3339(),
        })?;
    }

    let _ = dir;
    Ok(())
}

/// Remove everything the sample seed created, and record that it must not come back.
pub fn clear(store: &Store, vault: &mut Vault) -> Result<usize, Box<dyn std::error::Error>> {
    let mut removed = 0;
    for account in store.accounts()? {
        // The account's conversations and messages go with it.
        removed += store.remove_account(&account.id)?;
        vault.remove_session(account.id.as_str());
    }
    for folder in store.folders()? {
        let _ = store.delete_folder(&folder.id);
    }
    vault.save()?;
    // "0" rather than deleting the key: the key's presence is what stops the seed running again.
    store.set_meta(MARKER, "0")?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::KeyGuard;

    /// A guard that really transforms the key, so a test exercises the sealed path.
    #[derive(Debug, Default)]
    struct XorGuard;

    const TAG: &[u8] = b"wrapped:";

    impl KeyGuard for XorGuard {
        fn wrap(&self, key: &[u8]) -> unified_core::Result<Vec<u8>> {
            let mut blob = TAG.to_vec();
            blob.extend(key.iter().map(|byte| byte ^ 0x5a));
            Ok(blob)
        }

        fn unwrap(&self, blob: &[u8]) -> unified_core::Result<Vec<u8>> {
            let body = blob
                .strip_prefix(TAG)
                .ok_or_else(|| unified_core::Error::Storage("not a wrapped key".to_owned()))?;
            Ok(body.iter().map(|byte| byte ^ 0x5a).collect())
        }

        fn describe(&self) -> String {
            "a test guard".to_owned()
        }
    }

    fn fresh(name: &str) -> (std::path::PathBuf, Store, Vault) {
        let dir = std::env::temp_dir().join(format!("unified-inbox-sample-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = Store::open(dir.join("store.sqlite")).expect("store");
        let vault = Vault::open_with(&dir, &XorGuard).expect("vault");
        (dir, store, vault)
    }

    #[test]
    fn the_load_button_puts_the_sample_set_back_after_the_delete_button() {
        let (dir, store, mut vault) = fresh("reseed");
        assert!(seed_if_needed(&store, &mut vault, &dir).expect("first run seeds"));
        let seeded = store.threads(None).expect("threads").len();
        assert_eq!(seeded, 7, "the sample set is seven conversations");
        // Pressing load while the sample set is already there must not double it.
        assert!(!reseed(&store, &mut vault, &dir).expect("second load writes nothing"));
        assert_eq!(store.threads(None).expect("threads").len(), seeded);
        assert_eq!(store.folders().expect("folders").len(), 2);

        clear(&store, &mut vault).expect("clear");
        assert!(store.threads(None).expect("threads").is_empty());
        assert!(!seed_if_needed(&store, &mut vault, &dir).expect("first run seed stays spent"));
        // And the button that exists for this case has to bring it back.
        assert!(reseed(&store, &mut vault, &dir).expect("load after clear"));
        assert_eq!(store.threads(None).expect("threads").len(), seeded);
    }

    #[test]
    fn the_load_button_leaves_a_real_inbox_alone() {
        let (dir, store, mut vault) = fresh("reseed-real");
        store.set_meta(MARKER, "0").expect("marker");
        store
            .register_account(&AccountRecord {
                id: AccountId::new("real-1"),
                channel: ChannelId::WhatsApp,
                external_id: "1090000009".to_owned(),
                display_name: "Real".to_owned(),
                key_version: 1,
                created_at: Utc::now(),
            })
            .expect("account");
        assert!(!reseed(&store, &mut vault, &dir).expect("refused"));
        assert!(store.threads(None).expect("threads").is_empty());
        assert!(store.folders().expect("folders").is_empty());
    }
}
