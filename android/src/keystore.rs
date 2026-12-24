//! The Android Keystore, reached from Rust.
//!
//! The vault key is 32 bytes that seal everything else the app stores. Until this module existed it
//! was a plain file beside the vault, so a copy of the app's data directory was enough to open it.
//! Now the file holds the key wrapped by an AES-256-GCM key inside the Android Keystore, which
//! never exports that key: it only encrypts and decrypts on request.
//!
//! Keystore has no stable C API, so the encrypt and decrypt live in one small Java class
//! (`app/src/main/java/dev/unifiedinbox/app/KeystoreBox.java`) and this module is only the bridge
//! to it. The bridge deliberately does the class lookup through the activity's own class loader:
//! `FindClass` from a native thread that the Java runtime did not create resolves against the
//! system loader, which cannot see application classes, and the failure looks like a missing
//! class rather than a loader problem.
//!
//! Everything here can fail, and every failure is reported rather than swallowed: a vault whose
//! key cannot be unwrapped must stop the app with a clear message, because the alternative is
//! starting empty and looking like the accounts were wiped.

#![allow(unsafe_code)]

use jni::objects::{JByteArray, JClass, JObject, JString, JValue};
use jni::JavaVM;

use unified_core::{Error, Result};

/// The Java class that owns the Keystore calls.
const CLASS: &str = "dev.unifiedinbox.app.KeystoreBox";

/// Whether the Keystore can be reached at all. False before the activity exists.
pub fn available() -> bool {
    crate::keyboard::android_app().is_some()
}

/// Wrap `key` under the Keystore key, creating that key on first use.
pub fn wrap(key: &[u8]) -> Result<Vec<u8>> {
    call("wrap", key)
}

/// Unwrap a blob written by [`wrap`].
pub fn unwrap(blob: &[u8]) -> Result<Vec<u8>> {
    call("unwrap", blob)
}

/// Whether the blob says the wrapping key is in StrongBox, so Settings can say what protects it.
pub fn is_hardware_backed(blob: &[u8]) -> bool {
    // Layout: version, flags, IV length, IV, ciphertext. Bit 0 of the flags is StrongBox.
    blob.len() >= 3 && blob[1] & 1 == 1
}

fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    let app = crate::keyboard::android_app().ok_or_else(|| {
        Error::Crypto("the keystore is not reachable before the activity exists".to_owned())
    })?;
    // SAFETY: both pointers come from the Android runtime and outlive this call.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }
        .map_err(|error| Error::Crypto(format!("no JVM handle: {error}")))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| Error::Crypto(format!("cannot attach to the JVM: {error}")))?;

    // SAFETY: the activity is owned by the Android runtime and outlives this call.
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };

    let loader = match env
        .call_method(&activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .and_then(|value| value.l())
    {
        Ok(loader) => loader,
        Err(error) => return Err(describe(&mut env, "getClassLoader", error)),
    };

    let name = match env.new_string(CLASS) {
        Ok(name) => name,
        Err(error) => return Err(describe(&mut env, "class name", error)),
    };
    let loaded = match env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::from(&name)],
        )
        .and_then(|value| value.l())
    {
        Ok(class) => class,
        Err(error) => return Err(describe(&mut env, "loadClass", error)),
    };
    let class = JClass::from(loaded);

    let bytes = match env.byte_array_from_slice(input) {
        Ok(bytes) => bytes,
        Err(error) => return Err(describe(&mut env, "byte array", error)),
    };
    let result = match env
        .call_static_method(class, method, "([B)[B", &[JValue::from(&bytes)])
        .and_then(|value| value.l())
    {
        Ok(result) => result,
        Err(error) => return Err(describe(&mut env, method, error)),
    };

    let array = JByteArray::from(result);
    match env.convert_byte_array(&array) {
        Ok(bytes) => Ok(bytes),
        Err(error) => Err(describe(&mut env, "reading the result", error)),
    }
}

/// Turn a JNI failure into an error with the Java exception's own message when there is one.
///
/// A pending exception would abort the process on the next JNI call, so it is always cleared here.
fn describe(env: &mut jni::JNIEnv, what: &str, error: jni::errors::Error) -> Error {
    let mut message = format!("keystore {what}: {error}");
    if let Ok(true) = env.exception_check() {
        if let Ok(throwable) = env.exception_occurred() {
            if let Ok(value) = env.call_method(&throwable, "toString", "()Ljava/lang/String;", &[]) {
                if let Ok(text) = value.l() {
                    let text = JString::from(text);
                    // Copied out before the Java string is dropped: the borrowed view does not
                    // outlive the local that owns it.
                    let owned = env
                        .get_string(&text)
                        .ok()
                        .map(|java| java.to_string_lossy().into_owned());
                    if let Some(owned) = owned {
                        message = format!("keystore {what}: {owned}");
                    }
                }
            }
        }
        let _ = env.exception_clear();
    }
    Error::Crypto(message)
}
