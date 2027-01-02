//! The Slint wiring: every callback, every property push, and the background sync loop.
//!
//! Rules this file follows:
//!
//! - The UI thread never blocks on the network and never holds the state lock while awaiting.
//! - Slint properties are only written on the UI thread, so background work comes back through
//!   `slint::invoke_from_event_loop`.
//! - Every failure becomes a sentence in the status bar, never a panic.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use slint::{ComponentHandle, Model as _, ModelRc, VecModel};

use unified_core::theme::{ThemeMode, ThemeSelection};
use unified_core::ThreadId;

use crate::state::{AppError, AppState};
use crate::vault::Credentials;
use crate::{outbound, qr, relay, runtime, theme as theme_layer};
use crate::{AppWindow, ChannelOption, DeviceRow, MessageRow};

/// The screens, matching the `screen` property in `ui/app.slint`.
const SCREEN_INBOX: i32 = 0;
const SCREEN_THREAD: i32 = 1;
const SCREEN_ACCOUNTS: i32 = 2;
const SCREEN_PAIRING: i32 = 3;
const SCREEN_SETTINGS: i32 = 4;
const SCREEN_DEVICES: i32 = 5;

/// A name for a screen, for the log. Ids stay out of the interface, not out of the log.
fn screen_name(screen: i32) -> &'static str {
    match screen {
        SCREEN_THREAD => "thread",
        SCREEN_ACCOUNTS => "accounts",
        SCREEN_PAIRING => "pairing",
        SCREEN_SETTINGS => "settings",
        SCREEN_DEVICES => "devices",
        _ => "inbox",
    }
}

/// One step back, from whichever screen is showing.
///
/// Returns whether it went anywhere. False means the inbox is showing and there is nowhere to go,
/// which is the signal the Android back gesture needs: rejecting the event there lets the platform
/// finish the activity, which is what every other app on his phone does. Accepting it everywhere
/// would make back a dead button at the root.
///
/// A live pairing ticket is left to expire rather than cancelled: a back press must never wait on
/// a relay call, and cancelling is a separate control, not something back should do.
fn back_one_level(ui: &AppWindow, shared: &Arc<Mutex<AppState>>) -> bool {
    // An open picker is the first thing back should close: it is a control he opened, and it sits
    // on top of everything else he might mean by pressing back.
    if ui.get_react_open() {
        ui.set_react_open(false);
        crate::bootlog::note("back: the reaction picker was open, closed it");
        return true;
    }
    let screen = ui.get_screen();
    let going = if screen == SCREEN_INBOX {
        "nothing"
    } else {
        "inbox"
    };
    let handled = screen != SCREEN_INBOX;

    if handled {
        if let Ok(mut state) = lock(shared) {
            state.selected = None;
        }
        refresh(ui, shared);
        go(ui, shared, SCREEN_INBOX);
    }

    // Written on both paths, deliberately. Going back out of a thread and then closing from the
    // inbox both change what the person is looking at, and a place that is only written when
    // there is somewhere to go leaves the store holding the thread they just left, which the next
    // start then restores. The outcome is logged because a write that fails silently is the same
    // bug again, one restart later.
    let saved = match lock(shared) {
        Ok(mut state) => match state.remember_place(
            if handled { SCREEN_INBOX } else { screen },
            ui.get_draft().as_str(),
        ) {
            Ok(()) => "saved".to_owned(),
            Err(error) => format!("not saved: {error}"),
        },
        Err(error) => format!("not saved: {error}"),
    };

    eprintln!(
        "back: screen={} handled={} going={} place={}",
        screen_name(screen),
        handled,
        going,
        saved
    );
    handled
}

/// Move to a screen and remember it, so an activity that is rebuilt comes back here instead of at
/// the inbox. The place lives in the store, because nothing on the Android side saves it.
fn go(ui: &AppWindow, shared: &Arc<Mutex<AppState>>, screen: i32) {
    if let Ok(mut state) = lock(shared) {
        if let Err(error) = state.remember_place(screen, ui.get_draft().as_str()) {
            eprintln!("error: ui place not saved: {error}");
        }
    }
    ui.set_screen(screen);
}

/// The window that is on screen, and the state behind it, for code that arrives from Java.
///
/// The lifecycle callbacks in the activity are JNI calls with no arguments and no context, and the
/// thing they need - the window - is created in Rust. A `Mutex` rather than a `OnceLock`, for the
/// same reason the back handler uses one: the window is rebuilt after a teardown, and a weak handle
/// kept from the first start points at a component that no longer exists.
#[cfg(target_os = "android")]
pub(crate) static LIVE_UI: std::sync::Mutex<Option<slint::Weak<AppWindow>>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
pub(crate) static LIVE_STATE: std::sync::Mutex<Option<Arc<Mutex<AppState>>>> =
    std::sync::Mutex::new(None);

/// Repaint everything that changed while the app was not visible.
///
/// This is the case his log named: the sync timer keeps pulling with the app stopped, a photo
/// arrives, the conversation's model is rebuilt in the background, and Android draws nothing while
/// the activity is stopped. On the way back there was no repaint at all, so the window showed what
/// it had drawn last - a row without its picture - until something else forced a frame, which in
/// practice was his tap on تحديث. Worse, the surface and the GPU context are created fresh on
/// resume, so any picture uploaded to the old context is gone and the elements have to be built
/// again to upload it to the new one. Both are done here, and the line says which.
#[cfg(target_os = "android")]
pub(crate) fn repaint_after_resume() {
    let ui = LIVE_UI.lock().ok().and_then(|slot| slot.clone());
    let shared = LIVE_STATE.lock().ok().and_then(|slot| slot.clone());
    let (Some(weak), Some(shared)) = (ui, shared) else {
        crate::bootlog::note("resume: no window to repaint yet");
        return;
    };
    let _ = weak.upgrade_in_event_loop(move |ui| {
        // A window Android rebuilt starts its list at the top, whatever the conversation is. If he
        // was at the newest message before, he is put back there as the new layout measures itself.
        if ui.get_at_end() {
            ui.set_follow_end(true);
        }
        refresh(&ui, &shared);
        refresh_messages(&ui, &shared);
        ui.window().request_redraw();
        // In front of him again: pull now rather than at the next tick, because whatever arrived
        // while the app was away is what he opened it to see.
        let was_away = !FOREGROUND.swap(true, Ordering::SeqCst);
        if was_away {
            sync_now(ui.as_weak(), shared.clone(), "resume", false);
        }
        let rows = slint::Model::row_count(&ui.get_messages());
        crate::bootlog::note(&format!(
            "resume: repainted, {rows} row(s) on the conversation, screen {}",
            ui.get_screen()
        ));
    });
}

/// Whether the app is in front of him, and which screen it is showing.
///
/// The pull timer needs both: a conversation on screen is worth asking about often, the inbox less
/// often, and an app in the background not at all. Both are written on the interface thread and read
/// by the timer thread, so they are atomics rather than state behind the app lock.
pub(crate) static FOREGROUND: AtomicBool = AtomicBool::new(true);
static SCREEN: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The activity went to the background: stop asking the relay until it comes back.
pub(crate) fn note_backgrounded() {
    FOREGROUND.store(false, Ordering::SeqCst);
    crate::bootlog::note("sync[timer]: paused while the app is in the background");
}

fn lock(shared: &Arc<Mutex<AppState>>) -> Result<MutexGuard<'_, AppState>, AppError> {
    shared
        .lock()
        .map_err(|_| AppError::Other("the app state lock is poisoned".to_owned()))
}

/// The interface language, for the places that have no state at hand: an error sentence has to be
/// in the language the person is reading.
pub(crate) static APP_RTL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Turn an error into one short sentence for the person, and put the whole thing in the log.
///
/// Nothing internal reaches a screen: a transport error carries the relay URL, the pagination
/// cursor and the provider's own words, and all three are noise to the person holding the phone.
/// What they need is whether it is worth trying again.
fn short_error(error: &impl std::fmt::Display) -> String {
    eprintln!("error: {error}");
    let text = error.to_string();
    // The relay refuses a device that does not hold the account key, and says so in words. That is
    // the one refusal whose fix is a new QR from the device that does hold it, so the screen says
    // that instead of "see the log".
    if text.contains("carries no account key") || text.contains("sealed to another key") {
        return phrase(
            "الحساب مربوط بمفتاح تاني. اعمل QR جديد من الجهاز اللي معاه مفتاح الحساب.",
            "This account is sealed to a key this device does not have. Make a new QR on the device that holds the account key.",
        );
    }
    // A refusal the relay answered is not a network problem, and saying so sends the person to
    // check a connection that works.
    let refused = text.contains("provider returned 401")
        || text.contains("provider returned 403")
        || text.contains("authentication failed");
    let unknown_account = text.contains("provider returned 404");
    let slow_down = text.contains("provider returned 429") || text.contains("rate limited");
    let unreachable = text.contains("transport error")
        || text.contains("Cannot reach the relay")
        || text.contains("error sending request")
        || text.contains("dns error");
    // The one failure a person can act on without reading a log: the account is linked but this
    // device has no provider token for it, so sending cannot work until one is added.
    let no_token = text.contains("no provider token");
    // The create path already writes a sentence a person can act on; falling through to "see the
    // log" threw that away, which is what he saw when a bot token was tried as a bootstrap token.
    if text.contains("bootstrap token was not accepted") {
        return phrase(
            "التوكن اللي في خانة التوكن مش توكن تشغيل. لو الحساب موجود بالفعل على الجهاز، اكتب معرّف المزوّد زي ما هو بالظبط وحط توكن البوت.",
            "The token in the token field is not a bootstrap token. If the account is already on this device, type its provider id exactly as it was created and put the bot token in the token field.",
        );
    }
    match (
        refused || unknown_account || slow_down,
        no_token,
        APP_RTL.load(std::sync::atomic::Ordering::Relaxed),
    ) {
        (true, _, true) if unknown_account => {
            "السيرفر مش عارف الحساب ده. اربط الحساب تاني من الجهاز اللي معاه مفتاح الحساب."
                .to_owned()
        }
        (true, _, false) if unknown_account => {
            "The relay does not know this account. Link it again from the device that holds the account key.".to_owned()
        }
        (true, _, true) if slow_down => {
            "السيرفر طلب نستنى شوية. جرب تاني بعد دقيقة.".to_owned()
        }
        (true, _, false) if slow_down => {
            "The relay asked to slow down. Try again in a minute.".to_owned()
        }
        (true, _, true) => {
            "السيرفر رفض الجهاز ده. اربط الحساب تاني من الجهاز اللي معاه مفتاح الحساب."
                .to_owned()
        }
        (true, _, false) => {
            "The relay refused this device. Link the account again from the device that holds the account key.".to_owned()
        }
        (_, true, true) => "الحساب ده مش عليه توكن، ضيفه من شاشة الحسابات.".to_owned(),
        (_, true, false) => {
            "This account has no provider token. Add one on the accounts screen.".to_owned()
        }
        (true, _, true) => "مش قادر أوصل للسيرفر. جرب تاني.".to_owned(),
        (true, _, false) => "Cannot reach the server. Try again.".to_owned(),
        (false, _, true) => "حصل خطأ. التفاصيل في السجل.".to_owned(),
        (false, _, false) => "Something went wrong. The details are in the log.".to_owned(),
    }
}

/// Pick the sentence for the interface language, for the few places that need one.
fn phrase(ar: &str, en: &str) -> String {
    if APP_RTL.load(std::sync::atomic::Ordering::Relaxed) {
        ar.to_owned()
    } else {
        en.to_owned()
    }
}

/// Show a message and leave the busy flag alone.
fn note(ui: &AppWindow, message: impl Into<String>) {
    ui.set_status_text(message.into().into());
}

/// Pull because the socket said something arrived, or because it dropped and the timer is taking
/// over again.
///
/// The window may be gone - the socket lives in a process a foreground service keeps alive while the
/// activity is destroyed - so this never assumes one exists. The pull still runs; the next resume
/// repaints what it stored.
pub(crate) fn sync_from_socket(source: &'static str) {
    #[cfg(not(target_os = "android"))]
    {
        // The desktop build is a render harness with no service and no socket behind it.
        let _ = source;
        return;
    }
    #[cfg(target_os = "android")]
    let ui = LIVE_UI.lock().ok().and_then(|slot| slot.clone());
    #[cfg(target_os = "android")]
    let shared = LIVE_STATE.lock().ok().and_then(|slot| slot.clone());
    let (Some(weak), Some(shared)) = (ui, shared) else {
        crate::bootlog::note(&format!(
            "sync[{source}]: no window yet, the pull waits for the next resume"
        ));
        return;
    };
    sync_now(weak, shared, source, false);
}

