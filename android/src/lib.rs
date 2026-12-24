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
pub mod format;
#[allow(unsafe_code)]
pub mod keyboard;
pub mod outbound;
pub mod qr;
pub mod relay;
pub mod runtime;
pub mod sample;
pub mod state;
pub mod theme;
pub mod vault;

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
    let data_dir = android_app
        .internal_data_path()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    keyboard::remember(&android_app);
    if let Err(error) = slint::android::init(android_app) {
        eprintln!("slint android init failed: {error}");
        return;
    }
    if let Err(error) = app::run(data_dir) {
        eprintln!("unified-inbox failed to start: {error}");
    }
}
