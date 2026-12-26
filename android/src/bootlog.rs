//! A line per boot step, in a file a person can open and send.
//!
//! The reason this exists: a phone that closes before its first frame leaves nothing a person can
//! hand over. Logcat needs a computer and a cable; the app's external files directory does not. A
//! file manager can open it and share it, which is one tap.
//!
//! Rules it keeps:
//! - It never fails the app. If the file cannot be opened, the boot carries on and says so in the
//!   log, once.
//! - Every line is flushed and the file is closed before the call returns, so a hard stop still
//!   leaves the last line on disk.
//! - It writes steps and error strings, never a key, a token, or a message body.
//!
//! Android only: on a desktop there is no external files directory, and the log goes to stderr only.

use std::path::PathBuf;
use std::sync::Mutex;

/// The file, once it is known. `None` until [`open`] runs, and `Some(None)` when it could not be
/// opened, so the failure is reported once instead of on every line.
static FILE: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);

/// Where the file lives on Android when the platform does not tell us: the standard external files
/// directory for the app, which a file manager can reach without root.
#[cfg(target_os = "android")]
const STANDARD_PATH: &str = "/storage/emulated/0/Android/data/dev.unifiedinbox.app/files/boot-log.txt";

/// Start the file, and write the first line immediately.
///
/// Called first thing in `android_main`, before anything that can fail, so that a stop leaves at
/// least one line behind.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn open(app: &slint::android::AndroidApp) {
    let path = external_files_dir(app).unwrap_or_else(|| PathBuf::from(STANDARD_PATH));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // A fresh file per boot would lose the run before a restart; appending keeps the last one. The
    // first line carries the time, so two boots are told apart.
    let opened = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .is_ok();
    if !opened {
        eprintln!("boot: could not open the boot log at {}; carrying on without it", path.display());
    }
    *FILE.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(if opened { Some(path) } else { None });
    note("boot: android_main entered");
}

/// A desktop build has no external files directory.
#[cfg(not(target_os = "android"))]
pub fn open(_app: &()) {}

/// Ask Android for the app's external files directory, which a file manager can open.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn external_files_dir(app: &slint::android::AndroidApp) -> Option<PathBuf> {
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    let dir = env
        .call_method(&activity, "getExternalFilesDir", "(Ljava/lang/String;)Ljava/io/File;", &[(&jni::objects::JObject::null()).into()])
        .ok()?
        .l()
        .ok()?;
    if dir.is_null() {
        return None;
    }
    let path = env
        .call_method(&dir, "getAbsolutePath", "()Ljava/lang/String;", &[])
        .ok()?
        .l()
        .ok()?;
    let text: String = env.get_string(&path.into()).ok()?.into();
    Some(PathBuf::from(text).join("boot-log.txt"))
}

/// One line: to stderr, and to the file if there is one.
pub fn note(line: &str) {
    eprintln!("{line}");
    let path = {
        let held = FILE.lock().unwrap_or_else(|poison| poison.into_inner());
        match held.as_ref() {
            Some(Some(path)) => Some(path.clone()),
            _ => None,
        }
    };
    let Some(path) = path else { return };
    // Opened, written and closed per line: a crash between two lines then costs nothing.
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(file, "{stamp} {line}");
        let _ = file.flush();
    }
}