/// Redraw what the store now holds, from whichever thread the sync is running on.
///
/// The interface itself is only touched inside `upgrade_in_event_loop`, so this is safe to call from
/// the sync task. It is what puts a message on the glass the moment its own account has been pulled,
/// instead of after every other account has finished.
pub(crate) fn refresh_on_ui(source: &'static str, since: Option<std::time::Instant>) {
    #[cfg(not(target_os = "android"))]
    {
        let _ = source;
        return;
    }
    #[cfg(target_os = "android")]
    let ui = LIVE_UI.lock().ok().and_then(|slot| slot.clone());
    #[cfg(target_os = "android")]
    let shared = LIVE_STATE.lock().ok().and_then(|slot| slot.clone());
    let (Some(weak), Some(shared)) = (ui, shared) else {
        return;
    };
    let _ = weak.upgrade_in_event_loop(move |ui| {
        refresh(&ui, &shared);
        refresh_messages(&ui, &shared);
        match since {
            // Measured here, not where the event was stored: this is the line the person actually
            // sees, so it is the one worth timing.
            Some(started) => crate::bootlog::note(&format!(
                "socket: row on screen {}ms after the nudge",
                started.elapsed().as_millis()
            )),
            None => crate::bootlog::note(&format!("sync[{source}]: redrawn before the pass finished")),
        }
    });
}

/// Start the media fetch for the conversation on screen, from whatever thread delivered the row.
///
/// A row that arrives over the socket is drawn within a frame, and its picture used to wait for the
/// next time the conversation was opened: his log has the row at 1798670943 and the first media
/// line at 1798670976, after he had left the app and come back. The fetch starts here instead, with
/// the row, and each file redraws the conversation as it lands.
pub(crate) fn fetch_media_for_open_thread(why: &'static str) {
    let shared = match LIVE_STATE.lock().ok().and_then(|slot| slot.clone()) {
        Some(shared) => shared,
        None => return,
    };
    let thread = match lock(&shared) {
        Ok(state) => state.selected.as_ref().map(|id| id.as_str().to_owned()),
        Err(_) => None,
    };
    let Some(thread) = thread else { return };
    let weak = match LIVE_UI.lock().ok().and_then(|slot| slot.clone()) {
        Some(weak) => weak,
        None => return,
    };
    runtime::spawn(async move {
        let weak_for_hook = weak.clone();
        let shared_for_hook = shared.clone();
        let on_landed = std::sync::Arc::new(move || {
            let weak = weak_for_hook.clone();
            let shared = shared_for_hook.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                refresh_messages(&ui, &shared);
                ui.window().request_redraw();
            });
        });
        let arrived = crate::media::fetch_missing_notifying(
            shared.clone(),
            thread.clone(),
            why,
            on_landed,
        )
        .await;
        if arrived > 0 {
            crate::bootlog::note(&format!(
                "media: {arrived} photo(s) landed from the {why} fetch in {thread}"
            ));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                refresh_messages(&ui, &shared);
                ui.window().request_redraw();
            });
        }
    });
}

/// Mark a conversation read when a message that just arrived is on screen in front of him.
///
/// Only when the conversation is the one being shown and the list is at its newest message: a
/// message that arrives while he is reading further up is not read, and marking it would take the
/// badge away from something he has not looked at. The check waits a quarter of a second because
/// the list follows the new row on the next layout, and `at-end` is only true once it has.
pub(crate) fn read_if_visible(thread: String) {
    #[cfg(not(target_os = "android"))]
    {
        let _ = thread;
        return;
    }
    #[cfg(target_os = "android")]
    let shared = LIVE_STATE.lock().ok().and_then(|slot| slot.clone());
    #[cfg(target_os = "android")]
    let weak = LIVE_UI.lock().ok().and_then(|slot| slot.clone());
    #[cfg(target_os = "android")]
    let (Some(shared), Some(weak)) = (shared, weak) else {
        return;
    };
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ui.get_screen() != SCREEN_THREAD || !ui.get_at_end() {
                return;
            }
            let selected = lock(&shared)
                .ok()
                .and_then(|state| state.selected.as_ref().map(|id| id.as_str().to_owned()));
            if selected.as_deref() != Some(thread.as_str()) {
                return;
            }
            if let Ok(mut state) = lock(&shared) {
                if let Err(error) = state.mark_selected_read() {
                    crate::bootlog::note(&format!("read: {thread} not marked read: {error}"));
                    return;
                }
            }
            refresh(&ui, &shared);
            crate::bootlog::note(&format!(
                "read: {thread} marked read, the message landed on screen in front of him"
            ));
        });
    });
}

/// Show a message and clear the busy flag: the end of an operation.
fn finish(ui: &AppWindow, message: impl Into<String>) {
    note(ui, message);
    ui.set_busy(false);
}

/// Run one sync pass and put its result where it belongs.
///
/// The refresh button, the start of the app and the foreground timer all come through here. They
/// used to be three separate paths, and the one that mattered - a pull at launch - did not exist:
/// the only pull in the app was behind a header button that the inbox screen does not draw, so a
/// message that arrived while the app was closed never reached the screen.
pub(crate) fn sync_now(
    weak: slint::Weak<AppWindow>,
    shared: Arc<Mutex<AppState>>,
    source: &'static str,
    manual: bool,
) {
    // One pull at a time: the timer firing during a slow manual refresh must not stack a second
    // request on top of the first.
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    if IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    if manual {
        if let Some(ui) = weak.upgrade() {
            ui.set_busy(true);
            note(
                &ui,
                phrase("بنتحقق من الرسائل...", "Checking for new messages..."),
            );
            ui.set_inbox_state(1);
            ui.set_inbox_error("".into());
        }
    }
    let shared_task = shared.clone();
    runtime::spawn(async move {
        // As soon as an account with something new has been pulled, its rows go to the screen. The
        // rest of the pass carries on; the pass's own result still refreshes at the end.
        let after: relay::SyncNotifier = Some(Box::new(|account: &str, outcome: relay::SyncOutcome| {
            crate::bootlog::note(&format!(
                "sync: {account} applied {} event(s), showing them before the pass finishes",
                outcome.applied
            ));
            refresh_on_ui("first", None);
        }));
        let result = relay::sync_all_notifying(shared_task, after).await;
        // Cleared here, not in the closure below. The closure only runs while a window exists, and
        // a pull started from the socket can finish after the activity was destroyed - which used to
        // leave the in-flight flag set for the life of the process and stop every later pull.
        IN_FLIGHT.store(false, Ordering::SeqCst);
        // The line every pull writes, whatever it found, before anything reaches the screen. It is
        // what tells a person reading the log whether the app asked the relay at all, from which
        // sequence, and what came back.
        let words = match &result {
            Ok(report) => format!(
                "pulled {}, applied {}, skipped {}, failures {}",
                report.pulled,
                report.applied,
                report.skipped,
                report.failures.len()
            ),
            Err(error) => format!("failed: {error}"),
        };
        crate::bootlog::note(&format!("sync[{source}]: {words}"));
        if let Ok(report) = &result {
            for failure in &report.failures {
                crate::bootlog::note(&format!("sync[{source}]: {failure}"));
            }
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            match result {
                Ok(report) if !report.failures.is_empty() => {
                    refresh(&ui, &shared);
                    refresh_messages(&ui, &shared);
                    // The detail is for the log, never for the screen: it carries the relay URL,
                    // the pagination cursor and the transport's own words, once per account.
                    for failure in &report.failures {
                        eprintln!("error: sync failed: {failure}");
                    }
                    let sample = lock(&shared)
                        .map(|state| state.sample_active())
                        .unwrap_or(false);
                    if sample {
                        // The sample accounts point at a relay that does not exist. That is the
                        // sample set doing what it says, not a fault worth a screen.
                        ui.set_inbox_state(0);
                        finish(&ui, String::new());
                    } else {
                        ui.set_inbox_state(2);
                        ui.set_inbox_error(
                            phrase(
                                "مش قادر أوصل للسيرفر. جرب تاني.",
                                "Cannot reach the server. Try again.",
                            )
                            .into(),
                        );
                        finish(&ui, String::new());
                    }
                }
                Ok(report) if report.applied == 0 => {
                    ui.set_inbox_state(0);
                    // "Up to date." answers a question somebody asked by tapping refresh. A timer
                    // tick that found nothing has nothing to say and leaves the strip alone.
                    finish(
                        &ui,
                        if manual {
                            phrase("كل حاجة محدّثة.", "Up to date.")
                        } else {
                            String::new()
                        },
                    );
                }
                Ok(report) => {
                    // A message that arrives in the conversation being read is read: the person is
                    // looking at it, so leaving it unread would grow a badge over a thread they are
                    // already inside.
                    if let Ok(mut state) = lock(&shared) {
                        let reading = state
                            .selected
                            .clone()
                            .and_then(|id| {
                                state
                                    .threads
                                    .iter()
                                    .find(|row| row.id == id)
                                    .map(|row| row.unread > 0)
                            })
                            .unwrap_or(false);
                        if reading {
                            let _ = state.mark_selected_read();
                        }
                    }
                    refresh(&ui, &shared);
                    refresh_messages(&ui, &shared);
                    ui.set_inbox_state(0);
                    finish(
                        &ui,
                        phrase(
                            &format!("{} جديد.", report.applied),
                            &format!("{} new events.", report.applied),
                        ),
                    );
                    // A message that arrived while the app is running is worth a line in the
                    // shade: the conversation's name and what it says, from the row the inbox is
                    // already drawing.
                    if let Ok(state) = lock(&shared) {
                        let newest = state
                            .threads
                            .iter()
                            .filter(|thread| thread.unread > 0)
                            .max_by_key(|thread| thread.last_message_at);
                        if let Some(thread) = newest {
                            let title = thread
                                .peer_name
                                .clone()
                                .unwrap_or_else(|| thread.peer_id.clone());
                            let body = thread.last_text.clone().unwrap_or_default();
                            crate::keyboard::notify_message(&title, &body);
                        }
                    }
                    // Something arrived. Fetch the photos of the newest conversations before
                    // anyone opens them, so the picture is on the disk by then rather than
                    // downloaded while the person waits.
                    {
                        let shared = shared.clone();
                        runtime::spawn(async move {
                            crate::media::prefetch(shared).await;
                        });
                    }
                    // And the open conversation may now hold a photo whose bytes are not here yet.
                    // Fetch those, then draw again.
                    if let Some(thread) = lock(&shared)
                        .ok()
                        .and_then(|state| state.selected.as_ref().map(|id| id.as_str().to_owned()))
                    {
                        let weak = ui.as_weak();
                        let shared = shared.clone();
                        runtime::spawn(async move {
                            let arrived = crate::media::fetch_missing(shared.clone(), thread).await;
                            if arrived == 0 {
                                return;
                            }
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = weak.upgrade() {
                                    refresh(&ui, &shared);
                                    refresh_messages(&ui, &shared);
                                }
                            });
                        });
                    }
                }
                Err(error) => {
                    ui.set_inbox_state(2);
                    ui.set_inbox_error(short_error(&error).into());
                    finish(&ui, short_error(&error));
                }
            }
        });
    });
}

/// Rebuild the open conversation from the disk, and say so in the log.
///
/// This exists because the screen can be behind the disk: a photo can be sitting in the cache while
/// the list was drawn before it was drawable. Every rebuild writes a line, so "the list was rebuilt
/// and still showed the label" and "the list was never rebuilt" stay distinguishable in his log.
fn redraw_after_opening(
    weak: &slint::Weak<AppWindow>,
    shared: &Arc<Mutex<AppState>>,
    thread: &str,
    arrived: usize,
    delay_ms: Option<u64>,
) {
    let weak = weak.clone();
    let shared = shared.clone();
    let thread = thread.to_owned();
    let _ = weak.upgrade_in_event_loop(move |ui| {
        // The refresh path is the one that puts the picture on the screen, so the redraw does what
        // it does rather than a subset of it: the inbox model, the header, the theme and the
        // messages all go through the same push. Rebuilding only the messages was not enough, and
        // his log is what proved it - the rebuilds ran and the picture still waited for his tap.
        refresh_messages(&ui, &shared);
        let drawn = slint::Model::row_count(&ui.get_messages());
        match delay_ms {
            None => crate::bootlog::note(&format!(
                "media: redraw {thread} after opening ({arrived} fetched), {drawn} row(s) on screen"
            )),
            Some(ms) => crate::bootlog::note(&format!(
                "media: late redraw {thread} {ms}ms after opening, {drawn} row(s) on screen"
            )),
        }
    });
}

/// The account the pairing and devices screens act on: the open thread's account, else the first
/// linked one.
fn chosen_account(state: &AppState) -> Option<String> {
    if let Some(thread) = &state.selected {
        if let Some(session) = state.session_for_thread(thread) {
            return Some(session.record.account_id.clone());
        }
    }
    // A sample account points at a relay that does not exist, so a screen that asks the relay for
    // something must never be handed one: the request fails with a DNS error and the person is told
    // the server is unreachable when the truth is that nothing is linked yet.
    let mut ids: Vec<String> = state
        .sessions
        .values()
        .filter(|session| !relay::is_sample(&session.record))
        .map(|session| session.record.account_id.clone())
        .collect();
    ids.sort();
    ids.into_iter().next()
}

