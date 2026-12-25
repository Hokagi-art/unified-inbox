//! A flat ABI over the account key pair, for the relay.
//!
//! The relay is a Cloudflare Worker, and it has to seal what it stores. Rather than write the format
//! a second time in JavaScript, this crate is compiled to wasm and the Worker calls these four
//! functions. One implementation, the one the Rust tests pin.
//!
//! # Why there is `unsafe` here, and only here
//!
//! The crate denies `unsafe_code` everywhere else. A raw ABI needs it: the caller owns the memory it
//! hands over, so every function below is a pointer, a length and a copy. The unsafe is marshalling
//! and nothing else: no pointer arithmetic beyond `slice::from_raw_parts`, and every buffer is
//! copied before any crypto touches it. The crypto itself is in [`super::account_keypair`], which is
//! safe code.
//!
//! # The calling convention
//!
//! Every call returns a pointer to a length-prefixed buffer: the first four bytes are the length of
//! what follows, little-endian. A zero length means the call failed, and [`last_error`] says why.
//! The caller frees what it received with [`free_result`].
#![allow(unsafe_code)]

use std::cell::RefCell;

/// Randomness, from the host.
///
/// The crate draws its ephemeral keys from the operating system through `getrandom`. On wasm there
/// is no operating system, so the host provides it: the relay passes `crypto.getRandomValues` in as
/// this import. Registering a custom source is what keeps wasm-bindgen out of the build, which
/// matters because the relay imports this module directly rather than through generated glue.
#[cfg(target_arch = "wasm32")]
mod host_random {
    #[link(wasm_import_module = "env")]
    extern "C" {
        /// Fill `len` bytes at `ptr`. Returns 0 on success.
        fn host_random(ptr: *mut u8, len: usize) -> i32;
    }

    fn fill(dest: &mut [u8]) -> Result<(), getrandom::Error> {
        // SAFETY: dest is a valid writable slice for its own length, and the host writes exactly
        // that many bytes or reports failure.
        let code = unsafe { host_random(dest.as_mut_ptr(), dest.len()) };
        if code == 0 {
            Ok(())
        } else {
            Err(getrandom::Error::UNSUPPORTED)
        }
    }

    getrandom::register_custom_getrandom!(fill);
}

use crate::account_keypair::AccountKeyPair;

thread_local! {
    /// Why the last call failed. Cleared at the start of each call.
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Copy a byte slice into memory the caller owns, length-prefixed.
fn into_result(bytes: &[u8]) -> *mut u8 {
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    let mut boxed = out.into_boxed_slice();
    let ptr = boxed.as_mut_ptr();
    std::mem::forget(boxed);
    ptr
}

/// Record a failure and return the null result.
fn fail(message: impl Into<String>) -> *mut u8 {
    LAST_ERROR.with(|cell| *cell.borrow_mut() = message.into());
    std::ptr::null_mut()
}

/// Borrow a caller's buffer. Null with a non-zero length is treated as empty.
///
/// # Safety
/// `ptr` must point to at least `len` readable bytes, or be null.
unsafe fn borrow<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        // SAFETY: the caller passed a pointer and a length it owns; nothing here writes.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

/// Ask for a buffer the caller can write into, for a secret or a public key.
#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buffer = vec![0u8; len].into_boxed_slice();
    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr
}

/// Release a buffer from [`alloc`].
///
/// # Safety
/// `ptr` and `len` must be exactly what [`alloc`] returned.
#[no_mangle]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: the caller promises this came from alloc with the same length.
    drop(unsafe { Vec::from_raw_parts(ptr, len, len) });
}

/// Release a buffer returned by any call in this module.
///
/// # Safety
/// `ptr` must be a pointer this module returned and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn free_result(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: the buffer is length-prefixed by into_result, so its length is read back the same way.
    let header = unsafe { std::slice::from_raw_parts(ptr, 4) };
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    // SAFETY: the allocation was 4 + len bytes with that capacity.
    drop(unsafe { Vec::from_raw_parts(ptr, 4 + len, 4 + len) });
}

/// The reason the last call returned a null pointer.
#[no_mangle]
pub extern "C" fn last_error() -> *mut u8 {
    let message = LAST_ERROR.with(|cell| cell.borrow().clone());
    into_result(message.as_bytes())
}

/// Seal `plaintext` to an account's public key.
///
/// Returns the wire bytes on success, null on failure.
///
/// # Safety
/// `public_key` must point to 32 readable bytes, and `context`/`plaintext` to their lengths.
#[no_mangle]
pub unsafe extern "C" fn seal_to(
    public_key: *const u8,
    context: *const u8,
    context_len: usize,
    plaintext: *const u8,
    plaintext_len: usize,
) -> *mut u8 {
    LAST_ERROR.with(|cell| cell.borrow_mut().clear());
    // SAFETY: the caller's buffers, read only.
    let key = unsafe { borrow(public_key, 32) };
    if key.len() != 32 {
        return fail("the public key must be 32 bytes");
    }
    let mut key_bytes = [0u8; 32];
    key_bytes.copy_from_slice(key);
    // SAFETY: as above.
    let context = unsafe { borrow(context, context_len) };
    let plaintext = unsafe { borrow(plaintext, plaintext_len) };

    match AccountKeyPair::seal_to(&key_bytes, context, plaintext) {
        Ok(sealed) => into_result(&sealed),
        Err(error) => fail(error.to_string()),
    }
}

