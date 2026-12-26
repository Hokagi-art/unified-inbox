//! One place a boot line goes.
//!
//! The app's boot log lives in `unified-inbox-app`, which owns the file and the copy in Downloads.
//! The renderer's startup happens inside the vendored Slint backend, which cannot depend on the app
//! crate, and that startup is exactly where a phone that draws nothing stops. This crate is the
//! hand-off: the app registers its writer once, and any crate that has it as a dependency can add a
//! line to the same file.
//!
//! It holds a plain function pointer, not a trait object, so registering cannot fail and calling
//! cannot allocate anything the caller has to reason about. Before the app registers, a line is
//! dropped silently: a boot log that cannot be written must never be a reason a boot fails.

use std::sync::Mutex;

static SINK: Mutex<Option<fn(&str)>> = Mutex::new(None);

/// Register the writer. Called once, first thing in `android_main`.
pub fn set_sink(sink: fn(&str)) {
    *SINK.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(sink);
}

/// Add one line to the boot log, if anyone is listening.
pub fn note(line: &str) {
    // Copied out before the call, so the writer cannot deadlock on a lock this function holds.
    let sink = *SINK.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(sink) = sink {
        sink(line);
    }
}