/// Push everything the screens read from the state.
fn refresh(ui: &AppWindow, shared: &Arc<Mutex<AppState>>) {
    let (
        threads,
        accounts,
        at_rest,
        selection,
        title,
        system_dark,
        folders,
        status_line,
        rtl,
        empty_copy,
        account_initial,
        account_menu,
        search_placeholder,
        search_line,
        query,
    ) = {
        let state = match lock(shared) {
            Ok(state) => state,
            Err(error) => {
                finish(ui, short_error(&error));
                return;
            }
        };
        // The label travels with the data: while the sample set is on screen, the screen says so.
        ui.set_sample_active(state.sample_active());
        let title = state
            .selected
            .as_ref()
            .and_then(|thread| {
                state
                    .threads
                    .iter()
                    .find(|summary| &summary.id == thread)
                    .map(|summary| {
                        summary
                            .peer_name
                            .clone()
                            .unwrap_or_else(|| summary.peer_id.clone())
                    })
            })
            .unwrap_or_default();
        (
            state.thread_rows(),
            state.account_rows(),
            state.at_rest_line(),
            state.theme(),
            title,
            state.system_dark,
            state.folder_pills(),
            state.status_line(),
            state.rtl,
            state.empty_copy(),
            state.account_initial(),
            state.account_menu(),
            state.search_placeholder(),
            state.search_line(),
            state.query.clone(),
        )
    };

    // The strip is anchored to the trailing edge, so in Arabic the order is reversed: "All"
    // must be the rightmost pill, with the folders running leftwards from it.
    let mut folders = folders;
    if rtl {
        folders.reverse();
    }
    ui.set_folders(ModelRc::new(VecModel::from(folders)));
    ui.set_status_line(status_line.into());
    ui.set_inbox_title(if rtl {
        "الوارد".into()
    } else {
        "Inbox".into()
    });
    // The pairing screen is the one he opens first when a computer joins, so it speaks the same
    // language as the rest of the interface.
    let pairing = if rtl {
        (
            "اقتران جهاز",
            "ضيف الحساب ده على جهاز تاني",
            "اعرض كود الاقتران",
            "اكتب الكود ده على الكمبيوتر",
            "الكود بيشيل إيه",
            "كود الاقتران بيشيل مفتاح الحساب مقفول بمفتاح سرّي بيستخدم مرة واحدة. مش بيشيل توكنات المزوّد: الجهاز التاني بيقرا نفس الرسايل، وبتضيف توكن المزوّد بتاعه هناك قبل ما يبعت.",
            "انضم لحساب من جهاز تاني",
            "رابط الاقتران",
            "انضم",
            "إدارة الأجهزة",
        )
    } else {
        (
            "Pair a device",
            "Add this account to another device",
            "Show a pairing code",
            "Type this on the computer",
            "What the code carries",
            "The pairing code carries the account key sealed under a single use secret. It never carries provider tokens: the other device reads the same messages, and you add its own provider token there before it can send.",
            "Join an account from another device",
            "Pairing link",
            "Join",
            "Manage devices",
        )
    };
    ui.set_pairing_title(pairing.0.into());
    ui.set_pairing_heading(pairing.1.into());
    ui.set_pairing_show(pairing.2.into());
    ui.set_pairing_code_hint(pairing.3.into());
    ui.set_pairing_note_heading(pairing.4.into());
    ui.set_pairing_note_body(pairing.5.into());
    ui.set_pairing_join_heading(pairing.6.into());
    ui.set_pairing_join_label(pairing.7.into());
    ui.set_pairing_join_button(pairing.8.into());
    ui.set_pairing_manage(pairing.9.into());
    // These two had no words of their own, so they stayed English on an Arabic screen.
    ui.set_pairing_scan_button(phrase("امسح كود", "Scan a code").into());
    ui.set_pairing_photo_button(phrase("اقرا كود من صورة", "Read a photo of a code").into());
    // The accounts screen is where the setup guide sends a new install, so it speaks the same
    // language as the rest of the interface. One struct, not a twenty-item tuple: the pairing
    // screen's tuple is already at the edge of readable.
    let accounts_copy = if rtl {
        AccountsCopy::AR
    } else {
        AccountsCopy::EN
    };
    ui.set_accounts_title(accounts_copy.title.into());
    ui.set_accounts_heading(accounts_copy.heading.into());
    ui.set_accounts_empty_heading(accounts_copy.empty_heading.into());
    ui.set_accounts_empty_body(accounts_copy.empty_body.into());
    ui.set_accounts_add_heading(accounts_copy.add_heading.into());
    ui.set_accounts_channel_label(accounts_copy.channel_label.into());
    ui.set_form_provider_label(accounts_copy.provider_label.into());
    ui.set_form_provider_placeholder(accounts_copy.provider_placeholder.into());
    ui.set_form_name_label(accounts_copy.name_label.into());
    ui.set_form_name_placeholder(accounts_copy.name_placeholder.into());
    ui.set_form_relay_label(accounts_copy.relay_label.into());
    ui.set_form_relay_placeholder(accounts_copy.relay_placeholder.into());
    ui.set_form_token_label(accounts_copy.token_label.into());
    ui.set_form_token_placeholder(accounts_copy.token_placeholder.into());
    ui.set_form_secret_label(accounts_copy.secret_label.into());
    ui.set_form_secret_placeholder(accounts_copy.secret_placeholder.into());
    ui.set_form_verify_label(accounts_copy.verify_label.into());
    ui.set_form_verify_placeholder(accounts_copy.verify_placeholder.into());
    ui.set_accounts_save(accounts_copy.save.into());
    ui.set_accounts_vault_heading(accounts_copy.vault_heading.into());
    ui.set_accounts_vault_body(accounts_copy.vault_body.into());
    ui.set_draft_placeholder(if rtl {
        "اكتب رسالة".into()
    } else {
        "Message".into()
    });
    ui.set_send_label(if rtl {
        "إرسال".into()
    } else {
        "Send".into()
    });
    ui.set_back_label(if rtl {
        "رجوع".into()
    } else {
        "Back".into()
    });
    ui.set_tab_inbox(if rtl {
        "الوارد".into()
    } else {
        "Inbox".into()
    });
    ui.set_tab_pair(if rtl {
        "اقتران".into()
    } else {
        "Pair".into()
    });
    ui.set_refresh_label(if rtl {
        "تحديث".into()
    } else {
        "Refresh".into()
    });
    let (empty_heading, empty_body, empty_action, empty_action_opens_accounts, empty_sample_action) =
        empty_copy;
    ui.set_empty_sample_action(empty_sample_action.into());
    ui.set_inbox_error_heading(phrase("تعذّر التحديث", "Could not refresh").into());
    ui.set_inbox_retry_label(phrase("حاول تاني", "Try again").into());
    ui.set_empty_heading(empty_heading.into());
    ui.set_empty_body(empty_body.into());
    ui.set_empty_action(empty_action.into());
    ui.set_empty_action_opens_accounts(empty_action_opens_accounts);
    ui.set_account_initial(account_initial.into());
    let (menu_line, menu_counts, menu_accounts, menu_devices, menu_settings) = account_menu;
    ui.set_menu_account_line(menu_line.into());
    ui.set_menu_accounts_line(menu_counts.into());
    ui.set_menu_accounts(menu_accounts.into());
    ui.set_menu_devices(menu_devices.into());
    ui.set_menu_settings(menu_settings.into());
    ui.set_search_placeholder(search_placeholder.into());
    ui.set_search_line(search_line.into());
    // The draft card belongs to the open conversation, so it is refreshed with the rest of the
    // screen rather than on its own timer.
    let draft = {
        let state = lock(shared);
        match state {
            Ok(state) => state
                .selected
                .as_ref()
                .and_then(|id| state.draft_card(id.as_str())),
            Err(_) => None,
        }
    };
    match draft {
        Some((body, meta, expired)) => {
            ui.set_draft_body(body.into());
            ui.set_draft_meta(meta.into());
            ui.set_draft_expired(expired);
            ui.set_draft_visible(true);
        }
        None => {
            ui.set_draft_visible(false);
            ui.set_draft_body("".into());
            ui.set_draft_meta("".into());
            ui.set_draft_expired(false);
        }
    }
    if ui.get_search_query() != query.as_str() {
        ui.set_search_query(query.into());
    }
    // The review render asks for the sheet by environment, because the sheet has no data of its
    // own: it is a view of the same state the header already shows.
    if std::env::var("SEED_MENU").is_ok() {
        ui.set_menu_open(true);
    }
    APP_RTL.store(rtl, std::sync::atomic::Ordering::Relaxed);
    ui.set_rtl(rtl);
    ui.set_threads(ModelRc::new(VecModel::from(threads)));
    ui.set_accounts(ModelRc::new(VecModel::from(accounts)));
    ui.set_at_rest_text(at_rest.into());
    ui.set_thread_title(title.into());
    ui.set_active_theme(selection.theme_id.clone().into());
    ui.set_theme_mode(theme_layer::mode_index(selection.mode));

    if let Err(error) = theme_layer::apply(ui, &selection, system_dark) {
        finish(ui, error);
    }
}

/// The conversation's model: created once, kept, and updated through the model API.
///
/// Every rebuild used to make a *new* `VecModel` and overwrite the window's `messages` property with
/// it. A property write is not a model notification - no row was ever pushed, no row's data was ever
/// set - so nothing told the view that the conversation had changed, and the only thing that ever
/// refreshed it was the whole screen being built again. That is what his refresh button does, and
/// why nothing else worked. The rows now live in one model for the life of the app and are pushed
/// into it, which is the notification the view listens for.
fn messages_model(ui: &AppWindow) -> std::rc::Rc<slint::VecModel<MessageRow>> {
    thread_local! {
        static MODEL: std::cell::RefCell<Option<std::rc::Rc<slint::VecModel<MessageRow>>>> =
            const { std::cell::RefCell::new(None) };
    }
    let model = MODEL
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(|| std::rc::Rc::new(slint::VecModel::<MessageRow>::default()));
    MODEL.with(|slot| *slot.borrow_mut() = Some(model.clone()));
    // Re-attached on every call: a window that was torn down comes back with an empty property.
    ui.set_messages(slint::ModelRc::from(model.clone()));
    model
}

/// Push the messages of the open thread.
/// Open the picker for the last message in the open thread, for the emulator leg's screenshot.
#[cfg(debug_assertions)]
fn probe_open_reaction(ui: &AppWindow, shared: &Arc<Mutex<AppState>>) {
    let target = match lock(shared) {
        Ok(state) => state
            .message_rows()
            .last()
            .map(|row| row.provider_id.to_string()),
        Err(_) => None,
    };
    let Some(target) = target else { return };
    ui.set_react_target(target.into());
    ui.set_react_open(true);
}

#[cfg(not(debug_assertions))]
fn probe_open_reaction(_ui: &AppWindow, _shared: &Arc<Mutex<AppState>>) {}

