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

/// Every line written so far, so the copy a file manager can open is rewritten whole on each line.
static LINES: Mutex<String> = Mutex::new(String::new());

/// The activity and the VM, kept as raw pointers so a later line can reach MediaStore through them.
/// Both belong to the `AndroidApp` that lives for the whole process, so they stay valid as long as
/// the app runs, and `JavaVM` here is a bare pointer with nothing to free.
#[cfg(target_os = "android")]
static ACTIVITY: Mutex<Option<(usize, usize)>> = Mutex::new(None);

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
    remember_activity(app);
    // Let the vendored Slint backend write its renderer startup into this same file. Registered
    // before the first line, so a failure inside the backend's own construction is captured too.
    bootlog_sink::set_sink(note);
    install_panic_hook();
    note("boot: android_main entered");
}

/// A panic leaves nothing behind on its own: the default hook prints to stderr, which needs a
/// computer. This writes the message, the file and the line into the boot log before the process
/// goes, then hands over to the previous hook so logcat still gets its copy.
#[cfg(target_os = "android")]
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let where_it_happened = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_else(|| "an unknown place".to_owned());
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with no message".to_owned());
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed").to_owned();
        // Written first, before anything that can allocate or block for long: this is the line that
        // matters, and the process may be seconds from gone.
        note(&format!("panic: {message} at {where_it_happened} on thread {name}"));
        previous(info);
    }));
}

/// A desktop build has no external files directory.
#[cfg(not(target_os = "android"))]
pub fn open(_app: &()) {}

/// Ask Android for the app's external files directory, which a file manager can open.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn remember_activity(app: &slint::android::AndroidApp) {
    let vm = app.vm_as_ptr() as usize;
    let activity = app.activity_as_ptr() as usize;
    if vm == 0 || activity == 0 {
        return;
    }
    *ACTIVITY.lock().unwrap_or_else(|poison| poison.into_inner()) = Some((vm, activity));
}

/// Rewrite the Downloads copy through MediaStore: the one a file manager can open on Android 11+.
///
/// Silent on every failure. The external-files copy is still written, and a boot log that cannot be
/// mirrored must never be the reason a boot fails.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn mirror_to_downloads(all: &str) {
    let held = {
        let guard = ACTIVITY.lock().unwrap_or_else(|poison| poison.into_inner());
        *guard
    };
    let Some((vm_pointer, activity_pointer)) = held else { return };
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm_pointer as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else { return };
    let activity = unsafe { jni::objects::JObject::from_raw(activity_pointer as jni::sys::jobject) };
    let Ok(text) = env.new_string(all) else { return };
    let called = env.call_method(
        &activity,
        "writeBootLogToDownloads",
        "(Ljava/lang/String;)V",
        &[(&text).into()],
    );
    // A Java exception left pending would poison the next JNI call on this thread.
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    let _ = called;
}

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
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let rendered = format!("{stamp} {line}\n");

    // Kept as well as written: if the file cannot be opened, this is the only copy of the lines.
    let buffer = {
        let mut held = LINES.lock().unwrap_or_else(|poison| poison.into_inner());
        held.push_str(&rendered);
        held.clone()
    };

    let path = {
        let held = FILE.lock().unwrap_or_else(|poison| poison.into_inner());
        match held.as_ref() {
            Some(Some(path)) => Some(path.clone()),
            _ => None,
        }
    };

    // The file first, then the Downloads copy from what the file actually holds: the Java side
    // appends to the same file from its own crash handler, and those lines have to reach the copy a
    // person opens as well.
    let mut whole = buffer;
    if let Some(path) = &path {
        // Opened, written and closed per line: a crash between two lines then costs nothing.
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            use std::io::Write;
            let _ = file.write_all(rendered.as_bytes());
            let _ = file.flush();
        }
        if let Ok(text) = std::fs::read_to_string(path) {
            whole = text;
        }
    }

    #[cfg(target_os = "android")]
    mirror_to_downloads(&whole);
    #[cfg(not(target_os = "android"))]
    let _ = &whole;
}
