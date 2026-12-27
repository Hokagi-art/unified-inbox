//! What the app reports about the device it is running on.
//!
//! This module used to read the keyboard inset through JNI, because Slint's `safe-area-insets`
//! was assumed not to carry it. His phone settled that: the Android backend fills the property
//! with real numbers (top=40 bottom=20 on a 3.25 density screen), so the JNI reader, its poll
//! timer and its exception handling are gone and the UI reads `safe-area-insets` directly.
//!
//! What is left is one startup line, because it is what answered the question: the panel in
//! pixels, its density, the size in points, and the language the app is actually using.

/// The keyboard height in pixels, as Android reports it.
///
/// Slint's `safe-area-insets` carries the system bars; his phone's screenshot showed the keyboard
/// covering the composer and the list not shrinking, which is what a window that is never told the
/// keyboard exists looks like. Java reports the IME inset here and the UI polls it.
static IME_INSET_PX: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Record the keyboard height Android just reported, and say so when it changes.
pub fn set_ime_inset(px: i32) {
    let px = px.max(0);
    let previous = IME_INSET_PX.swap(px, std::sync::atomic::Ordering::Relaxed);
    if previous != px {
        crate::bootlog::note(&format!("keyboard: the system reports an IME inset of {px}px"));
    }
    // Every non-zero reading that differs from the last logged one is worth a line: a keyboard that
    // opens and closes without a single line is what made the first attempt unfalsifiable.
    if px > 0 {
        static LAST_LOGGED: std::sync::atomic::AtomicI32 =
            std::sync::atomic::AtomicI32::new(-1);
        if LAST_LOGGED.swap(px, std::sync::atomic::Ordering::Relaxed) != px {
            crate::bootlog::note(&format!(
                "keyboard: the keyboard is up, {px}px of it"
            ));
        }
    }
}

/// The keyboard height in pixels, or 0 when it is closed.
pub fn ime_inset_px() -> i32 {
    IME_INSET_PX.load(std::sync::atomic::Ordering::Relaxed)
}

/// Ask Android for the keyboard height directly.
///
/// The Java listener this replaced was never called on his phone - no line, ever - because a
/// NativeActivity's decor view does not hand insets to a listener installed after the first
/// dispatch. Reading the value on the UI's own tick has no such dependency: it asks the window what
/// its current insets are, every time, and cannot be missed because a callback did not fire.
///
/// `None` means the question could not be asked at all (no activity, or the call failed), which is
/// different from a keyboard that is closed: that answers `Some(0)`.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn read_ime_inset_px() -> Option<i32> {
    let app = ACTIVITY.get().cloned()?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    // SAFETY: the activity outlives this call; it is owned by the Android runtime.
    let activity =
        unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };

    let bottom = |env: &mut jni::JNIEnv, insets: &jni::objects::JObject| -> Option<i32> {
        // API 30 and later: the ime() inset is the keyboard, and nothing else is.
        let ime = env
            .call_static_method("android/view/WindowInsets$Type", "ime", "()I", &[])
            .ok()
            .and_then(|value| value.i().ok());
        if let Some(ime) = ime {
            if let Ok(insets_of) = env.call_method(
                insets,
                "getInsets",
                "(I)Landroid/graphics/Insets;",
                &[jni::objects::JValue::Int(ime)],
            ) {
                if let Ok(insets_of) = insets_of.l() {
                    if let Ok(value) = env.get_field(&insets_of, "bottom", "I") {
                        if let Ok(value) = value.i() {
                            return Some(value);
                        }
                    }
                }
            }
        }
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        // Before API 30 the keyboard is part of the system window inset.
        env.get_field(insets, "systemWindowInsetBottom", "I")
            .ok()
            .and_then(|value| value.i().ok())
    };

    let window = env
        .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])
        .ok()?
        .l()
        .ok()?;
    let decor = env
        .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])
        .ok()?
        .l()
        .ok()?;
    let insets = env
        .call_method(
            &decor,
            "getRootWindowInsets",
            "()Landroid/view/WindowInsets;",
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    if insets.is_null() {
        return None;
    }
    let px = bottom(&mut env, &insets);
    // A pending exception would abort the process on the next JNI call; nothing here is worth that.
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    px
}

/// No Android, no keyboard to ask about.
#[cfg(not(target_os = "android"))]
pub fn read_ime_inset_px() -> Option<i32> {
    None
}

/// Post a notification for a message that arrived while the app is running.
///
/// The words are the conversation's name and the message itself; everything Android needs is on the
/// Java side. A failure here is logged by Java and never reaches the caller: the message is already
/// stored, and a notification is a courtesy rather than a delivery.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn notify_message(title: &str, body: &str) {
    let Some(app) = ACTIVITY.get().cloned() else {
        return;
    };
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        return;
    };
    let Ok(title) = env.new_string(title) else {
        return;
    };
    let Ok(body) = env.new_string(body) else {
        return;
    };
    let _ = env.call_static_method(
        "dev/unifiedinbox/app/MainActivity",
        "notifyMessage",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        &[
            jni::objects::JValue::Object(&title),
            jni::objects::JValue::Object(&body),
        ],
    );
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

