import re

# ---------- sample.rs: a reseed that a button can call ----------
p = '/workspace/unified-inbox/android/src/sample.rs'
s = open(p).read()

anchor = '''fn seed(store: &Store, vault: &mut Vault, dir: &Path) -> Result<(), Box<dyn std::error::Error>> {'''
assert anchor in s
reseed = '''/// Put the sample set back when the person asks for it.
///
/// `seed_if_needed` refuses any store that already carries the marker, which is right for a first
/// run and wrong for the button that says "load sample data": after the delete button the marker
/// is "0", and pressing load is the person asking for the data back. This ignores the marker for
/// that case and still refuses a store holding a real account, because that is someone's inbox.
pub fn reseed(store: &Store, vault: &mut Vault, dir: &Path) -> Result<bool, Box<dyn std::error::Error>> {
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

'''
s = s.replace(anchor, reseed + anchor, 1)

tests = '''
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
'''
s = s.rstrip('\n') + '\n' + tests
open(p, 'w').write(s)

# ---------- state.rs: the button calls reseed, and says how long it took ----------
q = '/workspace/unified-inbox/android/src/state.rs'
t = open(q).read()

old_load = '''    pub fn load_sample(&mut self) -> Result<(), AppError> {
        crate::sample::seed_if_needed(&self.store, &mut self.vault, &self.data_dir)
            .map_err(|error| AppError::Other(error.to_string()))?;
        self.reload()?;
        Ok(())
    }'''
new_load = '''    pub fn load_sample(&mut self) -> Result<(), AppError> {
        let started = std::time::Instant::now();
        crate::sample::reseed(&self.store, &mut self.vault, &self.data_dir)
            .map_err(|error| AppError::Other(error.to_string()))?;
        self.reload()?;
        // How long the load took, in the log: it is the number that decides whether this can stay
        // on the thread that draws, or has to move off it.
        eprintln!("sample: load took {} ms", started.elapsed().as_millis());
        Ok(())
    }'''
assert old_load in t
t = t.replace(old_load, new_load, 1)

old_head = '''        let in_other_folders = self
            .threads
            .iter()
            .filter(|thread| !thread.archived)
            .count();
'''
new_head = old_head + '''
        // The sample action is offered only when it can do something: nothing linked, and the
        // sample set not already on screen. It used to be offered in every empty state, including
        // the one the sample data itself produces, where pressing it could not change anything.
        let sample_action = if self.sessions.is_empty() && !self.sample_active() {
            if ar {
                "تحميل بيانات تجريبية".to_owned()
            } else {
                "Load sample data".to_owned()
            }
        } else {
            String::new()
        };
'''
assert old_head in t
t = t.replace(old_head, new_head, 1)

label = 'if ar { "تحميل بيانات تجريبية".to_owned() } else { "Load sample data".to_owned() }'
count = t.count(label)
assert count == 5, count
t = t.replace(label, 'sample_action.clone()')
open(q, 'w').write(t)
print('sample.rs and state.rs done')
