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
    // Decoded here, into pixels, rather than handed over as a path.
    //
    // `Image::load_from_path` returns a handle that has not decoded yet, and its width is zero until
    // it has. The bubble asked that width to decide whether to draw a picture, on the frame it was
    // built, and got zero - so it drew the label and never looked again. A pixel buffer has its size
    // the moment it exists, which removes the question entirely.
    // Decoding is not free: a full-size photo takes tens of milliseconds, and the list is rebuilt
    // every time something lands. The pixels of a file that has not changed are reused, keyed by the
    // file's length and modification time so a re-downloaded photo is not served stale - but a new
    // image is made from them every time, so the renderer never inherits a texture from a dead
    // context.
    if let Some(pixels) = picture_key(&path).and_then(|key| PICTURES.with(|map| map.borrow().get(&key).cloned())) {
        return Some(image_from(&pixels));
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            crate::bootlog::note(&format!(
                "media: {} is on disk but cannot be read: {error}",
                path.display()
            ));
            return None;
        }
    };
    let decoded = match image::load_from_memory(&bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            crate::bootlog::note(&format!(
                "media: {} is on disk but will not decode: {error}",
                path.display()
            ));
            return None;
        }
    };
    // A phone photo can be four thousand pixels wide, and a texture that large is the sort of thing
    // a renderer refuses without saying so. The bubble draws at 200 points, so the picture is
    // scaled down here, once, to something a texture can hold - and the log says what came in and
    // what is handed over, because "it did not draw" needs a number next to it.
    let (source_width, source_height) = (decoded.width(), decoded.height());
    let decoded = if source_width.max(source_height) > MAX_PICTURE_SIDE {
        let scale = MAX_PICTURE_SIDE as f32 / source_width.max(source_height) as f32;
        let width = ((source_width as f32 * scale).round() as u32).max(1);
        let height = ((source_height as f32 * scale).round() as u32).max(1);
        decoded.resize_exact(width, height, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    crate::bootlog::note(&format!(
        "media: picture {}: {source_width}x{source_height} -> {width}x{height}",
        path.file_name().and_then(|name| name.to_str()).unwrap_or("?")
    ));
    let pixels: PicturePixels = (rgba.as_raw().clone(), width, height);
    if let Some(key) = picture_key(&path) {
        PICTURES.with(|map| {
            let mut map = map.borrow_mut();
            // Bounded: a long-lived app should not hold every photo it has ever drawn.
            if map.len() >= 48 {
                map.clear();
            }
            map.insert(key, pixels.clone());
        });
    }
    Some(image_from(&pixels))
}

/// The longest side a picture is handed to the renderer at. The bubble is 200 points wide, so this
/// is several times what a screen can show, and small enough that no device's texture limit is near.
const MAX_PICTURE_SIDE: u32 = 1280;

/// The pixels of one decoded picture: the expensive part, kept so a rebuild does not decode again.
type PictureKey = (std::path::PathBuf, u64, u64);
type PicturePixels = (Vec<u8>, u32, u32);

thread_local! {
    static PICTURES: std::cell::RefCell<std::collections::HashMap<PictureKey, PicturePixels>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn picture_key(path: &Path) -> Option<PictureKey> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_secs())
        .unwrap_or(0);
    Some((path.to_path_buf(), meta.len(), modified))
}

/// A picture ready to hand to the interface, built fresh on every call.
///
/// The pixels are cached; the image is not. A `slint::Image` carries a handle the renderer keys its
/// texture on, and the same handle handed back after the surface and the GPU context have been
/// rebuilt points at a texture that no longer exists. A new image for the same pixels costs a copy
/// and gives the renderer something new to upload.
fn image_from(pixels: &PicturePixels) -> slint::Image {
    let (rgba, width, height) = pixels;
    slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        rgba, *width, *height,
    ))
}

/// Decode a picture from its file without touching the cache, for the diagnostic pair.
pub fn load_fresh(path: &Path) -> Option<slint::Image> {
    let bytes = std::fs::read(path).ok()?;
    let decoded = image::load_from_memory(&bytes).ok()?;
    let (source_width, source_height) = (decoded.width(), decoded.height());
    let decoded = if source_width.max(source_height) > MAX_PICTURE_SIDE {
        let scale = MAX_PICTURE_SIDE as f32 / source_width.max(source_height) as f32;
        let width = ((source_width as f32 * scale).round() as u32).max(1);
        let height = ((source_height as f32 * scale).round() as u32).max(1);
        decoded.resize_exact(width, height, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(slint::Image::from_rgba8(
        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(rgba.as_raw(), width, height),
    ))
}

/// A square built from pixels here, with no file involved, for the diagnostics card.
///
/// If this draws and a photo does not, the fault is in the photo's pixels or their size. If this is
/// blank too, this device does not draw the pictures the app makes itself, and every photo fault
/// follows from that. Four colours in a checker, so a wrong channel order is visible as well.
pub fn test_square(side: u32) -> slint::Image {
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side, side);
    let pixels = buffer.make_mut_bytes();
    let cell = (side / 4).max(1);
    for y in 0..side {
        for x in 0..side {
            let dark = ((x / cell) + (y / cell)) % 2 == 0;
            let colour: [u8; 4] = if dark {
                [26, 115, 232, 255]
            } else {
                [234, 67, 53, 255]
            };
            let at = ((y * side + x) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&colour);
        }
    }
    slint::Image::from_rgba8(buffer)
}

/// How many files the media cache holds. Read once per interface tick: a directory listing of a
/// few dozen entries, and the cheapest way for the UI thread to notice that the disk changed
/// underneath a screen that was already drawn.
pub fn cached_count(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0)
}