fn refresh_messages(ui: &AppWindow, shared: &Arc<Mutex<AppState>>) {
    // What the screen was last given, so a rebuild can tell "the same conversation again" from "a
    // message arrived". Every automatic path calls this - the poll, the sync, the fetch pass, the
    // resume - and before this it drew whether or not anything had changed, which on a phone is a
    // full relayout of the conversation each time and, with the screen bounce that used to follow
    // it, the pulsing he saw.
    thread_local! {
        static LAST_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static LAST_DRAWN: std::cell::RefCell<Option<(usize, String, usize, usize, u64)>> =
            const { std::cell::RefCell::new(None) };
    }
    let last_row_count = &LAST_ROWS;
    let (messages, emoji) = match lock(shared) {
        Ok(state) => {
            let channel = state
                .selected
                .as_ref()
                .and_then(|thread| state.threads.iter().find(|row| &row.id == thread))
                .map(|row| row.account.channel);
            let emoji: Vec<slint::SharedString> = channel
                .map(|channel| {
                    outbound::reaction_emoji_for(channel)
                        .iter()
                        .map(|emoji| (*emoji).into())
                        .collect()
                })
                .unwrap_or_default();
            (state.message_rows(), emoji)
        }
        Err(error) => {
            finish(ui, short_error(&error));
            return;
        }
    };
    // One line per rebuild: how many rows carry a picture and how many are still waiting on bytes.
    // Without it, "the row knew and the screen did not draw it" and "the row never knew" look the
    // same from a screenshot.
    let with_picture = messages.iter().filter(|row| row.has_image).count();
    // Two counts, because they answer two different questions: whether the row found a file, and
    // whether that file became pixels. A row that says "picture" but carries no pixels means the
    // decode produced nothing; a row with pixels that still draws nothing means the drawing is at
    // fault, and no amount of fetching will fix it.
    let with_pixels = messages
        .iter()
        .filter(|row| row.image.size().width > 0)
        .count();
    crate::bootlog::note(&format!(
        "media: rows rebuilt: {} row(s), {with_picture} with a picture, {with_pixels} with pixels",
        messages.len()
    ));
    // The identity of what is on screen: how many rows, which one is last, how many carry a
    // picture, and how many reactions the picker offers. If all four are the same as last time,
    // there is nothing to draw and this returns without touching the window.
    // A reaction changing is a reason to draw, and it changes none of the other three parts of this
    // signature: the row count is the same, the last message is the same, the pictures are the same.
    // Without the reactions in here, a reaction he sent was written to the store and never drawn -
    // which is exactly what he saw, and what looked like the app waiting for Telegram to echo it.
    let reactions_hash = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for row in &messages {
            row.id.hash(&mut hasher);
            row.reactions.hash(&mut hasher);
        }
        hasher.finish()
    };
    let signature = (
        messages.len(),
        messages
            .last()
            .map(|row| row.id.to_string())
            .unwrap_or_default(),
        messages.iter().filter(|row| row.has_image).count(),
        emoji.len(),
        reactions_hash,
    );
    // A conversation never legitimately becomes empty while it is on screen: an empty list is a
    // blank conversation, even for one frame, and his log showed the model emptied to zero and
    // refilled with thirty rows on every cycle. If there is nothing to draw, the model keeps what it
    // already has.
    if messages.is_empty() {
        if slint::Model::row_count(&messages_model(ui)) > 0 {
            crate::bootlog::note("media: model kept, there was nothing to draw");
        }
        return;
    }
    let changed = LAST_DRAWN.with(|slot| slot.borrow().as_ref() != Some(&signature));
    if !changed {
        return;
    }
    LAST_DRAWN.with(|slot| *slot.borrow_mut() = Some(signature));

    // A message that just arrived is at the bottom, and the bottom is where the view has to be. The
    // scroll binding is replaced the moment a person scrolls by hand, and after that it never
    // followed anything again - so a new message, with its picture, stayed below the fold until the
    // screen was entered again. Bumping this re-asserts the binding, and only when the list grew, so
    // a rebuild that changes nothing does not pull the view away from where he is reading.
    let grew = messages.len() > last_row_count.get();
    let was = last_row_count.get();
    last_row_count.set(messages.len());
    // The decision is made here, before the model is fed, and carried out by the interface once the
    // list has measured the new row. Writing the offset here instead was the bug: `thread-end-y` is
    // still the end of the list as it was a moment ago, so the ScrollView clamped the write back to
    // where the list already was and nothing moved. Only a list that grew, and only while he is at
    // the newest message, asks to follow.
    if grew && ui.get_at_end() {
        ui.set_follow_end(true);
        crate::bootlog::note(&format!(
            "ui: following the end after {was} -> {} row(s)",
            messages.len()
        ));
        // Insurance for the case where the content height does not change at all - a row pushed
        // before it has been measured - which would leave the flag set and the list short of the
        // end. One frame later, if it is still set, follow anyway and say that it was late.
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(48), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_follow_end() {
                    ui.set_follow_end(false);
                    let end = ui.get_thread_end_y();
                    ui.set_thread_scroll_y(end);
                    ui.set_at_end(true);
                    crate::bootlog::note(&format!(
                        "ui: followed the end late, to {end} (the content height never changed)"
                    ));
                }
            }
        });
    }
    // Feed the model, do not replace it. When the rows already on the glass are the beginning of the
    // new list, only the new ones are pushed, which notifies the view about those rows alone;
    // otherwise the whole list is set. Either way the view hears about rows rather than a property.
    let model = messages_model(ui);
    let shown = slint::Model::row_count(&model);
    let same_prefix = shown <= messages.len()
        && (0..shown).all(|index| {
            slint::Model::row_data(&model, index)
                .map(|row| row.id == messages[index].id)
                .unwrap_or(false)
        });
    // What was on the glass, so a row can be replaced in place instead of the whole list rebuilt.
    thread_local! {
        static DRAWN_ROWS: std::cell::RefCell<Vec<(String, bool, u32, String)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    // What makes a row different from the one on the glass: its id, whether it has a picture, how
    // many pixels that picture has, and the reaction line under it. The reactions were missing here,
    // so a reaction written to the store never replaced its row - the list was told the row was
    // unchanged and kept drawing the old one.
    let shape = |row: &MessageRow| {
        (
            row.id.to_string(),
            row.has_image,
            row.image.size().width,
            row.reactions.to_string(),
        )
    };
    let previous = DRAWN_ROWS.with(|slot| slot.borrow().clone());
    let same_rows = previous.len() == messages.len()
        && previous
            .iter()
            .zip(messages.iter())
            .all(|(was, now)| was.0 == now.id.as_str());
    let (action, added) = if same_rows {
        // The same messages, with pictures that have arrived since: only those rows are replaced.
        // Thirty rows rebuilt around one new picture is exactly what made him wait.
        let mut replaced = 0;
        for (index, row) in messages.iter().enumerate() {
            if previous[index].1 != row.has_image
                || previous[index].2 != row.image.size().width
                || previous[index].3 != row.reactions.as_str()
            {
                model.set_row_data(index, row.clone());
                replaced += 1;
            }
        }
        ("updated", replaced)
    } else if shown > 0 && same_prefix {
        let added = messages.len() - shown;
        for row in &messages[shown..] {
            model.push(row.clone());
        }
        ("pushed", added)
    } else {
        model.set_vec(messages.clone());
        ("set", messages.len())
    };
    DRAWN_ROWS.with(|slot| {
        *slot.borrow_mut() = messages.iter().map(shape).collect();
    });
    // Which model, and how many rows each of the two has. "The row is not in the list" and "the row
    // is in a list the window is not showing" look identical on a screenshot and are two different
    // bugs, so the log carries the identity of both the model the push landed on and the one the
    // window's property holds right now, with each one's row count and the window's last row.
    let window = ui.get_messages();
    let push_ptr = &*model as *const slint::VecModel<MessageRow> as usize;
    let window_ptr = window
        .as_any()
        .downcast_ref::<slint::VecModel<MessageRow>>()
        .map(|held| held as *const slint::VecModel<MessageRow> as usize)
        .unwrap_or(0);
    let window_rows = slint::Model::row_count(&window);
    let window_last = slint::Model::row_data(&window, window_rows.saturating_sub(1))
        .map(|row| row.id.to_string())
        .unwrap_or_default();
    crate::bootlog::note(&format!(
        "media: model {action} {added} row(s), {shown} -> {}, push model {push_ptr:#x} ({} rows), window model {window_ptr:#x} ({window_rows} rows, last {window_last}), on thread {:?} id {:?}",
        messages.len(),
        slint::Model::row_count(&model),
        std::thread::current().name().unwrap_or("unnamed"),
        std::thread::current().id()
    ));
    // The picker offers what the channel can send and nothing else, so a channel that cannot
    // react draws no control at all rather than one that fails.
    ui.set_react_emoji(ModelRc::new(VecModel::from(emoji)));
}

/// The channel picker's entries, with each provider's documented text limit.
fn channel_options() -> Vec<ChannelOption> {
    vec![
        ChannelOption {
            id: "whatsapp".into(),
            name: "WhatsApp".into(),
            note: "Cloud API, business number".into(),
            max_text: unified_channel_whatsapp::limits::MAX_TEXT_CHARS as i32,
        },
        ChannelOption {
            id: "messenger".into(),
            name: "Messenger".into(),
            note: "Page conversations".into(),
            max_text: unified_channel_messenger::limits::MAX_TEXT_CHARS as i32,
        },
        ChannelOption {
            id: "instagram".into(),
            name: "Instagram".into(),
            note: "Professional account DMs".into(),
            max_text: unified_channel_instagram::limits::MAX_TEXT_CHARS as i32,
        },
        ChannelOption {
            id: "tiktok".into(),
            name: "TikTok".into(),
            note: "Business Messaging, access on request".into(),
            max_text: unified_channel_tiktok::limits::MAX_TEXT_CHARS as i32,
        },
        ChannelOption {
            id: "telegram".into(),
            name: "Telegram".into(),
            note: "Bot API".into(),
            max_text: unified_channel_telegram::limits::MAX_TEXT_CHARS as i32,
        },
    ]
}

fn set_devices(ui: &AppWindow, rows: Vec<DeviceRow>) {
    ui.set_devices(ModelRc::new(VecModel::from(rows)));
}

/// Every word on the accounts screen, in one place so a translator can see the whole screen at
/// once and a reviewer can compare the two columns without hunting through the file.
struct AccountsCopy {
    title: &'static str,
    heading: &'static str,
    empty_heading: &'static str,
    empty_body: &'static str,
    add_heading: &'static str,
    channel_label: &'static str,
    provider_label: &'static str,
    provider_placeholder: &'static str,
    name_label: &'static str,
    name_placeholder: &'static str,
    relay_label: &'static str,
    relay_placeholder: &'static str,
    token_label: &'static str,
    token_placeholder: &'static str,
    secret_label: &'static str,
    secret_placeholder: &'static str,
    verify_label: &'static str,
    verify_placeholder: &'static str,
    save: &'static str,
    vault_heading: &'static str,
    vault_body: &'static str,
}

impl AccountsCopy {
    const EN: Self = Self {
        title: "Accounts",
        heading: "Linked accounts",
        empty_heading: "Nothing linked",
        empty_body: "Create the first account on this device with the relay URL and the deployment's bootstrap token, or join an account another device already created.",
        add_heading: "Add or update an account",
        channel_label: "Channel",
        provider_label: "Provider account id",
        provider_placeholder: "phone number id, Page id, bot id...",
        name_label: "Name on this device",
        name_placeholder: "Work WhatsApp",
        relay_label: "Relay URL",
        relay_placeholder: "https://relay.example.workers.dev",
        token_label: "Bootstrap token or provider token",
        token_placeholder: "stored sealed in the vault",
        secret_label: "App secret (Meta channels)",
        secret_placeholder: "only used to verify webhooks",
        verify_label: "Webhook verify token",
        verify_placeholder: "the string you gave the provider",
        save: "Save account",
        vault_heading: "Where the tokens live",
        vault_body: "Provider tokens stay on the device, sealed in the app vault. The relay only holds the account key it needs to seal incoming events, so sending goes straight from here to the provider.",
    };

    const AR: Self = Self {
        title: "الحسابات",
        heading: "الحسابات المربوطة",
        empty_heading: "مفيش حساب مربوط",
        empty_body: "اعمل أول حساب على الجهاز ده برابط السيرفر وتوكن التشغيل، أو انضم لحساب جهاز تاني عمله قبل كده.",
        add_heading: "ضيف حساب أو حدّثه",
        channel_label: "القناة",
        provider_label: "معرّف الحساب عند المزوّد",
        provider_placeholder: "رقم الموبايل، أو معرّف الصفحة، أو معرّف البوت...",
        name_label: "الاسم على الجهاز ده",
        name_placeholder: "واتساب الشغل",
        relay_label: "رابط السيرفر",
        relay_placeholder: "https://relay.example.workers.dev",
        token_label: "توكن التشغيل أو توكن المزوّد",
        token_placeholder: "متخزّن مقفول في الخزنة",
        secret_label: "سر التطبيق (قنوات ميتا)",
        secret_placeholder: "بيتستخدم بس للتحقق من الويب هوك",
        verify_label: "توكن التحقق من الويب هوك",
        verify_placeholder: "النص اللي ادّيته للمزوّد",
        save: "احفظ الحساب",
        vault_heading: "التوكنات بتتخزن فين",
        vault_body: "توكنات المزوّد بتفضل على الجهاز، مقفولة في خزنة التطبيق. السيرفر بيشيل بس مفتاح الحساب اللي بيحتاجه يقفل بيه الرسايل اللي داخلة، فالإرسال بيروح من هنا للمزوّد على طول.",
    };
}

