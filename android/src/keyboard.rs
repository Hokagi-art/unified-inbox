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

/// The IME's height in pixels, or `None` when the activity cannot be read right now.
#[cfg(target_os = "android")]
fn ime_height(env: &mut jni::JNIEnv, activity: &jni::objects::JObject) -> Option<i32> {
    use jni::objects::JValue;

    // `getInsets(WindowInsets.Type.ime())` arrived in API 30. Below that the activity still resizes
    // itself, so there is nothing to lift.
    let sdk = env
        .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
        .ok()?
        .i()
        .ok()?;
    if sdk < 30 {
        return Some(0);
    }

    let insets = env
        .call_method(
            activity,
            "getRootWindowInsets",
            "()Landroid/view/WindowInsets;",
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    if insets.is_null() {
        return Some(0);
    }

    let ime_type = env
        .call_static_method("android/view/WindowInsets$Type", "ime", "()I", &[])
        .ok()?
        .i()
        .ok()?;
    let bar = env
        .call_method(
            &insets,
            "getInsets",
            "(I)Landroid/graphics/Insets;",
            &[JValue::Int(ime_type)],
        )
        .ok()?
        .l()
        .ok()?;
    let bottom = env
        .call_method(&bar, "getBottom", "()I", &[])
        .ok()?
        .i()
        .ok()?;
    Some(bottom.max(0))
}
