//! The QR scanner, as far as the Rust side is concerned: open the camera, receive a string.
//!
//! Android delivers a started-activity result only to an activity we own, so the app has a
//! `MainActivity` that extends `NativeActivity` and forwards the decoded string here. What arrives
//! is the same pairing link a person would paste, and it goes to the same join path: the scanner
//! changes how the string is obtained and nothing else.
//!
//! Desktop builds have no scanner, and the function is a no-op there.

use std::sync::OnceLock;

/// Where a scanned string goes. Registered once by the app when the window is built.
static HANDLER: OnceLock<Box<dyn Fn(String) + Send + Sync>> = OnceLock::new();

/// Register what to do with a scanned string. The first registration wins.
pub fn on_scanned(handler: Box<dyn Fn(String) + Send + Sync>) {
    let _ = HANDLER.set(handler);
}

/// Where a "that picture did not work" message goes. Registered once by the app.
static PROBLEM: OnceLock<Box<dyn Fn(String) + Send + Sync>> = OnceLock::new();

/// Register what to show when a picture yields no code.
pub fn on_problem(handler: Box<dyn Fn(String) + Send + Sync>) {
    let _ = PROBLEM.set(handler);
}

/// Show a picture problem to the person, in the words Java chose.
fn deliver_problem(text: String) {
    crate::bootlog::note(&format!("code: {text}"));
    match PROBLEM.get() {
        Some(handler) => handler(text),
        None => eprintln!("scanner: a picture problem arrived before the app was ready: {text}"),
    }
}

/// Hand a scanned string to the registered handler.
///
/// The length goes to the boot log and the code itself never does: the log is a file a person sends
/// to someone else, and a pairing link carries a secret.
pub fn deliver(text: String) {
    crate::bootlog::note(&format!("code: read, {} characters", text.len()));
    match HANDLER.get() {
        Some(handler) => handler(text),
        None => eprintln!("scanner: a code was scanned before the app was ready for one"),
    }
}

/// The Android application handle, kept for the one JNI call that needs the activity.
#[cfg(target_os = "android")]
static ACTIVITY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(target_os = "android")]
static VM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Remember the activity so a button can start the camera later.
#[cfg(target_os = "android")]
pub fn remember(app: &slint::android::AndroidApp) {
    ACTIVITY.store(app.activity_as_ptr() as usize, std::sync::atomic::Ordering::Relaxed);
    VM.store(app.vm_as_ptr() as usize, std::sync::atomic::Ordering::Relaxed);
}

/// A desktop build has no activity to remember.
#[cfg(not(target_os = "android"))]
pub fn remember(_app: &()) {}

/// Open the camera. The library asks for the permission itself at this moment.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn start() {
    let vm_ptr = VM.load(std::sync::atomic::Ordering::Relaxed);
    let activity_ptr = ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if vm_ptr == 0 || activity_ptr == 0 {
        eprintln!("scanner: no activity to open the camera from");
        return;
    }
    // SAFETY: both pointers come from the AndroidApp, which the Android runtime owns for the life
    // of the process.
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) }) else {
        eprintln!("scanner: no Java VM, so the camera cannot be opened");
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        eprintln!("scanner: could not attach to the Java thread");
        return;
    };
    // SAFETY: the activity outlives this call.
    let activity =
        unsafe { jni::objects::JObject::from_raw(activity_ptr as jni::sys::jobject) };
    match env.call_method(&activity, "startScan", "()V", &[]) {
        Ok(_) => eprintln!("scanner: camera opened"),
        Err(error) => eprintln!("scanner: could not open the camera: {error}"),
    }
}

/// A desktop build has no camera to open.
#[cfg(not(target_os = "android"))]
pub fn start() {
    eprintln!("scanner: no camera on this platform");
}

/// Open the photo picker, so a code already on the device can be read instead of photographed.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn pick_photo() {
    crate::bootlog::note("photo: opening the picker");
    call_activity("pickPhotoForQr", &[]);
}

/// A desktop build has no photo picker.
#[cfg(not(target_os = "android"))]
pub fn pick_photo() {
    eprintln!("scanner: no photo picker on this platform");
}

/// Decode a picture at a known path. The emulator leg's route into the same decode the picker uses.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn decode_image(path: String) {
    let vm_ptr = VM.load(std::sync::atomic::Ordering::Relaxed);
    let activity_ptr = ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if vm_ptr == 0 || activity_ptr == 0 {
        eprintln!("scanner: no activity to decode a picture from");
        return;
    }
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else { return };
    let activity = unsafe { jni::objects::JObject::from_raw(activity_ptr as jni::sys::jobject) };
    let Ok(text) = env.new_string(path) else { return };
    let called = env.call_method(
        &activity,
        "decodePhotoFromPath",
        "(Ljava/lang/String;)V",
        &[(&text).into()],
    );
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    if let Err(error) = called {
        eprintln!("scanner: could not hand the picture to Java: {error}");
    }
}

/// Decode a picture shipped in the app's assets, the emulator leg's route.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn decode_asset(name: String) {
    let vm_ptr = VM.load(std::sync::atomic::Ordering::Relaxed);
    let activity_ptr = ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if vm_ptr == 0 || activity_ptr == 0 {
        eprintln!("scanner: no activity to decode an asset from");
        return;
    }
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else { return };
    let activity = unsafe { jni::objects::JObject::from_raw(activity_ptr as jni::sys::jobject) };
    let Ok(text) = env.new_string(name) else { return };
    let called = env.call_method(
        &activity,
        "decodePhotoFromAsset",
        "(Ljava/lang/String;)V",
        &[(&text).into()],
    );
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    if let Err(error) = called {
        eprintln!("scanner: could not hand the asset to Java: {error}");
    }
}

