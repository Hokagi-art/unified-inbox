//! A safe wrapper around TDLib's JSON interface.
//!
//! TDLib ships a C interface, `tdjson`, with five functions: create, send, receive, execute
//! and destroy. Everything else is JSON in and JSON out, which is why this wrapper is small.
//!
//! The native library is not vendored. To build with this module:
//!
//! ```text
//! git clone https://github.com/tdlib/td && cd td && mkdir build && cd build
//! cmake -DCMAKE_BUILD_TYPE=Release .. && cmake --build . --target tdjson
//! ```
//!
//! then put `libtdjson` on the link path. On Android, build it with the NDK and ship the
//! `.so` in `jniLibs`. `docs/channels/telegram.md` has the full sequence, including the
//! `api_id` and `api_hash` a user account needs.
//!
//! # Threading
//!
//! TDLib's own rule: one thread calls `td_json_client_receive` at a time. The wrapper holds a
//! mutex around receive so several threads can call it safely, and marks the client `Send` and
//! `Sync` on that basis. `send` and `execute` are safe to call from any thread.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::fmt;
use std::sync::Mutex;

use serde_json::{json, Value};

use unified_core::{Error, Result};

mod ffi {
    use std::os::raw::c_char;

    /// Opaque TDLib client handle.
    #[repr(C)]
    pub struct TdJsonClient {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn td_json_client_create() -> *mut TdJsonClient;
        pub fn td_json_client_send(client: *mut TdJsonClient, request: *const c_char);
        pub fn td_json_client_receive(client: *mut TdJsonClient, timeout: f64) -> *mut c_char;
        pub fn td_json_client_execute(
            client: *mut TdJsonClient,
            request: *const c_char,
        ) -> *mut c_char;
        pub fn td_json_client_destroy(client: *mut TdJsonClient);
    }
}

/// How TDLib is configured for one account.
///
/// `api_id` and `api_hash` come from <https://my.telegram.org> and belong to the user, not to
/// this project. Every account gets its own `database_directory`, because two TDLib clients
/// sharing one directory corrupt each other.
#[derive(Clone, PartialEq, Eq)]
pub struct TdlibConfig {
    /// Application id from my.telegram.org.
    pub api_id: i32,
    /// Application hash from my.telegram.org.
    pub api_hash: String,
    /// Per-account directory TDLib keeps its database in.
    pub database_directory: String,
    /// Per-account directory for downloaded files.
    pub files_directory: String,
    /// Use Telegram's test data centre.
    pub use_test_dc: bool,
}

impl TdlibConfig {
    /// Build a config.
    pub fn new(
        api_id: i32,
        api_hash: impl Into<String>,
        database_directory: impl Into<String>,
        files_directory: impl Into<String>,
    ) -> Self {
        Self {
            api_id,
            api_hash: api_hash.into(),
            database_directory: database_directory.into(),
            files_directory: files_directory.into(),
            use_test_dc: false,
        }
    }

    /// Point at the test data centre, for development.
    pub fn with_test_dc(mut self, use_test_dc: bool) -> Self {
        self.use_test_dc = use_test_dc;
        self
    }

    /// The `setTdlibParameters` request TDLib needs before anything else.
    pub fn parameters_request(&self, extra: u64) -> Value {
        json!({
            "@type": "setTdlibParameters",
            "@extra": extra.to_string(),
            "database_directory": self.database_directory,
            "files_directory": self.files_directory,
            "use_message_database": true,
            "use_secret_chats": true,
            "api_id": self.api_id,
            "api_hash": self.api_hash,
            "system_language_code": "en",
            "device_model": "unified-inbox",
            "system_version": "android",
            "application_version": env!("CARGO_PKG_VERSION"),
            "enable_storage_optimizer": true,
            "use_test_dc": self.use_test_dc,
        })
    }
}

impl fmt::Debug for TdlibConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TdlibConfig")
            .field("api_id", &self.api_id)
            .field("api_hash", &"<redacted>")
            .field("database_directory", &self.database_directory)
            .field("use_test_dc", &self.use_test_dc)
            .finish()
    }
}

/// A TDLib client.
pub struct TdJsonClient {
    raw: *mut ffi::TdJsonClient,
    receive_guard: Mutex<()>,
}

impl fmt::Debug for TdJsonClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TdJsonClient(<tdjson handle>)")
    }
}

// Safety: the handle is only dereferenced inside TDLib's own functions, receive is serialized
// by the mutex, and the handle is owned by this struct for its whole life.
unsafe impl Send for TdJsonClient {}
unsafe impl Sync for TdJsonClient {}

impl TdJsonClient {
    /// Create a client. TDLib starts its own threads here.
    pub fn new() -> Result<Self> {
        let raw = unsafe { ffi::td_json_client_create() };
        if raw.is_null() {
            return Err(Error::Transport(
                "td_json_client_create returned a null handle".to_owned(),
            ));
        }
        Ok(Self {
            raw,
            receive_guard: Mutex::new(()),
        })
    }

    /// Send a request without waiting for the answer.
    pub fn send(&self, request: &Value) -> Result<()> {
        let text = serde_json::to_string(request)?;
        let cstring = CString::new(text).map_err(|error| {
            Error::InvalidPayload(format!("TDLib request contains a NUL byte: {error}"))
        })?;
        unsafe { ffi::td_json_client_send(self.raw, cstring.as_ptr()) };
        Ok(())
    }

    /// Wait up to `timeout_secs` for the next update. `None` means nothing arrived.
    pub fn receive(&self, timeout_secs: f64) -> Option<Value> {
        let _guard = self.receive_guard.lock().ok()?;
        let pointer = unsafe { ffi::td_json_client_receive(self.raw, timeout_secs) };
        if pointer.is_null() {
            return None;
        }
        // TDLib owns the string and may reuse it on the next call, so copy it now.
        let text = unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned();
        serde_json::from_str(&text).ok()
    }

    /// Run a synchronous TDLib method. `None` when TDLib does not answer synchronously.
    pub fn execute(&self, request: &Value) -> Option<Value> {
        let text = serde_json::to_string(request).ok()?;
        let cstring = CString::new(text).ok()?;
        let pointer = unsafe { ffi::td_json_client_execute(self.raw, cstring.as_ptr()) };
        if pointer.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned();
        serde_json::from_str(&text).ok()
    }
}

impl Drop for TdJsonClient {
    fn drop(&mut self) {
        unsafe { ffi::td_json_client_destroy(self.raw) };
    }
}
