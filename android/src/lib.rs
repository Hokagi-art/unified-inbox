#![deny(unsafe_code)]
//! The Android client: a Slint UI over `unified-core`, `unified-storage` and `unified-relay-client`.
//!
//! The app is a thin shell. It owns no channel logic, no crypto and no SQL: it collects what the
//! user tapped, calls the crates, and pushes the result back into Slint properties.
//!
//! Two entry points:
//!
//! - `main.rs` for a desktop build, so the UI can be developed without an emulator.
//! - `android_main` below, which is what `cargo apk` and the Gradle project call on a device.

pub mod app;
#[allow(unsafe_code)]
pub mod bootlog;
#[allow(unsafe_code)]
pub mod foreground;
pub mod format;
#[allow(unsafe_code)]
pub mod keyboard;
pub mod media;
/// The Android Keystore bridge. Android only: the desktop build has no Keystore.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub mod keystore;
pub mod outbound;
pub mod probe;
pub mod qr;
pub mod receipts;
pub mod relay;
#[allow(unsafe_code)]
pub mod scanner;
pub mod runtime;
pub mod sample;
pub mod socket;
pub mod state;
pub mod theme;
pub mod vault;
pub mod ws;

// Generates `AppWindow`, the `Theme` global accessor and the row structs from ui/app.slint.
slint::include_modules!();

/// Run the UI with the given data directory. Used by both entry points.
pub fn run(data_dir: std::path::PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    app::run(data_dir)
}

/// Android entry point.
///
/// `cargo apk` and the Gradle project both look for this symbol in the packaged `cdylib`. The
/// Slint Android backend needs its own initialisation before any window exists, which is what
/// `slint::android::init` does.
#[cfg(target_os = "android")]
// The JNI entry point the Android runtime looks up by name.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn android_main(android_app: slint::android::AndroidApp) {
    // First thing, before anything that can fail: the file a person can open and send without a
    // computer. Its first line says the native entry was reached at all.
    bootlog::open(&android_app);
    let data_dir = android_app
        .internal_data_path()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    keyboard::remember(&android_app);
    // Before the backend takes ownership of the activity: the emulator leg asks for the reaction
    // picker through the intent that started this process. A debug build reads it; a release build
    // reads nothing.
    probe::note_intent(&android_app);
    // Kept so the pairing screen's scan button can open the camera later.
    scanner::remember(&android_app);
    // The activity was destroyed three times in his log with no configuration change in it, and the
    // answer decides how to handle it: finishing means our own code asked for it, a non-zero mask
    // means a real configuration change, both zero means the system took the activity away and no
    // manifest flag would have kept it. Both facts are the Activity's own, so they are read over JNI
    // at the moment the native window goes away instead of being guessed from a screenshot.
    if let Err(error) = slint::android::init_with_event_listener(android_app, |event| {
        use slint::android::android_activity::{MainEvent, PollEvent};
        match event {
            PollEvent::Main(MainEvent::TerminateWindow { .. }) => keyboard::log_destroy("window"),
            PollEvent::Main(MainEvent::Destroy) => keyboard::log_destroy("activity"),
            _ => {}
        }
    }) {
        bootlog::note(&format!("boot: the Slint Android backend failed to start: {error}"));
        eprintln!("slint android init failed: {error}");
        return;
    }
    bootlog::note("boot: the Slint Android backend is up");
    // If this line is ever the last thing in the log before an activity destroy, the teardown came
    // from inside the app: the Slint backend finishes the activity when `android_main` returns.
    // Without it there is no way to tell that apart from the system taking the activity away.
    match app::run(data_dir) {
        Ok(()) => bootlog::note("lifecycle: android_main returned Ok, the app asked for its own end"),
        Err(error) => {
            bootlog::note(&format!("lifecycle: android_main returned an error: {error}"))
        }
    }
}