/// Start the app: open the state, build the window, wire the callbacks.
pub fn run(data_dir: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    // Every step below says so, and a failure says which step it was. A phone that closes before
    // the first frame leaves nothing else behind: the Slint backend finishes the activity when this
    // function returns, so an error here looks exactly like the app being dismissed, and without
    // these lines there is no way to tell a failed store from a refused Keystore from a window that
    // could not be created.
    crate::bootlog::note(&format!("boot: data directory {}", data_dir.display()));
    crate::bootlog::note("boot: opening the store and the vault");
    let state = Arc::new(Mutex::new(AppState::boot(&data_dir).map_err(|error| {
        crate::bootlog::note(&format!("boot: failed opening the store or the vault: {error}"));
        error
    })?));
    crate::bootlog::note("boot: the store and the vault are open");
    // The review render can open with a query in the field, so the result state is reviewable
    // without a keyboard.
    if let Ok(query) = std::env::var("SEED_QUERY") {
        if let Ok(mut state) = lock(&state) {
            let _ = state.set_query(query);
        }
    }
    // The review render can be forced into either language, which is the only way to compare a
    // layout in English and in Arabic without changing his phone's settings. The interface language
    // otherwise comes from the store, which a fresh data directory seeds from the app's own default.
    if std::env::var("SEED_LANG").as_deref() == Ok("en") {
        if let Ok(mut state) = lock(&state) {
            state.rtl = false;
        }
    }
    // The review render can open the first conversation, so the draft card is reviewable without
    // a tap.
    // A debug build opens the reaction picker for the last message when the emulator leg starts the
    // app with `--es test_action open_picker`. It exists because Slint's Android backend publishes no
    // accessibility nodes, so the leg cannot find the control and tap it. In a release build
    // `probe::open_picker_requested` is compiled to a constant `false` and no intent is read.
    let seed_thread = std::env::var("SEED_THREAD").is_ok() || crate::probe::open_picker_requested();
    crate::bootlog::note("boot: creating the window");
    let ui = AppWindow::new().map_err(|error| {
        crate::bootlog::note(&format!("boot: failed creating the window: {error}"));
        error
    })?;
    crate::bootlog::note("boot: the window exists, filling it");
    // Registered before anything else: the window reports its insets from its own init, and a
    // callback with no handler is silently dropped.
    // The width question, answered by the running app instead of by argument. Two numbers per line:
    // the viewport the scroll view was given, and the content it laid out. Equal means the list fits;
    // content wider than the viewport is the clipping, and the difference is how much of it is off
    // the right edge.
    ui.on_report_widths(|viewport, content| {
        thread_local! {
            static LAST: std::cell::Cell<Option<(i32, i32)>> = const { std::cell::Cell::new(None) };
        }
        let pair = (viewport as i32, content as i32);
        if LAST.with(|slot| slot.get()) == Some(pair) {
            return;
        }
        LAST.with(|slot| slot.set(Some(pair)));
        crate::bootlog::note(&format!(
            "layout: viewport {viewport}px, content {content}px, difference {}px",
            content - viewport
        ));
    });
    ui.on_note_follow(|end, content_height| {
        crate::bootlog::note(&format!(
            "ui: followed the end to {end}, content height {content_height}"
        ));
    });
    ui.on_report_insets(|top, bottom, left, right| {
        crate::keyboard::log_safe_area(top, bottom, left, right);
    });

    // A review render can put the caret in the search field: it only exists while the field has
    // focus, and one defect was about where it paints.
    if std::env::var("PREVIEW_FOCUS").as_deref() == Ok("search") {
        ui.set_preview_focus_search(true);
    }
    ui.set_themes(ModelRc::new(VecModel::from(theme_layer::catalog())));
    {
        // The interface language is decided by the store, so it is read before the first frame.
        let rtl = crate::probe::force_rtl()
            || lock(&state).map(|state| state.rtl).unwrap_or(false);
        let channels = channel_options();
        let split = channels.len().min(3);
        let (first, rest) = channels.split_at(split);
        let (mut first, mut rest) = (first.to_vec(), rest.to_vec());
        // The rows are laid out left to right and Slint has no right-to-left direction, so in
        // Arabic each row is reversed: the first channel sits at the right edge, where an Arabic
        // reader starts, and the order continues leftwards into the second row.
        if rtl {
            first.reverse();
            rest.reverse();
        }
        ui.set_channels_row_one(ModelRc::new(VecModel::from(first)));
        ui.set_channels_row_two(ModelRc::new(VecModel::from(rest)));
        ui.set_channels(ModelRc::new(VecModel::from(channels)));
    }
    ui.set_pairing_qr(slint::Image::default());
    refresh(&ui, &state);
    if crate::probe::open_picker_requested() {
        probe_open_reaction(&ui, &state);
    }
    // The emulator leg cannot tap the scan button, and the scanner's camera path is where a class
    // its library never declared used to be reached. `open_scanner_requested` is a constant `false`
    // in a release build, so a stranger's intent cannot open the camera there.
    if crate::probe::open_scanner_requested() {
        crate::bootlog::note("probe: opening the camera scanner");
        crate::scanner::start();
    }
    // The keyboard is an inset Android knows about and Slint does not: the composer sits above it
    // and the list gets the rest. Polled rather than pushed, because the value arrives on a Java
    // thread and Slint properties belong to the event loop.
    {
        let weak = ui.as_weak();
        ui.on_poll_keyboard(move || {
            let Some(ui) = weak.upgrade() else { return };
            let scale = ui.window().scale_factor();
            // Asked of Android on every tick: a listener that never fires cannot be missed this way,
            // and the boot log carries a line whenever the number changes.
            let px = match crate::keyboard::read_ime_inset_px() {
                Some(px) => {
                    crate::keyboard::set_ime_inset(px);
                    px
                }
                None => crate::keyboard::ime_inset_px(),
            };
            let dp = if scale > 0.0 { px as f32 / scale } else { 0.0 };
            let theme = ui.global::<crate::Theme>();
            if (theme.get_keyboard_inset() - dp).abs() > 0.5 {
                theme.set_keyboard_inset(dp);
            }
        });
    }

    {
        // The UI thread's own check for photos that landed on the disk, driven by the timer in the
        // interface. Nothing here touches the network and nothing runs until a photo has arrived:
        // the only cost per tick is comparing one number.
        let weak = ui.as_weak();
        let shared = state.clone();
        let seen = std::rc::Rc::new(std::cell::Cell::new((0u64, 0u64)));
        let seen_landed = std::rc::Rc::new(std::cell::Cell::new(0u64));
        let announced = std::rc::Rc::new(std::cell::Cell::new(false));
        ui.on_poll_media(move || {
            let Some(ui) = weak.upgrade() else { return };
            SCREEN.store(ui.get_screen(), Ordering::SeqCst);
            if !announced.get() {
                announced.set(true);
                // A timer callback is dispatched by the event loop itself, so this is the interface
                // thread by definition. Every other line can be compared to this id.
                crate::bootlog::note(&format!(
                    "ui: timer tick on {:?} id {:?}",
                    std::thread::current().name().unwrap_or("unnamed"),
                    std::thread::current().id()
                ));
            }
            // Two things can leave the screen behind: a photo that landed while it was open, and a
            // screen that was drawn before the photo could be drawn. The first moves the counter;
            // the second only moves the cache. Watching both means the poll covers a stale view and
            // not only a fresh arrival.
            let (landed, cached, open_thread) = match lock(&shared) {
                Ok(state) => (
                    state.media_landed,
                    crate::media::cached_count(&state.media_dir),
                    state.selected.as_ref().map(|id| id.as_str().to_owned()),
                ),
                Err(_) => return,
            };
            let signature = (landed, cached as u64);
            if signature == seen.get() {
                return;
            }
            seen.set(signature);
            let Some(thread) = open_thread else { return };
            refresh(&ui, &shared);
            refresh_messages(&ui, &shared);
            // Proof that the list was rebuilt, separate from proof that the bytes arrived: the
            // download says "bytes -> path", this says the screen was redrawn after it.
            crate::bootlog::note(&format!(
                "media: repaint after {} photo(s) landed, {cached} in the cache, conversation {thread}",
                landed.saturating_sub(seen_landed.get())
            ));
            seen_landed.set(landed);
        });
    }

    // A Telegram webhook that never got registered - bad network, app closed at the wrong moment -
    // is retried once here, without the person typing the bot token again.
    crate::relay::register_missing_webhooks(state.clone());
    // The first pull of this launch, and then one every 45 seconds for as long as the app is up.
    // Before this, a launch pulled nothing at all: the only pull in the app sat behind a header
    // button the inbox screen does not draw, so a message that arrived while the app was closed
    // stayed invisible no matter how many times it was opened.
    sync_now(ui.as_weak(), state.clone(), "startup", false);
    // The persistent connection starts here, after the window exists: a nudge that arrives before
    // there is anything to repaint would be a pull with nowhere to put its result.
    crate::socket::start(state.clone());
    {
        let weak = ui.as_weak();
        let shared = state.clone();
        std::thread::spawn(move || {
            // A conversation open in front of him is worth asking about every eight seconds; the
            // inbox, every twenty; the app in the background, not at all - and the first pull after
            // it comes back happens immediately rather than waiting for a tick.
            let mut waited = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if !FOREGROUND.load(Ordering::SeqCst) {
                    waited = 0;
                    continue;
                }
                // The socket decides whether the timer asks at all. While it is up, the relay tells
                // the app the moment something is stored and this loop does nothing; the moment it
                // drops, the socket's own path pulls once and this loop takes over again.
                if !crate::socket::polling_needed() {
                    waited = 0;
                    continue;
                }
                let interval = if SCREEN.load(Ordering::SeqCst) == 1 { 8 } else { 20 };
                waited += 1;
                if waited >= interval {
                    waited = 0;
                    sync_now(weak.clone(), shared.clone(), "timer", false);
                }
            }
        });
    }
    if crate::probe::open_photo_requested() {
        crate::bootlog::note("probe: opening the photo picker");
        crate::scanner::pick_photo();
    }
    // The emulator leg can link an account and pull once, so the real app can be driven against a
    // relay on the build machine. `create_account_request` is a constant `None` in a release build.
    if let Some(request) = crate::probe::create_account_request() {
        probe_create_account(ui.as_weak(), state.clone(), request);
    }
    // The two-device leg: this device shows a ticket, or joins one another device minted.
    if crate::probe::open_pairing_requested() {
        probe_open_pairing(ui.as_weak(), state.clone());
    }
    if crate::probe::open_pairing_screen_requested() {
        crate::bootlog::note("probe: showing the pairing screen without minting");
        ui.set_screen(3);
    }
    if let Some(link) = crate::probe::join_link() {
        probe_join_pairing(ui.as_weak(), state.clone(), link);
    }
    // A scanned code and a pasted link are the same string and take the same path.
    {
        let weak = ui.as_weak();
        let shared = state.clone();
        let weak_for_problem = weak.clone();
        crate::scanner::on_scanned(Box::new(move |link: String| {
            join_from_link(weak.clone(), shared.clone(), link, "scan");
        }));
        // A picture that yielded no code says which of the two reasons it was, on the same status
        // line the join uses. Java chose the words.
        crate::scanner::on_problem(Box::new(move |message: String| {
            if let Some(ui) = weak_for_problem.upgrade() {
                finish(&ui, message);
            }
        }));
        // The leg's stub takes the same route a camera result takes: the activity's Java method,
        // then JNI, then the handler above.
        if let Some(link) = crate::probe::scan_stub() {
            crate::scanner::deliver_via_activity(link);
        }
        // The emulator leg cannot work a photo picker, so it hands the decode a path instead. The
        // decode itself is the same one the picker's result goes through.
        if let Some(path) = crate::probe::decode_image_path() {
            crate::bootlog::note(&format!("probe: decoding the picture at {path}"));
            crate::scanner::decode_image(path);
        }
        if let Some(name) = crate::probe::decode_asset_name() {
            crate::bootlog::note(&format!("probe: decoding the asset {name}"));
            crate::scanner::decode_asset(name);
        }
    }
    if seed_thread {
        // Open the first conversation before the first frame, so a render can show the draft card.
        let opened = match lock(&state) {
            Ok(mut state) => {
                let first = state.threads.first().map(|thread| thread.id.clone());
                if let Some(id) = &first {
                    state.selected = Some(id.clone());
                }
                first
            }
            Err(_) => None,
        };
        if opened.is_some() {
            refresh_messages(&ui, &state);
            refresh(&ui, &state);
            ui.set_screen(1);
            // A review render leaves the same trail a real visit does, so the restore path can be
            // exercised by starting the app again without SEED_THREAD.
            if let Ok(mut state) = lock(&state) {
                let _ = state.remember_place(1, ui.get_draft().as_str());
            }
        }
    }
    // Hand the Android back gesture a way into the app. Without this, Slint's backend finishes the
    // activity on every back press, because nothing in the UI accepts a key event, and from a
    // thread that looks like the app throwing the work away.
    #[cfg(target_os = "android")]
    {
        // Mutex, not OnceLock: the window is recreated after every teardown, and a Weak kept from
        // the first start points at a dead component. That was the whole bug behind "back works
        // once, then exits the app": the handler was reading a window that no longer existed, so
        // it believed the screen was the inbox whatever was actually drawn.
        static BACK_UI: std::sync::Mutex<Option<slint::Weak<AppWindow>>> =
            std::sync::Mutex::new(None);
        static BACK_STATE: std::sync::Mutex<Option<Arc<Mutex<AppState>>>> =
            std::sync::Mutex::new(None);
        if let Ok(mut slot) = BACK_UI.lock() {
            *slot = Some(ui.as_weak());
        }
        if let Ok(mut slot) = LIVE_UI.lock() {
            *slot = Some(ui.as_weak());
        }
        if let Ok(mut slot) = LIVE_STATE.lock() {
            *slot = Some(state.clone());
        }
        if let Ok(mut slot) = BACK_STATE.lock() {
            *slot = Some(state.clone());
        }
        let _ = i_slint_backend_android_activity::BACK_HANDLER.set(|| {
            // One line, one shape, always with the screen in it, including when the window cannot
            // be reached: a second log format is a second thing for the next reader to learn.
            let ui = BACK_UI
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().and_then(|weak| weak.upgrade()));
            let shared = BACK_STATE.lock().ok().and_then(|slot| slot.clone());
            let (Some(ui), Some(shared)) = (ui, shared) else {
                eprintln!("back: screen=unknown handled=false going=nothing place=not saved");
                return false;
            };
            back_one_level(&ui, &shared)
        });
    }

    // Come back to where the person was. The activity is torn down and rebuilt under them, and
    // nothing on the Android side saves this because the app has no Java, so the place is read from
    // the store and applied before the first frame: no flash of the inbox first.
    let (place_screen, place_draft) = lock(&state)
        .map(|mut state| state.restore_place())
        .unwrap_or((SCREEN_INBOX, String::new()));
    if !place_draft.is_empty() {
        ui.set_draft(place_draft.as_str().into());
    }
    match place_screen {
        SCREEN_THREAD => {
            refresh_messages(&ui, &state);
            refresh(&ui, &state);
            // Through go(), like every other transition: one function sets the drawn screen, the
            // back handler's view of it, and the stored place, so the three cannot disagree.
            go(&ui, &state, SCREEN_THREAD);
        }
        SCREEN_ACCOUNTS | SCREEN_PAIRING | SCREEN_SETTINGS | SCREEN_DEVICES => {
            go(&ui, &state, place_screen);
        }
        _ => {}
    }
    // What the window is actually showing, next to what the restore asked for. A line that only
    // reported the attempt would look identical whether or not it landed, and this is the one
    // feature whose failure the person sees before we do.
    eprintln!(
        "restore: applied screen={} shown={} thread={}",
        place_screen,
        ui.get_screen(),
        lock(&state)
            .ok()
            .and_then(|state| state.selected.as_ref().map(|id| id.as_str().to_owned()))
            .unwrap_or_else(|| "none".to_owned())
    );
    // The composer keeps its text as it is typed, so a teardown mid-sentence does not lose it.
    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_draft_edited(move |_text| {
            let Some(ui) = weak.upgrade() else { return };
            if let Ok(mut state) = lock(&shared) {
                if let Err(error) = state.remember_place(ui.get_screen(), ui.get_draft().as_str()) {
                    eprintln!("error: ui place not saved: {error}");
                }
            }
        });
    }
    // A review render sets the window size explicitly. The desktop build otherwise opens at its
    // preferred 400x800 whatever the screen behind it is, and the whole point of the render is to
    // see what fits at a phone's width.
    if let (Ok(width), Ok(height)) = (
        std::env::var("PREVIEW_WIDTH"),
        std::env::var("PREVIEW_HEIGHT"),
    ) {
        if let (Ok(width), Ok(height)) = (width.parse::<u32>(), height.parse::<u32>()) {
            ui.window()
                .set_size(slint::PhysicalSize::new(width, height));
        }
    }
    // A review render can empty the inbox on purpose, which is the only way to photograph the
    // empty state: the app seeds the sample data on a first run, so a fresh data directory is not
    // empty.
    if std::env::var("PREVIEW_EMPTY").is_ok() {
        if let Ok(mut state) = lock(&state) {
            let _ = state.clear_sample();
        }
        refresh(&ui, &state);
    }
    // The review render can open any screen directly: 2 accounts, 3 pairing, 4 settings,
    // 5 devices. Same idea as SEED_THREAD above, and the only way to photograph the accounts
    // screen without a phone and a finger.
    if let Ok(screen) = std::env::var("SEED_SCREEN") {
        if let Ok(screen) = screen.trim().parse::<i32>() {
            ui.set_screen(screen);
        }
    }
    ui.set_image_test(crate::media::test_square(96));
    // The interface thread names itself once, with its id: the event loop runs callbacks on a thread
    // whose name is not "main" on this backend, and comparing names proved nothing. Comparing ids
    // does.
    crate::bootlog::note(&format!(
        "ui: interface thread is {:?} id {:?}",
        std::thread::current().name().unwrap_or("unnamed"),
        std::thread::current().id()
    ));

    // The design settings live in the store's meta table; they are applied before the first frame.
    match lock(&state).map(|state| state.store.ui_settings()) {
        Ok(Ok(settings)) => theme_layer::apply_settings(&ui, &settings),
        Ok(Err(error)) => note(&ui, short_error(&error)),
        Err(error) => note(&ui, short_error(&error)),
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_set_read_receipts(move |on| {
            let Some(ui) = weak.upgrade() else { return };
            let saved = match lock(&shared) {
                Ok(state) => match state.store.ui_settings() {
                    Ok(settings) if settings.read_receipts == on => {
                        // Already what he asked for. Writing it again would log again, and his log
                        // has sixteen "now on/off" lines in two seconds that nobody tapped.
                        crate::bootlog::note("receipt: unchanged, nothing written");
                        ui.set_read_receipts(on);
                        return;
                    }
                    Ok(mut settings) => {
                        settings.read_receipts = on;
                        state
                            .store
                            .save_ui_settings(&settings)
                            .map_err(|error| AppError::Other(error.to_string()))
                    }
                    Err(error) => Err(AppError::Other(error.to_string())),
                },
                Err(error) => Err(error),
            };
            match saved {
                Ok(()) => {
                    ui.set_read_receipts(on);
                    crate::bootlog::note(&format!(
                        "receipt: read receipts are now {}",
                        if on { "on" } else { "off" }
                    ));
                }
                Err(error) => note(&ui, short_error(&error)),
            }
        });
    }

    // --- navigation -----------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_open_thread(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let thread = ThreadId::new(id.to_string());
            let was_open = match lock(&shared) {
                Ok(state) => state.selected.as_ref() == Some(&thread),
                Err(_) => false,
            };
            match lock(&shared) {
                Ok(mut state) => {
                    state.selected = Some(thread.clone());
                    if let Err(error) = state.mark_selected_read() {
                        finish(&ui, short_error(&error));
                    }
                }
                Err(error) => finish(&ui, short_error(&error)),
            }
            // Opening a conversation shows its newest message, which is the end of the list.
            ui.set_follow_end(true);
            refresh_messages(&ui, &shared);
            refresh(&ui, &shared);
            // The same two numbers again, at the moment the conversation is built. Read against the
            // push line, they answer one question: is the window showing the list the push lands on?
            {
                let window = ui.get_messages();
                let rows = slint::Model::row_count(&window);
                let window_ptr = window
                    .as_any()
                    .downcast_ref::<slint::VecModel<MessageRow>>()
                    .map(|held| held as *const slint::VecModel<MessageRow> as usize)
                    .unwrap_or(0);
                let first = slint::Model::row_data(&window, 0)
                    .map(|row| row.id.to_string())
                    .unwrap_or_default();
                let last = slint::Model::row_data(&window, rows.saturating_sub(1))
                    .map(|row| row.id.to_string())
                    .unwrap_or_default();
                crate::bootlog::note(&format!(
                    "ui: conversation built for {thread}, window model {window_ptr:#x} with {rows} row(s), first {first}, last {last}"
                ));
            }
            // He has read this conversation. Whether the other side hears about it is the setting's
            // call, resolved in the store, and the log says which way it went.
            {
                let shared = shared.clone();
                let thread = thread.as_str().to_owned();
                runtime::spawn(async move {
                    crate::receipts::report_read(shared, thread).await;
                });
            }
            // A conversation with a photo whose bytes are not here yet fetches them when it is
            // opened, not only when something new arrives: the photos already in the inbox are the
            // ones a person is most likely to look at first. Opening the conversation that is
            // already open is not an event - his log had 123 "opening" lines, most of them finding
            // nothing - so the pass is skipped when it is the same conversation.
            let already_open = was_open;
            if !already_open {
                let weak = weak.clone();
                let shared = shared.clone();
                let thread = thread.as_str().to_owned();
                runtime::spawn(async move {
                    // Each file that lands redraws the conversation at once.
                    let notify_weak = weak.clone();
                    let notify_shared = shared.clone();
                    let on_landed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                        let weak = notify_weak.clone();
                        let shared = notify_shared.clone();
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            refresh_messages(&ui, &shared);
                        });
                    });
                    let arrived = crate::media::fetch_missing_notifying(
                        shared.clone(),
                        thread.clone(),
                        "opening",
                        on_landed,
                    )
                    .await;
                    // Redraw even when this pass fetched nothing. His log said "0 to fetch, 3
                    // already here" and the bubbles still showed the attachment label: the bytes
                    // were on the disk while the screen had been drawn before they could be drawn.
                    // So the open path redraws once when the pass is done, and twice more shortly
                    // after, which is when a picture Slint has not finished decoding turns into
                    // pixels.
                    // One redraw, when the pass is done. It draws only if the rows changed, so a
                    // pass that fetched nothing costs a database read and no relayout.
                    redraw_after_opening(&weak, &shared, &thread, arrived, None);
                });
            }
            go(&ui, &shared, SCREEN_THREAD);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        // The Android back gesture is answered by the backend hook below, not by a UI callback:
        // Slint only offers key handlers on elements, and the window root is not one.
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_back(move || {
            let Some(ui) = weak.upgrade() else { return };
            // The same function the hardware back gesture uses, so the two cannot drift.
            back_one_level(&ui, &shared);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_open_accounts(move || {
            let Some(ui) = weak.upgrade() else { return };
            refresh(&ui, &shared);
            go(&ui, &shared, SCREEN_ACCOUNTS);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_open_pairing(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_pairing_payload("".into());
            ui.set_pairing_code("".into());
            ui.set_pairing_qr(slint::Image::default());
            ui.set_claim_payload("".into());
            refresh(&ui, &shared);
            go(&ui, &shared, SCREEN_PAIRING);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_open_settings(move || {
            let Some(ui) = weak.upgrade() else { return };
            refresh(&ui, &shared);
            go(&ui, &shared, SCREEN_SETTINGS);
        });
    }

    // --- sending --------------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        let weak_react = ui.as_weak();
        let shared_react = state.clone();
        ui.on_react(move |provider_id, emoji| {
            let Some(ui) = weak_react.upgrade() else {
                return;
            };
            let thread = match lock(&shared_react) {
                Ok(state) => state.selected.clone(),
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            let Some(thread) = thread else {
                finish(&ui, "Open a conversation first.");
                return;
            };
            let provider_id = provider_id.to_string();
            let emoji = emoji.to_string();
            let weak = weak_react.clone();
            let shared = shared_react.clone();
            let emoji_for_log = emoji.clone();
            let provider_for_log = provider_id.clone();
            runtime::spawn(async move {
                // An empty name is the picker saying "take mine away", not an emoji to send.
                let chosen = if emoji.is_empty() { None } else { Some(emoji) };
                let result =
                    outbound::send_reaction(shared.clone(), thread, provider_id, chosen).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok(()) => refresh_messages(&ui, &shared),
                        Err(error) => {
                            // Named for what it is: this line used to say "the create failed",
                            // copied from the account form, so a refused reaction read like a
                            // broken account. The provider's own words are in the error.
                            crate::bootlog::note(&format!(
                                "react: the provider refused {emoji_for_log} on {provider_for_log}: {error}"
                            ));
                            finish(
                                &ui,
                                phrase(
                                    "مش قادر أبعت التفاعل. التفاصيل في السجل.",
                                    "Could not send the reaction. Details in the log.",
                                ),
                            );
                        }
                    }
                });
            });
        });

        ui.on_send(move || {
            let Some(ui) = weak.upgrade() else { return };
            let text = ui.get_draft().to_string();
            if text.trim().is_empty() {
                return;
            }
            let thread = match lock(&shared) {
                Ok(state) => state.selected.clone(),
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            let Some(thread) = thread else {
                finish(&ui, "Open a conversation first.");
                return;
            };
            ui.set_draft("".into());
            // The row goes into the conversation before anything is sent, so what the person typed
            // appears where they typed it and the network catches up underneath. Waiting for the
            // provider - and then for the relay push - before drawing it is what made a send feel
            // slow: two round trips sat between the tap and the bubble.
            let pending = match outbound::prepare_send(shared.clone(), thread, text) {
                Ok(pending) => pending,
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            refresh_messages(&ui, &shared);
            refresh(&ui, &shared);
            let Some(pending) = pending else {
                finish(&ui, phrase("اتبعت.", "Sent."));
                return;
            };
            finish(&ui, String::new());

            let weak = weak.clone();
            let shared = shared.clone();
            runtime::spawn(async move {
                let result = outbound::finish_send(shared.clone(), pending).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    refresh_messages(&ui, &shared);
                    refresh(&ui, &shared);
                    match result {
                        Ok(()) => finish(&ui, phrase("اتبعت.", "Sent.")),
                        Err(error) => finish(&ui, short_error(&error)),
                    }
                });
            });
        });
    }

    {
        // The folder strip. Selecting a folder only changes what the list shows, so this is a
        // state change and a refresh, with no network and no database write.
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_search_changed(move |query| {
            let Some(ui) = weak.upgrade() else { return };
            match lock(&shared) {
                Ok(mut state) => {
                    if let Err(error) = state.set_query(query.to_string()) {
                        finish(&ui, short_error(&error));
                        return;
                    }
                }
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            }
            refresh(&ui, &shared);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_select_folder(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            match lock(&shared) {
                Ok(mut state) => {
                    state.folder = id.to_string();
                }
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            }
            refresh(&ui, &shared);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_mark_read(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let thread = ThreadId::new(id.to_string());
            if let Ok(state) = lock(&shared) {
                if let Err(error) = state.store.mark_read(&thread) {
                    finish(&ui, short_error(&error));
                    return;
                }
            }
            refresh(&ui, &shared);
        });
    }

    // --- accounts -------------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        ui.on_select_channel(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_form_channel(id);
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_add_account(move || {
            let Some(ui) = weak.upgrade() else { return };
            let channel = ui.get_form_channel().to_string();
            let external_id = ui.get_form_external_id().trim().to_owned();
            let display_name = ui.get_form_label().trim().to_owned();
            let relay_url = ui.get_form_relay_url().trim().to_owned();
            // One token field, two meanings: on the create path it is the deployment's bootstrap
            // token, and on the attach path it is the provider token for an account that was
            // already linked by QR.
            let token_field = ui.get_form_token().trim().to_owned();
            let app_secret = ui.get_form_secret().trim().to_owned();
            let verify_token = ui.get_form_verify().trim().to_owned();

            if external_id.is_empty() {
                finish(&ui, "Fill in the account id the provider gave you.");
                return;
            }
            let display_name = if display_name.is_empty() {
                format!("{channel} {external_id}")
            } else {
                display_name
            };

            let credentials = Credentials {
                channel: channel.clone(),
                external_id: external_id.clone(),
                display_name: display_name.clone(),
                access_token: token_field.clone(),
                app_secret,
                verify_token,
                send_url: String::new(),
            };

            // Two paths: a new account on the relay, or credentials for one this device already
            // linked by QR.
            // Case-insensitive: the provider id is a label this app and the relay carry, not a
            // credential, and a person who types "Telegram-bot" means the same account as
            // "telegram-bot". The stored spelling wins, so the session keeps the id the relay has.
            let existing = lock(&shared).ok().and_then(|state| {
                state
                    .sessions
                    .values()
                    .find(|session| {
                        session.record.credentials.external_id.eq_ignore_ascii_case(&external_id)
                    })
                    .map(|session| {
                        (
                            session.record.account_id.clone(),
                            session.record.credentials.external_id.clone(),
                        )
                    })
            });

            if let Some((account_id, stored_external_id)) = existing {
                let mut credentials = credentials;
                credentials.external_id = stored_external_id;
                let channel_for_webhook = credentials.channel.clone();
                crate::bootlog::note(&format!(
                    "account form: saving credentials for {} on account {account_id}",
                    credentials.channel
                ));
                credentials.display_name = display_name;
                let result =
                    relay::attach_credentials(shared.clone(), account_id.clone(), credentials);
                match result {
                    Ok(()) => {
                        refresh(&ui, &shared);
                        if channel_for_webhook == "telegram" {
                            // A bot's updates do not say which bot they arrived at, so Telegram has
                            // to be told to deliver them to this account's own URL. The token this
                            // device just saved does that once; the relay keeps none of it.
                            finish(
                                &ui,
                                phrase(
                                    "التوكن اتحفظ. بنسجّل الويب هوك مع تيليجرام...",
                                    "Token saved. Registering the webhook with Telegram...",
                                ),
                            );
                            let weak = weak.clone();
                            let shared = shared.clone();
                            let account_for_hook = account_id.clone();
                            runtime::spawn(async move {
                                let outcome =
                                    relay::register_telegram_webhook(shared.clone(), account_for_hook)
                                        .await;
                                let _ = slint::invoke_from_event_loop(move || {
                                    let Some(ui) = weak.upgrade() else { return };
                                    match outcome {
                                        Ok(url) => finish(
                                            &ui,
                                            phrase(
                                                &format!("تمام. تيليجرام هيبعت رسايل البوت على {url}"),
                                                &format!("Done. Telegram will deliver this bot's messages to {url}"),
                                            ),
                                        ),
                                        Err(error) => finish(&ui, short_error(&error)),
                                    }
                                });
                            });
                        } else {
                            finish(&ui, "Credentials saved on this device.");
                        }
                    }
                    Err(error) => {
                        crate::bootlog::note(&format!("account form: the save failed: {error}"));
                        finish(&ui, short_error(&error));
                    }
                }
                return;
            }

            if !relay_url_is_acceptable(&relay_url) {
                finish(&ui, "The relay URL must start with https://");
                return;
            }
            if token_field.is_empty() {
                finish(
                    &ui,
                    "A bootstrap token is needed to create an account on the relay.",
                );
                return;
            }

            ui.set_busy(true);
            crate::bootlog::note(&format!(
                "account form: no account on this device has the provider id {external_id}, so this is a create"
            ));
            note(&ui, "Creating the account...");
            let weak = weak.clone();
            let shared = shared.clone();
            let label = device_label();
            runtime::spawn(async move {
                let result = relay::create_account(
                    shared.clone(),
                    relay_url,
                    token_field,
                    channel,
                    external_id,
                    display_name,
                    label,
                )
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok(message) => {
                            refresh(&ui, &shared);
                            finish(&ui, message);
                        }
                        Err(error) => finish(&ui, short_error(&error)),
                    }
                });
            });
        });
    }

    // --- pairing --------------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_start_pairing(move || {
            let Some(ui) = weak.upgrade() else { return };
            let account = match lock(&shared) {
                Ok(state) => chosen_account(&state),
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            let Some(account) = account else {
                finish(
                    &ui,
                    phrase(
                        "الجهاز ده مش مربوط بحساب لسه. اربط حساب من شاشة الحسابات الأول، وبعدها اعرض كود الاقتران.",
                        "This device has no linked account yet. Link one on the accounts screen first, then show a pairing code.",
                    ),
                );
                return;
            };
            ui.set_busy(true);
            note(
                &ui,
                phrase(
                    "بنطلب كود اقتران من السيرفر...",
                    "Asking the relay for a pairing code...",
                ),
            );

            let weak = weak.clone();
            let shared = shared.clone();
            runtime::spawn(async move {
                let result = relay::start_pairing(shared, account).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok((payload, code)) => match qr::render(&payload) {
                            Ok(image) => {
                                ui.set_pairing_code(code.into());
                                ui.set_pairing_payload(payload.into());
                                ui.set_pairing_qr(image);
                                finish(
                                    &ui,
                                    phrase(
                                        "اكتب الكود ده على الكمبيوتر، أو اقراه بكاميرا جهاز تاني.",
                                        "Type this on the computer, or scan it on another phone.",
                                    ),
                                );
                            }
                            Err(error) => {
                                ui.set_pairing_code(code.into());
                                ui.set_pairing_payload(payload.into());
                                finish(&ui, short_error(&error));
                            }
                        },
                        Err(error) => finish(&ui, short_error(&error)),
                    }
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_scan_qr(move || {
            // The camera opens and the result arrives through the activity; nothing here waits.
            crate::scanner::start();
        });
        // A code that is already a picture on the phone: the picker opens, the picture is read on
        // the device, and a decoded string takes the same join path a scan does.
        ui.on_pick_photo(move || {
            crate::scanner::pick_photo();
        });
        ui.on_claim_pairing(move || {
            let Some(ui) = weak.upgrade() else { return };
            let payload = ui.get_claim_payload().trim().to_owned();
            if payload.is_empty() {
                finish(&ui, phrase("الصق كود الاقتران الأول.", "Paste the pairing code first."));
                return;
            }
            ui.set_busy(true);
            note(&ui, "Joining the account...");

            let weak = weak.clone();
            let shared = shared.clone();
            let label = device_label();
            runtime::spawn(async move {
                let result = relay::claim_pairing(shared.clone(), payload, label).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok(message) => {
                            refresh(&ui, &shared);
                            finish(&ui, message);
                        }
                        Err(error) => finish(&ui, short_error(&error)),
                    }
                });
            });
        });
    }

    // --- devices --------------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_open_devices(move || {
            let Some(ui) = weak.upgrade() else { return };
            go(&ui, &shared, SCREEN_DEVICES);
            let account = match lock(&shared) {
                Ok(state) => chosen_account(&state),
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            let Some(account) = account else {
                finish(&ui, "No account is linked yet.");
                return;
            };
            ui.set_busy(true);
            note(&ui, "Loading devices...");

            let weak = weak.clone();
            let shared = shared.clone();
            runtime::spawn(async move {
                let result = relay::devices(shared.clone(), account).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok((devices, current)) => {
                            let rows = match lock(&shared) {
                                Ok(state) => state.device_rows(&current, devices),
                                Err(error) => {
                                    finish(&ui, short_error(&error));
                                    return;
                                }
                            };
                            set_devices(&ui, rows);
                            finish(&ui, "Revoking a device rotates the account key.");
                        }
                        Err(error) => finish(&ui, short_error(&error)),
                    }
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_revoke_device(move |device_id| {
            let Some(ui) = weak.upgrade() else { return };
            let account = match lock(&shared) {
                Ok(state) => chosen_account(&state),
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            let Some(account) = account else {
                finish(&ui, "No account is linked yet.");
                return;
            };
            let device_id = device_id.to_string();
            ui.set_busy(true);
            note(&ui, "Revoking...");

            let weak = weak.clone();
            let shared = shared.clone();
            runtime::spawn(async move {
                let result = relay::revoke_device(shared.clone(), account.clone(), device_id).await;
                let after = relay::devices(shared.clone(), account).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok(version) => {
                            if let Ok((devices, current)) = after {
                                if let Ok(state) = lock(&shared) {
                                    set_devices(&ui, state.device_rows(&current, devices));
                                }
                            }
                            finish(
                                &ui,
                                format!("Revoked. Account key is now version {version}."),
                            );
                        }
                        Err(error) => finish(&ui, short_error(&error)),
                    }
                });
            });
        });
    }

    // --- appearance -----------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_select_theme(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let mode = ui.get_theme_mode();
            let selection = match ThemeSelection::new(id.to_string(), mode_from(mode)) {
                Ok(selection) => selection,
                Err(error) => {
                    finish(&ui, short_error(&error));
                    return;
                }
            };
            let result = match lock(&shared) {
                Ok(mut state) => state.set_theme(selection.clone()),
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => {
                    refresh(&ui, &shared);
                    finish(&ui, "Theme saved.");
                }
                Err(error) => finish(&ui, short_error(&error)),
            }
        });
    }

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        ui.on_set_mode(move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let result = match lock(&shared) {
                Ok(mut state) => state.set_mode(index),
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => refresh(&ui, &shared),
                Err(error) => finish(&ui, short_error(&error)),
            }
        });
    }

    // --- sync -----------------------------------------------------------------------------

    {
        let weak = ui.as_weak();
        let shared = state.clone();
        let weak_load = weak.clone();
        let shared_load = shared.clone();
        let weak_clear = weak.clone();
        let shared_clear = shared.clone();
        // Approving a draft sends its words. The draft is marked approved before the send, so a
        // second tap cannot send the same reply twice; it is marked sent only when the send
        // succeeded, so a failure leaves something a person can see and retry.
        let weak_approve = ui.as_weak();
        let shared_approve = state.clone();
        ui.on_draft_approve(move || {
            let Some(ui) = weak_approve.upgrade() else {
                return;
            };
            let (thread, draft) = match lock(&shared_approve) {
                Ok(mut state) => {
                    let Some(thread) = state.selected.clone() else {
                        return;
                    };
                    match state.approve_draft(thread.as_str()) {
                        Ok((draft_id, body)) => (thread, (draft_id, body)),
                        Err(error) => {
                            note(&ui, short_error(&error));
                            return;
                        }
                    }
                }
                Err(error) => {
                    note(&ui, short_error(&error));
                    return;
                }
            };

            ui.set_busy(true);
            note(&ui, "Sending the approved reply...");
            let weak = weak_approve.clone();
            let shared = shared_approve.clone();
            runtime::spawn(async move {
                let result =
                    outbound::send_text(shared.clone(), thread.clone(), draft.1.clone()).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    match result {
                        Ok(()) => {
                            if let Ok(state) = lock(&shared) {
                                let _ = state.mark_draft_sent(&draft.0);
                            }
                            refresh(&ui, &shared);
                            refresh_messages(&ui, &shared);
                            finish(&ui, "Sent.");
                        }
                        Err(error) => {
                            // Back to pending: the words are still the person's to send or drop.
                            if let Ok(state) = lock(&shared) {
                                let _ = state.store.set_draft_status(&draft.0, "pending_approval");
                            }
                            refresh(&ui, &shared);
                            finish(&ui, short_error(&error));
                        }
                    }
                });
            });
        });

        let weak_reject = ui.as_weak();
        let shared_reject = state.clone();
        ui.on_draft_reject(move || {
            let Some(ui) = weak_reject.upgrade() else {
                return;
            };
            if let Ok(mut state) = lock(&shared_reject) {
                if let Some(thread) = state.selected.clone() {
                    if let Err(error) = state.reject_draft(thread.as_str()) {
                        note(&ui, short_error(&error));
                    }
                }
            }
            refresh(&ui, &shared_reject);
            refresh_messages(&ui, &shared_reject);
        });

        ui.on_load_sample(move || {
            let Some(ui) = weak_load.upgrade() else {
                return;
            };
            // This handler used to take the state lock and then call refresh while still holding
            // it. refresh locks the same mutex, a std::sync::Mutex does not let one thread in
            // twice, and so the UI thread waited on itself for good: the system killed the app
            // for not responding, which looks exactly like a crash from the outside.
            //
            // The work now runs on a worker, and the guard is taken and dropped there, so the
            // thread that draws never waits behind the seed. Seeding is not trivial: four account
            // keys go through the Android Keystore and thirty-odd rows go into the store.
            ui.set_busy(true);
            note(&ui, phrase("بجيب بيانات التجربة…", "Loading sample data…"));
            let shared = shared_load.clone();
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let failure = match lock(&shared) {
                    Ok(mut state) => state.load_sample().err().map(|error| short_error(&error)),
                    Err(error) => Some(short_error(&error)),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    refresh(&ui, &shared);
                    finish(&ui, failure.unwrap_or_default());
                });
            });
        });
        ui.on_clear_sample(move || {
            let Some(ui) = weak_clear.upgrade() else {
                return;
            };
            match lock(&shared_clear) {
                Ok(mut state) => match state.clear_sample() {
                    // Removing the sample data is a normal action, not news: the screen emptying is
                    // the whole confirmation.
                    Ok(_removed) => note(&ui, String::new()),
                    Err(error) => note(&ui, short_error(&error)),
                },
                Err(error) => note(&ui, short_error(&error)),
            }
            refresh(&ui, &shared_clear);
            refresh_messages(&ui, &shared_clear);
        });

        ui.on_refresh({
            let weak = weak.clone();
            let shared = shared.clone();
            move || sync_now(weak.clone(), shared.clone(), "refresh", true)
        });
    }

    // What this device calls itself, and what the window actually came up as. Both go to the log
    // once: a phone's own numbers end the guessing about widths.
    let app_language = lock(&state)
        .map(|state| if state.rtl { "ar" } else { "en" })
        .unwrap_or("ar");
    crate::keyboard::log_device(app_language);
    {
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    let size = ui.window().size();
                    let scale = ui.window().scale_factor();
                    eprintln!(
                        "window: {:.0}x{:.0} dp ({}x{} px, scale {:.2})",
                        size.width as f32 / scale,
                        size.height as f32 / scale,
                        size.width,
                        size.height,
                        scale
                    );
                }
            });
        });
    }
    // The last line before the event loop and the first one after it: a phone that closes with
    // nothing drawn is either dying inside the loop or never getting there, and these two lines are
    // what tells them apart.
    crate::bootlog::note("app: window filled, handlers registered, entering the event loop");
    let outcome = ui.run();
    match &outcome {
        Ok(()) => crate::bootlog::note("app: the event loop returned Ok"),
        Err(error) => {
            crate::bootlog::note(&format!("app: the event loop returned an error: {error}"))
        }
    }
    outcome?;
    Ok(())
}

