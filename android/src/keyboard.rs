//! Publishes the software keyboard's height to the UI.
//!
//! Slint's `safe-area-insets` carries the status and navigation bars but not the IME, so nothing in
//! `.slint` can see the keyboard. On Android 15 and later the activity is edge to edge and no longer
//! resizes when the keyboard opens, so without this the composer sits underneath it.
//!
//! The activity's `WindowInsets` are read here and written into `Theme.keyboard-inset`; the thread
//! screen pads its bottom by the larger of that and the navigation bar inset.

/// Keep the activity so the poller can reach it after `android_main` returns.
#[cfg(target_os = "android")]
pub fn remember(app: &slint::android::AndroidApp) {
    let _ = ACTIVITY.set(app.clone());
}

/// No activity to remember off Android.
#[cfg(not(target_os = "android"))]
pub fn remember(_app: &()) {}

// `ComponentHandle` brings `global()` into scope on the generated window type. It is imported here
// rather than at the top of the file because nothing outside Android uses it, and the host build
// (which is how the UI is rendered for review) does not compile the rest of this file at all.
#[cfg(target_os = "android")]
use slint::ComponentHandle;

#[cfg(target_os = "android")]
static ACTIVITY: std::sync::OnceLock<slint::android::AndroidApp> = std::sync::OnceLock::new();

/// Start watching the keyboard. Safe to call when there is no activity: it does nothing then.
#[cfg(target_os = "android")]
pub fn start(ui: slint::Weak<crate::AppWindow>) {
    let Some(app) = ACTIVITY.get().cloned() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("ime-insets".to_owned())
        .spawn(move || poll(app, ui));
}

/// Nothing to watch off Android.
#[cfg(not(target_os = "android"))]
pub fn start(_ui: slint::Weak<crate::AppWindow>) {}

/// How often the insets are read. A change is only pushed to the UI when the height differs, so a
/// closed keyboard costs one JNI call and no repaint.
#[cfg(target_os = "android")]
const POLL: std::time::Duration = std::time::Duration::from_millis(150);

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn poll(app: slint::android::AndroidApp, ui: slint::Weak<crate::AppWindow>) {
    // SAFETY: both pointers come from the activity this process is running and stay valid for as
    // long as the process lives. The VM is borrowed, never dropped.
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) })
    else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        return;
    };
    // SAFETY: the activity object is owned by the Android runtime, which outlives this thread.
    let activity =
        unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };

    let mut last = -1;
    loop {
        let height = ime_height(&mut env, &activity).unwrap_or(0);
        if height != last {
            last = height;
            let weak = ui.clone();
            let pixels = height as f32;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<crate::Theme>().set_keyboard_inset(pixels);
                }
            });
        }
        std::thread::sleep(POLL);
    }
}

/// Describe a Java exception, clear it, and give up on this reading.
///
/// A pending exception is not inert. The next JNI call, or ART's own check, aborts the process with
/// "No pending exception expected" - which is what happened on a real phone: a method that does not
/// exist on the object it was called on took the whole app down instead of costing a log line.
#[cfg(target_os = "android")]
fn describe_and_clear(env: &mut jni::JNIEnv, what: &str, error: &jni::errors::Error) {
    if matches!(error, jni::errors::Error::JavaException) {
        if let Ok(throwable) = env.exception_occurred() {
            // Cleared before anything else is called on the environment: every call made with a
            // pending exception is another abort waiting to happen.
            let _ = env.exception_clear();
            let text = match env
                .call_method(&throwable, "toString", "()Ljava/lang/String;", &[])
                .ok()
                .and_then(|value| value.l().ok())
            {
                Some(string) => match env.get_string((&string).into()) {
                    Ok(text) => text.to_string_lossy().into_owned(),
                    Err(_) => "a Java exception with no readable message".to_owned(),
                },
                None => "a Java exception with no message".to_owned(),
            };
            eprintln!("jni: {what} raised {text}");
            return;
        }
    }
    eprintln!("jni: {what} failed: {error}");
}

/// The IME's height in pixels, or `None` when the activity cannot be read right now.
///
/// Every call below goes through `jni_try!`. A missing method or field is a degraded layout, never
/// an abort.
#[cfg(target_os = "android")]
fn ime_height(env: &mut jni::JNIEnv, activity: &jni::objects::JObject) -> Option<i32> {
    use jni::objects::JValue;

/// Unwrap a JNI result, or describe-and-clear and leave the caller degraded.
macro_rules! jni_try {
    ($env:expr, $what:expr, $call:expr) => {
        match $call {
            Ok(value) => value,
            Err(error) => {
                describe_and_clear($env, $what, &error);
                return None;
            }
        }
    };
}


    // `getInsets(WindowInsets.Type.ime())` arrived in API 30. Below that the activity still resizes
    // itself around the keyboard, so there is no inset to read and nothing to lift.
    let sdk = jni_try!(
        env,
        "Build.VERSION.SDK_INT",
        env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
    )
    .i()
    .unwrap_or(0);
    if sdk < 30 {
        return Some(0);
    }

    // The insets hang off the Window, not the Activity. `Activity.getRootWindowInsets` does not
    // exist, and calling it by name is what aborted the process on his phone.
    let window = jni_try!(
        env,
        "Activity.getWindow",
        env.call_method(activity, "getWindow", "()Landroid/view/Window;", &[])
    )
    .l()
    .unwrap_or_else(|_| jni::objects::JObject::null());
    if window.is_null() {
        eprintln!("jni: Activity.getWindow returned null, no keyboard inset");
        return Some(0);
    }

    let insets = jni_try!(
        env,
        "Window.getRootWindowInsets",
        env.call_method(&window, "getRootWindowInsets", "()Landroid/view/WindowInsets;", &[])
    )
    .l()
    .unwrap_or_else(|_| jni::objects::JObject::null());

    // Some devices answer null from the Window; the decor view is the documented fallback.
    let insets = if insets.is_null() {
        let decor = jni_try!(
            env,
            "Window.getDecorView",
            env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])
        )
        .l()
        .unwrap_or_else(|_| jni::objects::JObject::null());
        if decor.is_null() {
            return Some(0);
        }
        jni_try!(
            env,
            "View.getRootWindowInsets",
            env.call_method(&decor, "getRootWindowInsets", "()Landroid/view/WindowInsets;", &[])
        )
        .l()
        .unwrap_or_else(|_| jni::objects::JObject::null())
    } else {
        insets
    };
    if insets.is_null() {
        return Some(0);
    }

    let ime_type = jni_try!(
        env,
        "WindowInsets.Type.ime",
        env.call_static_method("android/view/WindowInsets$Type", "ime", "()I", &[])
    )
    .i()
    .unwrap_or(0);

    let bar = jni_try!(
        env,
        "WindowInsets.getInsets",
        env.call_method(
            &insets,
            "getInsets",
            "(I)Landroid/graphics/Insets;",
            &[JValue::Int(ime_type)],
        )
    )
    .l()
    .unwrap_or_else(|_| jni::objects::JObject::null());
    if bar.is_null() {
        return Some(0);
    }

    let bottom = jni_try!(
        env,
        "Insets.getBottom",
        env.call_method(&bar, "getBottom", "()I", &[])
    )
    .i()
    .unwrap_or(0);
    Some(bottom.max(0))
}
