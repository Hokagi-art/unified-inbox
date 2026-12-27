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

/// Where one attachment's bytes live once they have been fetched.
///
/// Keyed by the provider's own file id and named by a hash of it, so the same file is one file on
/// disk however many times it is seen, and a file id that contains a slash cannot escape the
/// directory.
pub fn cache_path(dir: &Path, provider_id: &str, mime: Option<&str>) -> PathBuf {
    let digest = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        provider_id.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    };
    dir.join(format!("{digest}.{}", extension_for(mime)))
}

/// A file extension from a MIME type, for the formats a phone's camera and a chat app produce.
fn extension_for(mime: Option<&str>) -> &'static str {
    match mime.map(|mime| mime.split(';').next().unwrap_or(mime).trim()) {
        Some("image/jpeg") | Some("image/jpg") => "jpg",
        Some("image/png") => "png",
        Some("image/webp") => "webp",
        Some("image/gif") => "gif",
        Some("image/heic") => "heic",
        Some("video/mp4") => "mp4",
        Some("audio/ogg") => "ogg",
        Some("audio/mpeg") => "mp3",
        Some("application/pdf") => "pdf",
        _ => "bin",
    }
}

/// Fetch the bytes of the media messages in one thread that are not on disk yet.
///
/// Returns how many arrived. A failure is not fatal and is not silent: the label stays, and the
/// reason goes to the boot log, because a picture that never appears needs a sentence to explain it.
pub async fn fetch_missing(shared: Arc<Mutex<AppState>>, thread: String) -> usize {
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
            if cache_path(&dir, &provider_id, attachment.mime_type.as_deref()).exists() {
                continue;
            }
            pending.push((provider_id, attachment.mime_type.clone()));
            if pending.len() >= PER_PASS {
                break;
            }
        }
        crate::bootlog::note(&format!(
            "media: opening {thread}: {} to fetch, {} already here",
            pending.len(),
            media_seen.saturating_sub(pending.len())
        ));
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
        let path = cache_path(&dir, &provider_id, mime.as_deref());
        match std::fs::write(&path, &bytes) {
            Ok(()) => {
                arrived += 1;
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

/// The image at this path, if it is there and readable.
pub fn load(path: &Path) -> Option<slint::Image> {
    if !path.exists() {
        return None;
    }
    slint::Image::load_from_path(path).ok()
}