fn mode_from(index: i32) -> ThemeMode {
    theme_layer::mode_from_index(index)
}

/// What this device calls itself in the device list.
fn device_label() -> String {
    std::env::var("UNIFIED_INBOX_DEVICE_LABEL").unwrap_or_else(|_| "Android".to_owned())
}

/// Whether the relay address the form was given may be used.
///
/// A release build only ever talks to https, because a device token and every stored message cross
/// that connection. A debug build also accepts the loopback addresses a development relay listens
/// on, so the emulator leg can drive the real app against a relay running on the build machine. The
/// exception is compiled out of a release build, not hidden behind a setting.
fn relay_url_is_acceptable(relay_url: &str) -> bool {
    if relay_url.starts_with("https://") {
        return true;
    }
    if !cfg!(debug_assertions) {
        return false;
    }
    let local = ["http://10.0.2.2:", "http://127.0.0.1:", "http://localhost:"];
    local.iter().any(|prefix| relay_url.starts_with(prefix))
}

/// Link the account the emulator leg asked for, pull once, and refresh the screen.
///
/// This is the same path the account form takes; the only difference is where the values came from.
/// Everything it prints is for the log, which is what the leg reads when it fails.
fn probe_create_account(
    ui: slint::Weak<AppWindow>,
    shared: Arc<Mutex<AppState>>,
    request: crate::probe::CreateAccountRequest,
) {
    runtime::spawn(async move {
        // Kept for the thread lookup below: `create_account` takes the URL by value.
        let relay_url = request.relay_url.clone();
        match relay::create_account(
            shared.clone(),
            request.relay_url,
            request.bootstrap_token,
            request.channel,
            request.external_id.clone(),
            request.display_name,
            "emulator".to_owned(),
        )
        .await
        {
            Ok(message) => eprintln!("probe: {message}"),
            Err(error) => {
                eprintln!("probe: could not create the account: {error}");
                return;
            }
        }

        // The leg posts its webhook after the app is up, so the app keeps pulling until something
        // arrives. This is the app's own sync path, not a shortcut: whatever the screen shows was
        // opened by the app with the key it holds.
        let mut applied = 0usize;
        for attempt in 1..=40 {
            match relay::sync_all(shared.clone()).await {
                Ok(report) => {
                    for failure in &report.failures {
                        eprintln!("probe: sync failure: {failure}");
                    }
                    applied += report.applied;
                    eprintln!("probe: sync {attempt} applied {}", report.applied);
                    if applied > 0 {
                        break;
                    }
                }
                Err(error) => eprintln!("probe: sync failed: {error}"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }

        // Open the conversation the message landed in, so the screen shows the words rather than a
        // list that only implies them. The thread is chosen by the account the leg just created, not
        // by position: the sample accounts sit in the same list and come first.
        if let Ok(mut state) = lock(&shared) {
            let wanted = state
                .sessions
                .values()
                .find(|session| session.record.relay_url == relay_url)
                .map(|session| session.record.account_id.clone());
            let chosen = state
                .threads
                .iter()
                .find(|thread| Some(thread.account.account_id.as_str().to_owned()) == wanted)
                .map(|thread| (thread.id.clone(), thread.last_text.clone()));
            if let Some((id, text)) = chosen {
                eprintln!(
                    "probe: showing thread {} text={}",
                    id.as_str(),
                    text.unwrap_or_else(|| "<none>".to_owned())
                );
                state.selected = Some(id);
            } else {
                eprintln!("probe: showing no thread: the account has none");
            }
        }

        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui.upgrade() else { return };
            refresh(&ui, &shared);
            refresh_messages(&ui, &shared);
            ui.set_screen(1);
            eprintln!("probe: applied {applied} events in total");
        });
    });
}

