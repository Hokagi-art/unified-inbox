//! The bytes of a photo or a file, fetched once and kept on disk.
//!
//! A message carries an attachment's id, not its bytes: the provider keeps the file and the app has
//! to ask for it. This module does that ask, once per file, and keeps the result next to the
//! database so the conversation draws from the disk on every later view instead of downloading the
//! same picture again.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::outbound::adapter_for;
use crate::state::AppState;

/// The largest file this will fetch. A photo from a phone is a few megabytes; anything far beyond
/// that is a video or a document, which the label stands in for until there is a viewer for it.
pub const MAX_MEDIA_BYTES: u64 = 8 * 1024 * 1024;

/// How many files one pass fetches, so a conversation full of photos does not become a stampede.
const PER_PASS: usize = 3;

/// The name stem one attachment's bytes are cached under: a hash of the provider's file id, so the
/// same file is one file however many times it is seen and an id containing a slash cannot escape
/// the directory.
fn cache_stem(provider_id: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    provider_id.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The extension that matches the bytes themselves.
///
/// A Telegram photo arrives without a MIME type, so the name cannot come from what the provider
/// said - and a file called `.bin` is a file the image loader refuses, which is how a fetched photo
/// stayed a label on his phone. The first bytes say what the file is.
pub fn sniff_extension(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else {
        "bin"
    }
}

/// Every extension a cached file could carry. The old build wrote `.bin` for photos, so a file
/// already on the phone is still found and repaired rather than downloaded again.
const CACHED_EXTENSIONS: [&str; 6] = ["jpg", "png", "webp", "gif", "heic", "bin"];

/// Where this attachment's bytes already are, if they are here at all.
pub fn cached_file(dir: &Path, provider_id: &str) -> Option<PathBuf> {
    let stem = cache_stem(provider_id);
    CACHED_EXTENSIONS
        .iter()
        .map(|extension| dir.join(format!("{stem}.{extension}")))
        .find(|path| path.exists())
}

/// Where the bytes just downloaded should be written, named for what they are.
pub fn store_path(dir: &Path, provider_id: &str, bytes: &[u8]) -> PathBuf {
    dir.join(format!(
        "{}.{}",
        cache_stem(provider_id),
        sniff_extension(bytes)
    ))
}

/// Fetch the bytes of the media messages in one thread that are not on disk yet.
///
/// Returns how many arrived. A failure is not fatal and is not silent: the label stays, and the
/// reason goes to the boot log, because a picture that never appears needs a sentence to explain it.
pub async fn fetch_missing(shared: Arc<Mutex<AppState>>, thread: String) -> usize {
    fetch_for_thread(shared, thread, PER_PASS, "opening").await
}

/// Fetch what one conversation needs, up to `limit` files. `why` names the pass in the log, so
/// "never triggered" and "triggered and found nothing" stay distinguishable.
async fn fetch_for_thread(
    shared: Arc<Mutex<AppState>>,
    thread: String,
    limit: usize,
    why: &str,
) -> usize {
    let (dir, account_id, pending) = {
        let Ok(state) = shared.lock() else { return 0 };
        let dir = state.media_dir.clone();
        let Some(session_id) = state
            .threads
            .iter()
            .find(|row| row.id.as_str() == thread)
            .map(|row| row.account.account_id.as_str().to_owned())
        else {
            crate::bootlog::note(&format!("media: no thread {thread} to fetch for"));
            return 0;
        };
        let Ok(messages) = state
            .store
            .thread_messages(&unified_core::ThreadId::new(thread.clone()), 50)
        else {
            return 0;
        };
        let mut pending: Vec<(String, Option<String>)> = Vec::new();
        let mut media_seen = 0usize;
        for message in messages {
            // No check on MessageKind: a photo with a caption is kind Text, because the caption is
            // words, and gating on Media skipped exactly the photos most likely to exist. The
            // attachment is the fact that matters.
            let Some(attachment) = message.attachments.first() else {
                continue;
            };
            if attachment.kind != unified_core::domain::AttachmentKind::Image {
                continue;
            }
            let Some(provider_id) = attachment.provider_id.clone() else {
                continue;
            };
            media_seen += 1;
            if cached_file(&dir, &provider_id).is_some() {
                continue;
            }
            pending.push((provider_id, attachment.mime_type.clone()));
            if pending.len() >= limit {
                break;
            }
        }
        // The open conversation always says what it found; the prefetch only speaks up when a
        // conversation actually has something waiting, and sums the pass up below.
        if why == "opening" || !pending.is_empty() {
            crate::bootlog::note(&format!(
                "media: {why} {thread}: {} to fetch, {} already here",
                pending.len(),
                media_seen.saturating_sub(pending.len())
            ));
        }
        (dir, session_id, pending)
    };
    if pending.is_empty() {
        return 0;
    }
    if let Err(error) = std::fs::create_dir_all(&dir) {
        crate::bootlog::note(&format!("media: cannot make {}: {error}", dir.display()));
        return 0;
    }

    let adapter = {
        let Ok(state) = shared.lock() else { return 0 };
        match state.sessions.get(&account_id) {
            Some(session) => match adapter_for(session) {
                Ok(adapter) => adapter,
                Err(error) => {
                    crate::bootlog::note(&format!("media: no adapter for {account_id}: {error}"));
                    return 0;
                }
            },
            None => return 0,
        }
    };
    let account = {
        let Ok(state) = shared.lock() else { return 0 };
        match state.sessions.get(&account_id) {
            Some(session) => session.account.clone(),
            None => return 0,
        }
    };

    let mut arrived = 0;
    for (provider_id, mime) in pending {
        let started = std::time::Instant::now();
        let location = match adapter.locate_media(&account, &provider_id).await {
            Ok(location) => location,
            Err(error) => {
                crate::bootlog::note(&format!(
                    "media: the provider would not name a file for {provider_id}: {error}"
                ));
                continue;
            }
        };
        let bytes = match crate::outbound::transport()
            .get_bytes(&location.url, location.bearer.as_deref())
            .await
        {
            Ok(bytes) => bytes,
            Err(error) => {
                crate::bootlog::note(&format!("media: the download failed: {error}"));
                continue;
            }
        };
        if bytes.len() as u64 > MAX_MEDIA_BYTES {
            crate::bootlog::note(&format!(
                "media: {} bytes is over the {} byte limit, so the label stands in for it",
                bytes.len(),
                MAX_MEDIA_BYTES
            ));
            continue;
        }
        let path = store_path(&dir, &provider_id, &bytes);
        match std::fs::write(&path, &bytes) {
            Ok(()) => {
                arrived += 1;
                if let Ok(mut state) = shared.lock() {
                    state.media_landed = state.media_landed.saturating_add(1);
                }
                crate::bootlog::note(&format!(
                    "media: {} bytes in {}ms -> {}",
                    bytes.len(),
                    started.elapsed().as_millis(),
                    path.display()
                ));
            }
            Err(error) => crate::bootlog::note(&format!(
                "media: could not write {}: {error}",
                path.display()
            )),
        }
    }
    arrived
}

/// Fetch the photos of the newest conversations, so opening one draws from the disk.
///
/// Without this the fetch began when a conversation was opened, which is the moment a person is
/// waiting: his own words for it were "it appears late". This runs after a sync that stored
/// something new, takes one file from each of the few newest conversations that have one waiting,
/// and stops there - the same cap and the same cache as the on-open fetch, so nothing is downloaded
/// twice and a busy inbox cannot turn into a stampede.
pub async fn prefetch(shared: Arc<Mutex<AppState>>) -> usize {
    const PER_PREFETCH: usize = 4;
    let threads: Vec<String> = {
        let Ok(state) = shared.lock() else { return 0 };
        let mut rows: Vec<&unified_core::ThreadSummary> = state
            .threads
            .iter()
            .filter(|row| !row.archived)
            .collect();
        rows.sort_by(|a, b| b.last_message_at.cmp(&a.last_message_at));
        rows.into_iter().take(6).map(|row| row.id.as_str().to_owned()).collect()
    };
    let looked = threads.len();
    let mut fetched = 0;
    for thread in threads {
        if fetched >= PER_PREFETCH {
            break;
        }
        fetched += fetch_for_thread(shared.clone(), thread, 1, "prefetch").await;
    }
    // Always one line, so "the prefetch never ran" and "it ran and found nothing waiting" read
    // differently in the log.
    crate::bootlog::note(&format!(
        "media: prefetch looked at {looked} conversation(s), fetched {fetched} photo(s) ahead of opening"
    ));
    fetched
}

/// The image at this path, if it is there and readable.
///
/// A file cached by the previous build is named `.bin` whatever it holds, and Slint's path loader
/// picks its decoder from the extension, so such a file is renamed to what its bytes say before the
/// load is attempted. That is why the photo on his phone was fetched and still not drawn.
pub fn load(path: &Path) -> Option<slint::Image> {
    if !path.exists() {
        return None;
    }
    let mut path = path.to_path_buf();
    if path.extension().and_then(|extension| extension.to_str()) == Some("bin") {
        if let Ok(bytes) = std::fs::read(&path) {
            let extension = sniff_extension(&bytes);
            if extension != "bin" {
                let fixed = path.with_extension(extension);
                if std::fs::rename(&path, &fixed).is_ok() {
                    crate::bootlog::note(&format!(
                        "media: {} was named .bin, renamed to {} so it can be drawn",
                        path.display(),
                        fixed.display()
                    ));
                    path = fixed;
                }
            }
        }
    }
    match slint::Image::load_from_path(&path) {
        Ok(image) => Some(image),
        Err(error) => {
            // The bytes are on the disk and Slint will not turn them into pixels. That is a
            // different fault from "the file is not here", and without this line the two look the
            // same on the screen: an attachment label.
            crate::bootlog::note(&format!(
                "media: {} is on disk but will not load: {error}",
                path.display()
            ));
            None
        }
    }
}

/// How many files the media cache holds. Read once per interface tick: a directory listing of a
/// few dozen entries, and the cheapest way for the UI thread to notice that the disk changed
/// underneath a screen that was already drawn.
pub fn cached_count(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0)
}