/// A desktop build has no pictures to decode.
#[cfg(not(target_os = "android"))]
pub fn decode_asset(_name: String) {
    eprintln!("scanner: no photo decoding on this platform");
}

/// A desktop build has no pictures to decode.
#[cfg(not(target_os = "android"))]
pub fn decode_image(_path: String) {
    eprintln!("scanner: no photo decoding on this platform");
}

/// Call one no-argument method on the activity, reporting a failure to open it in the log.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn call_activity(method: &str, _unused: &[()]) {
    let vm_ptr = VM.load(std::sync::atomic::Ordering::Relaxed);
    let activity_ptr = ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if vm_ptr == 0 || activity_ptr == 0 {
        eprintln!("scanner: no activity to call {method} on");
        return;
    }
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else { return };
    let activity = unsafe { jni::objects::JObject::from_raw(activity_ptr as jni::sys::jobject) };
    let called = env.call_method(&activity, method, "()V", &[]);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    if let Err(error) = called {
        eprintln!("scanner: could not call {method}: {error}");
    }
}

/// Hand a string to the activity the way a camera result arrives, for a device with no camera.
///
/// This is the emulator's route and nothing else: it calls the Java method the camera's result
/// reaches, so the leg exercises Java, JNI and the handler. It says nothing about decoding.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn deliver_via_activity(text: String) {
    let vm_ptr = VM.load(std::sync::atomic::Ordering::Relaxed);
    let activity_ptr = ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if vm_ptr == 0 || activity_ptr == 0 {
        eprintln!("scanner: no activity to hand a stubbed scan to");
        return;
    }
    // SAFETY: the pointers come from the AndroidApp, owned for the life of the process.
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) }) else {
        eprintln!("scanner: no Java VM to hand a stubbed scan to");
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        eprintln!("scanner: could not attach to the Java thread");
        return;
    };
    // The activity, not its class looked up by name: a native thread attached from a library has no
    // app class loader, so a name lookup finds nothing and throws.
    // SAFETY: the activity outlives this call.
    let activity = unsafe { jni::objects::JObject::from_raw(activity_ptr as jni::sys::jobject) };
    let Ok(value) = env.new_string(text) else {
        eprintln!("scanner: could not build the stubbed string");
        return;
    };
    match env.call_method(
        &activity,
        "deliverScanResult",
        "(Ljava/lang/String;)V",
        &[(&value).into()],
    ) {
        Ok(_) => eprintln!("scanner: stubbed scan handed to the activity"),
        Err(error) => {
            eprintln!("scanner: could not hand the stub over: {error}");
            // Say what Java objected to, and clear it: a pending exception left on the thread
            // aborts the process at the next JNI call, which is worse than the failure itself.
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
    }
}

/// A desktop build has no activity to hand a stub to.
#[cfg(not(target_os = "android"))]
pub fn deliver_via_activity(_text: String) {}

/// The picker returned a picture. Written to the boot log, because the next question after a tap is
/// whether the picker came back with anything, and logcat needs a computer.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativePhotoChosen(
    _env: jni::JNIEnv,
    _class: jni::objects::JClass,
) {
    crate::bootlog::note("photo: the picker returned a picture, decoding it");
}

/// One line from the Java side of the photo route, into the boot log.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativeLogLine(
    mut env: jni::JNIEnv,
    _class: jni::objects::JClass,
    message: jni::objects::JString,
) {
    let value: String = env
        .get_string(&message)
        .map(|s| s.into())
        .unwrap_or_else(|_| String::new());
    if value.is_empty() {
        return;
    }
    crate::bootlog::note(&value);
}

/// The activity came back to the foreground. Repaint what changed while it was away.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativeResumed(
    _env: jni::JNIEnv,
    _class: jni::objects::JClass,
) {
    crate::app::repaint_after_resume();
}

/// The activity went to the background. The pull timer stops asking until it comes back.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativePaused(
    _env: jni::JNIEnv,
    _class: jni::objects::JClass,
) {
    crate::app::note_backgrounded();
}

/// A picture that produced no code, in words Java chose.
#[cfg(target_os = "android")]
#[no_mangle]
#[allow(unsafe_code)]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativeScanProblem(
    mut env: jni::JNIEnv,
    _class: jni::objects::JClass,
    message: jni::objects::JString,
) {
    let value: String = env
        .get_string(&message)
        .map(|s| s.into())
        .unwrap_or_else(|_| String::new());
    if value.is_empty() {
        return;
    }
    eprintln!("scanner: {value}");
    deliver_problem(value);
}

/// The one entry point from Java: a decoded string, on its way to the join path.
#[cfg(target_os = "android")]
#[no_mangle]
#[allow(unsafe_code)]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativeScanResult(
    mut env: jni::JNIEnv,
    _class: jni::objects::JClass,
    text: jni::objects::JString,
) {
    let value: String = env
        .get_string(&text)
        .map(|s| s.into())
        .unwrap_or_else(|_| String::new());
    if value.is_empty() {
        eprintln!("scanner: the scan produced nothing");
        return;
    }
    eprintln!("scanner: got a code, {} characters", value.len());
    deliver(value);
}