/// No Android, nothing to notify.
#[cfg(not(target_os = "android"))]
pub fn notify_message(_title: &str, _body: &str) {}

/// The JNI entry point Java calls from its window-insets listener.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_unifiedinbox_app_MainActivity_nativeImeInset(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
    px: jni::sys::jint,
) {
    set_ime_inset(px as i32);
}

/// Keep the activity so the startup line can reach it after `android_main` returns.
#[cfg(target_os = "android")]
pub fn remember(app: &slint::android::AndroidApp) {
    let _ = ACTIVITY.set(app.clone());
}

/// No activity to remember off Android.
#[cfg(not(target_os = "android"))]
pub fn remember(_app: &()) {}

#[cfg(target_os = "android")]
static ACTIVITY: std::sync::OnceLock<slint::android::AndroidApp> = std::sync::OnceLock::new();

/// The activity, for the modules that need to call into Java (see `keystore`).
#[cfg(target_os = "android")]
pub(crate) fn android_app() -> Option<slint::android::AndroidApp> {
    ACTIVITY.get().cloned()
}

/// Say what this device actually is, once, at startup: the panel in pixels, its density, the size
/// in points, and the locale the app is using.
///
/// Tonight every layout decision was made by guessing these from a screenshot: the phone was called
/// 332 points wide when it is 375. One logcat line settles it instead.
///
/// The language printed is the app's own setting, not the system's: his phone runs en-US while the
/// app is in Arabic, so the system locale answers a different question than the one that matters.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn log_device(app_language: &str) {
    let Some(app) = ACTIVITY.get().cloned() else {
        return;
    };
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        return;
    };
    // SAFETY: the activity outlives this call; it is owned by the Android runtime.
    let activity =
        unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    let mut line = String::from("device:");

    if let Ok(res) = env
        .call_method(&activity, "getResources", "()Landroid/content/res/Resources;", &[])
        .and_then(|value| value.l())
    {
        if let Ok(metrics) = env
            .call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])
            .and_then(|value| value.l())
        {
            let density = env.get_field(&metrics, "density", "F").ok().and_then(|v| v.f().ok());
            let pixels_w = env.get_field(&metrics, "widthPixels", "I").ok().and_then(|v| v.i().ok());
            let pixels_h = env.get_field(&metrics, "heightPixels", "I").ok().and_then(|v| v.i().ok());
            if let (Some(density), Some(w), Some(h)) = (density, pixels_w, pixels_h) {
                line.push_str(&format!(
                    " {}x{} px, density {density:.2}, {:.0}x{:.0} dp",
                    w,
                    h,
                    w as f32 / density,
                    h as f32 / density
                ));
            }
        }
    }
    line.push_str(&format!(", app language {app_language}"));
    // A pending exception would abort the process on the next JNI call; nothing here is worth that.
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    eprintln!("{line}");
}

/// Say, once, why the activity is going away: whether it is finishing on purpose, and which
/// configuration Android says changed. Three destroys with no configuration change between them is
/// the fact to explain, and this line is what explains it.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn log_destroy(which: &str) {
    let Some(app) = ACTIVITY.get().cloned() else {
        return;
    };
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }) else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        return;
    };
    // SAFETY: the activity outlives this callback; it is owned by the Android runtime.
    let activity =
        unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    let finishing = env
        .call_method(&activity, "isFinishing", "()Z", &[])
        .and_then(|value| value.z())
        .unwrap_or(false);
    let mask = env
        .call_method(&activity, "getChangingConfigurations", "()I", &[])
        .and_then(|value| value.i())
        .unwrap_or(0);
    // `getChangingConfigurations` is a request; `isChangingConfigurations` is whether a change is
    // happening right now. A burst of destroys with a zero mask but a true here would mean the
    // activity is being torn down inside a configuration change the mask does not describe.
    let changing = env
        .call_method(&activity, "isChangingConfigurations", "()Z", &[])
        .and_then(|value| value.z())
        .unwrap_or(false);
    // A pending exception would abort the process on the next JNI call; nothing here is worth that.
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    eprintln!(
        "destroy: {which} finishing={finishing} changing-configurations=0x{mask:x} in-change={changing}"
    );
}

/// Nothing to log off Android: there is no activity to ask.
#[cfg(not(target_os = "android"))]
pub fn log_destroy(_which: &str) {}

/// Nothing to log off Android: the desktop render already knows its window size.
#[cfg(not(target_os = "android"))]
pub fn log_device(_app_language: &str) {}

/// Log the safe-area insets Slint reports. Kept because it is the line that settled whether the
/// Android backend fills them.
pub fn log_safe_area(top: f32, bottom: f32, left: f32, right: f32) {
    eprintln!("safe-area: top={top} bottom={bottom} left={left} right={right}");
}
