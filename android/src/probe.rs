//! The emulator leg's way in, and only in a debug build.
//!
//! The leg cannot tap the reaction control: Slint's Android backend publishes no accessibility nodes,
//! so nothing on screen can be found by name. It also cannot write into the app's data directory,
//! because `run-as` refused every attempt in the runs of 25 December 2026. What is left is an
//! explicit intent, which needs no permission and no debuggable package.
//!
//! # Why this is behind `debug_assertions`
//!
//! An exported activity can receive an explicit intent from any app on the device, not only from
//! adb. A release build must not have a path where a stranger's intent opens a screen and the app
//! reports what it did. So the reading code is compiled only in a debug build, and the release arm
//! below returns `false` without looking at anything.

/// What the last intent asked for.
#[cfg(all(target_os = "android", debug_assertions))]
static ASKED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The extra the leg passes, and the value it passes.
#[cfg(all(target_os = "android", debug_assertions))]
const TEST_ACTION: &str = "test_action";
#[cfg(all(target_os = "android", debug_assertions))]
const OPEN_PICKER: &str = "open_picker";

/// Whether the app was started with an intent that asks for the reaction picker to be open.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn open_picker_requested() -> bool {
    ASKED.load(std::sync::atomic::Ordering::Relaxed) == 1
}

/// A release build, or a desktop build, never asks for the picker.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn open_picker_requested() -> bool {
    false
}

/// Read `test_action` from the activity's intent, say what it was, and record it.
///
/// Printing what was actually received is the point: a leg that fails should say which way it
/// failed, not go quiet.
#[cfg(all(target_os = "android", debug_assertions))]
#[allow(unsafe_code)]
pub fn note_intent(app: &slint::android::AndroidApp) {
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }) else {
        eprintln!("probe: no Java VM, so no intent was read");
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        eprintln!("probe: could not attach to the Java thread, so no intent was read");
        return;
    };
    // SAFETY: the activity outlives this call; the Android runtime owns it.
    let activity =
        unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };

    let intent = match env
        .call_method(&activity, "getIntent", "()Landroid/content/Intent;", &[])
        .and_then(|value| value.l())
    {
        Ok(intent) => intent,
        Err(error) => {
            eprintln!("probe: the activity has no readable intent: {error}");
            return;
        }
    };

    let key = match env.new_string(TEST_ACTION) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("probe: could not build the extra name: {error}");
            return;
        }
    };

    let value = env.call_method(
        &intent,
        "getStringExtra",
        "(Ljava/lang/String;)Ljava/lang/String;",
        &[(&key).into()],
    );

    match value.and_then(|value| value.l()) {
        Ok(text) if !text.is_null() => {
            let received: String = env
                .get_string(&text.into())
                .map(|s| s.into())
                .unwrap_or_else(|_| "<unreadable>".to_owned());
            eprintln!("probe: intent {TEST_ACTION}={received}");
            if received == OPEN_PICKER {
                ASKED.store(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        Ok(_) => eprintln!("probe: the intent carries no {TEST_ACTION} extra"),
        Err(error) => eprintln!("probe: could not read {TEST_ACTION}: {error}"),
    }
}

/// A release build on Android reads no intent at all.
#[cfg(all(target_os = "android", not(debug_assertions)))]
pub fn note_intent(_app: &slint::android::AndroidApp) {}
