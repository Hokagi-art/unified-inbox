//! The foreground service that keeps this app's process - and with it the socket - alive.
//!
//! A socket in a backgrounded process is the first thing Android takes away. A foreground service
//! with a permanent, silent, low-importance notification is the supported way to say "this process
//! is doing something the person asked for, keep it". The service itself is three lines of Java
//! (`SocketService`); this module only asks it to start, and logs what happened.
//!
//! `specialUse` rather than `dataSync` on purpose: a `dataSync` service is limited to a few hours a
//! day and this connection has no end time. The subtype property in the manifest says in one
//! sentence what the service is for, which is what Google's policy asks of `specialUse`.
//!
//! Nothing here is allowed to fail the app. A refused service means the socket lives only while the
//! app is open, which is exactly how the app worked before this existed - and the log line says so.

/// The Java class that owns the service.
#[cfg(target_os = "android")]
const CLASS: &str = "dev.unifiedinbox.app.SocketService";

/// Ask Android to run the socket's foreground service. Idempotent on the Java side.
#[cfg(target_os = "android")]
pub fn ensure_started() -> Result<(), String> {
    use jni::objects::{JClass, JObject, JValue};
    use jni::JavaVM;

    let app = crate::keyboard::android_app()
        .ok_or_else(|| "the activity does not exist yet".to_owned())?;
    // SAFETY: both pointers come from the Android runtime and outlive this call.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }
        .map_err(|error| format!("no JVM handle: {error}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| format!("cannot attach to the JVM: {error}"))?;
    // SAFETY: the activity is owned by the Android runtime and outlives this call.
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };

    // Through the activity's own class loader: a lookup by name from a thread the Java runtime did
    // not create resolves against the system loader, which cannot see application classes.
    let loader = env
        .call_method(&activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .and_then(|value| value.l())
        .map_err(|error| describe(&mut env, "getClassLoader", error))?;
    let name = env
        .new_string(CLASS)
        .map_err(|error| describe(&mut env, "class name", error))?;
    let loaded = env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::from(&name)],
        )
        .and_then(|value| value.l())
        .map_err(|error| describe(&mut env, "loadClass", error))?;
    let class = JClass::from(loaded);

    env.call_static_method(
        class,
        "ensureStarted",
        "(Landroid/content/Context;)V",
        &[JValue::from(&activity)],
    )
    .map_err(|error| describe(&mut env, "ensureStarted", error))?;
    Ok(())
}

/// The desktop build has no services and no process to keep: nothing to ask for.
#[cfg(not(target_os = "android"))]
pub fn ensure_started() -> Result<(), String> {
    Ok(())
}

/// Turn a JNI failure into a sentence, with the Java exception's own words when there are any.
///
/// A pending exception would abort the process on the next JNI call, so it is always cleared.
#[cfg(target_os = "android")]
fn describe(env: &mut jni::JNIEnv, what: &str, error: jni::errors::Error) -> String {
    let mut message = format!("{what}: {error}");
    if let Ok(true) = env.exception_check() {
        if let Ok(throwable) = env.exception_occurred() {
            if let Ok(value) = env.call_method(&throwable, "toString", "()Ljava/lang/String;", &[]) {
                if let Ok(text) = value.l() {
                    let text = jni::objects::JString::from(text);
                    // Copied out before the Java string is dropped: the borrowed view does not
                    // outlive the local that owns it.
                    let owned = env
                        .get_string(&text)
                        .ok()
                        .map(|java| java.to_string_lossy().into_owned());
                    if let Some(owned) = owned {
                        message = format!("{what}: {owned}");
                    }
                }
            }
        }
        let _ = env.exception_clear();
    }
    message
}