/// Mint a ticket on this device and put the pairing screen up, logging what the screen carries.
fn probe_open_pairing(ui: slint::Weak<AppWindow>, shared: Arc<Mutex<AppState>>) {
    runtime::spawn(async move {
        let account = match lock(&shared) {
            Ok(state) => state
                .sessions
                .values()
                .find(|session| !relay::is_sample(&session.record))
                .map(|session| session.record.account_id.clone()),
            Err(error) => {
                eprintln!("probe: no state to pair from: {error}");
                return;
            }
        };
        let Some(account) = account else {
            eprintln!("probe: open_pairing found no account on this device");
            return;
        };

        match relay::start_pairing(shared.clone(), account).await {
            Ok((payload, code)) => {
                // The leg reads these two facts: whether a ticket exists, and whether the screen
                // would ask for a code it does not have.
                eprintln!(
                    "probe: pairing ticket code_len={} link={}",
                    code.len(),
                    payload
                );
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = ui.upgrade() else { return };
                    let image = crate::qr::render(&payload).unwrap_or_default();
                    ui.set_pairing_code(code.into());
                    ui.set_pairing_payload(payload.into());
                    ui.set_pairing_qr(image);
                    ui.set_screen(3);
                });
            }
            Err(error) => eprintln!("probe: could not mint a ticket: {error}"),
        }
    });
}