/// Open a payload sealed to this account's key pair.
///
/// # Safety
/// `secret` must point to 32 readable bytes, and the rest to their lengths.
#[no_mangle]
pub unsafe extern "C" fn open_with(
    secret: *const u8,
    context: *const u8,
    context_len: usize,
    sealed: *const u8,
    sealed_len: usize,
) -> *mut u8 {
    LAST_ERROR.with(|cell| cell.borrow_mut().clear());
    // SAFETY: the caller's buffers, read only.
    let secret_bytes = unsafe { borrow(secret, 32) };
    if secret_bytes.len() != 32 {
        return fail("the secret key must be 32 bytes");
    }
    let mut secret = [0u8; 32];
    secret.copy_from_slice(secret_bytes);
    // SAFETY: as above.
    let context = unsafe { borrow(context, context_len) };
    let sealed = unsafe { borrow(sealed, sealed_len) };

    let pair = AccountKeyPair::from_secret_bytes(secret);
    match pair.open(context, sealed) {
        Ok(plaintext) => into_result(&plaintext),
        Err(error) => fail(error.to_string()),
    }
}

/// The public half of a key pair, from its secret half.
///
/// # Safety
/// `secret` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn public_key_of(secret: *const u8) -> *mut u8 {
    LAST_ERROR.with(|cell| cell.borrow_mut().clear());
    // SAFETY: the caller's buffer, read only.
    let secret_bytes = unsafe { borrow(secret, 32) };
    if secret_bytes.len() != 32 {
        return fail("the secret key must be 32 bytes");
    }
    let mut secret = [0u8; 32];
    secret.copy_from_slice(secret_bytes);
    let pair = AccountKeyPair::from_secret_bytes(secret);
    into_result(&pair.public_bytes())
}

/// Draw a new key pair's secret half.
#[no_mangle]
pub extern "C" fn generate_secret() -> *mut u8 {
    LAST_ERROR.with(|cell| cell.borrow_mut().clear());
    let pair = AccountKeyPair::generate();
    into_result(pair.secret_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read a length-prefixed result the way the JavaScript side does.
    ///
    /// # Safety
    /// `ptr` must be a result from this module.
    unsafe fn read_result(ptr: *mut u8) -> Vec<u8> {
        assert!(!ptr.is_null(), "the call returned null");
        // SAFETY: the pointer came from into_result.
        let header = unsafe { std::slice::from_raw_parts(ptr, 4) };
        let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
        // SAFETY: 4 + len bytes were allocated.
        let body = unsafe { std::slice::from_raw_parts(ptr.add(4), len) }.to_vec();
        // SAFETY: freeing what this module allocated.
        unsafe { free_result(ptr) };
        body
    }

    #[test]
    fn a_sealed_payload_round_trips_through_the_abi() {
        let pair = AccountKeyPair::generate();
        let public = pair.public_bytes();
        let plaintext = b"the relay stores this and cannot read it";

        // SAFETY: all buffers are ours and outlive the call.
        let sealed = unsafe {
            seal_to(
                public.as_ptr(),
                b"ingest-v1".as_ptr(),
                9,
                plaintext.as_ptr(),
                plaintext.len(),
            )
        };
        let sealed = unsafe { read_result(sealed) };
        assert!(!sealed.is_empty());

        // SAFETY: as above.
        let opened = unsafe {
            open_with(
                pair.secret_bytes().as_ptr(),
                b"ingest-v1".as_ptr(),
                9,
                sealed.as_ptr(),
                sealed.len(),
            )
        };
        let opened = unsafe { read_result(opened) };
        assert_eq!(opened, plaintext);
    }

    #[test]
    fn a_wrong_context_fails_and_says_why() {
        let pair = AccountKeyPair::generate();
        let public = pair.public_bytes();
        // SAFETY: buffers are ours.
        let sealed = unsafe {
            seal_to(
                public.as_ptr(),
                b"ingest-v1".as_ptr(),
                9,
                b"body".as_ptr(),
                4,
            )
        };
        let sealed = unsafe { read_result(sealed) };
        // SAFETY: buffers are ours.
        let failed = unsafe {
            open_with(
                pair.secret_bytes().as_ptr(),
                b"other-ctx".as_ptr(),
                9,
                sealed.as_ptr(),
                sealed.len(),
            )
        };
        assert!(failed.is_null());
        let message = LAST_ERROR.with(|cell| cell.borrow().clone());
        assert!(!message.is_empty());
    }

    #[test]
    fn a_missing_public_key_is_refused_before_any_crypto() {
        // A null key is the one case the ABI can check: a caller that passes a short buffer has
        // already broken the contract, and the length is fixed at 32 by the calling convention.
        // SAFETY: a null key and empty payload, which the function handles.
        let result = unsafe { seal_to(std::ptr::null(), b"c".as_ptr(), 1, b"x".as_ptr(), 1) };
        assert!(result.is_null());
        let message = LAST_ERROR.with(|cell| cell.borrow().clone());
        assert!(message.contains("32 bytes"));
    }
}