/// Join a ticket another device minted, pull, and open what the relay stored before this device
/// existed.
fn probe_join_pairing(ui: slint::Weak<AppWindow>, shared: Arc<Mutex<AppState>>, link: String) {
    join_from_link(ui, shared, link, "probe");
}

/// Join an account from a pairing link, whether it was pasted or scanned.
///
/// One path: a scanned string and a pasted one are the same string, and they end in the same call.
/// Put a sentence on the status line from whatever thread the work ran on.
///
/// The join runs on a runtime thread; the window belongs to the event loop thread, so a message
/// from here has to be handed over rather than set directly.
fn say(ui: &slint::Weak<AppWindow>, words: String) {
    let weak = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            finish(&ui, words);
        }
    });
}

/// What to tell the person when a join is refused, in words that say what to do next.
///
/// A refusal that leaves the screen unchanged is indistinguishable from a button that does
/// nothing, which is exactly how a stale ticket looked on the phone.
fn join_words(error: &AppError) -> String {
    use unified_core::Error as CoreError;
    match error {
        AppError::Core(CoreError::InvalidPayload(_)) => phrase(
            "ده مش كود اقتران بتاع زاجل. اعرض الكود من الجهاز التاني واقراه تاني.",
            "That is not a Zajel pairing code. Show the QR on the other device and scan it again.",
        ),
        AppError::Core(CoreError::Transport(message))
            if message.contains("404") || message.contains("410") || message.contains("409") =>
        {
            phrase(
                "الكود ده مش معروف أو اتستخدم أو انتهت صلاحيته. اعرض كود جديد من الجهاز التاني واقراه تاني.",
                "That pairing code is unknown, used or expired. Show a fresh code on the other device and scan it again.",
            )
        }
        AppError::Core(CoreError::Transport(_)) => phrase(
            "مش قادر أوصل للسيرفر. اتأكد من الاتصال وجرب تاني.",
            "The relay could not be reached. Check the connection and try again.",
        ),
        other => {
            let text = other.to_string();
            if APP_RTL.load(std::sync::atomic::Ordering::Relaxed) {
                format!("مش قادر أنضم: {text}")
            } else {
                format!("Could not join: {text}")
            }
        }
    }
}

fn join_from_link(
    ui: slint::Weak<AppWindow>,
    shared: Arc<Mutex<AppState>>,
    link: String,
    source: &'static str,
) {
    // First, in the boot log: the shape of what arrived. The secret never goes in a log, so this
    // says the length and whether it parsed as a ticket, and nothing more.
    crate::bootlog::note(&format!(
        "join ({source}): payload {} characters, {}",
        link.len(),
        relay::describe_link(&link)
    ));
    runtime::spawn(async move {
        // Which accounts exist before the join, so the one it adds can be told apart from the
        // sample accounts the app seeds on a first run.
        let before: Vec<String> = match lock(&shared) {
            Ok(state) => state.sessions.keys().cloned().collect(),
            Err(_) => Vec::new(),
        };

        match relay::claim_pairing(shared.clone(), link, device_label()).await {
            Ok(message) => {
                crate::bootlog::note(&format!("join: the relay accepted the ticket: {message}"));
                say(
                    &ui,
                    phrase(
                        "اتربط. بننزّل اللي الجهاز التاني خزّنه.",
                        "Linked. Pulling what the other device stored.",
                    ),
                );
            }
            Err(error) => {
                // The error carries the relay's own words, status and body included, so the log
                // says why instead of stopping at the read.
                crate::bootlog::note(&format!("join: refused: {error}"));
                let words = join_words(&error);
                crate::bootlog::note(&format!("join: staying on screen, saying: {words}"));
                say(&ui, words);
                return;
            }
        }

        let mut applied = 0usize;
        for attempt in 1..=40 {
            match relay::sync_all(shared.clone()).await {
                Ok(report) => {
                    for failure in &report.failures {
                        crate::bootlog::note(&format!("join: sync failure: {failure}"));
                    }
                    applied += report.applied;
                    crate::bootlog::note(&format!(
                        "join: sync {attempt} applied {}",
                        report.applied
                    ));
                    if applied > 0 {
                        break;
                    }
                }
                Err(error) => crate::bootlog::note(&format!("join: sync failed: {error}")),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }

        if let Ok(mut state) = lock(&shared) {
            // The thread of the account this device just joined, not the first thread in the list:
            // the sample accounts are in the same list and come first, which is how a person who
            // just paired a device would land on sample data and think the pairing failed.
            let joined = state
                .sessions
                .keys()
                .find(|id| !before.contains(id))
                .cloned();
            let chosen = state
                .threads
                .iter()
                .find(|thread| Some(thread.account.account_id.as_str().to_owned()) == joined)
                .map(|thread| (thread.id.clone(), thread.last_text.clone()))
                .or_else(|| {
                    state
                        .threads
                        .iter()
                        .map(|thread| (thread.id.clone(), thread.last_text.clone()))
                        .next()
                });
            if let Some((id, text)) = chosen {
                crate::bootlog::note(&format!(
                    "join: showing thread {} text={}",
                    id.as_str(),
                    text.unwrap_or_else(|| "<none>".to_owned())
                ));
                state.selected = Some(id);
            } else {
                crate::bootlog::note("join: showing no thread: this device has none");
            }
        }

        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui.upgrade() else { return };
            refresh(&ui, &shared);
            refresh_messages(&ui, &shared);
            ui.set_screen(1);
            crate::bootlog::note(&format!(
                "join: showing screen {} after applying {applied} events",
                ui.get_screen()
            ));
            finish(
                &ui,
                if applied > 0 {
                    if APP_RTL.load(std::sync::atomic::Ordering::Relaxed) {
                        format!("اتربط. نزّلت {applied} عنصر من الجهاز التاني.")
                    } else {
                        format!("Linked. Pulled {applied} items from the other device.")
                    }
                } else {
                    phrase(
                        "اتربط. مفيش جديد تنزّله دلوقتي.",
                        "Linked. Nothing new to pull yet.",
                    )
                },
            );
        });
    });
}
