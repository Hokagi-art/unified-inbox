//! The pairing payload as a QR code, for the relay to render.
//!
//! One encoder, not two: this uses the same crate and the same error-correction level as
//! `android/src/qr.rs`, which draws the pairing screen. A second implementation would be a second
//! thing to get wrong, and the two only have to disagree once for a scan to fail in the field.
//!
//! The exports are a plain C ABI so the Worker can load this as a compiled wasm module with no
//! bindgen step: allocate a buffer, write the payload into it, call `render_svg`, read the result
//! out of the same memory.

use qrcode::{EcLevel, QrCode};

/// Allocate `len` bytes inside the module's memory and hand back the pointer.
///
/// # Safety
/// The caller must pass the returned pointer back to [`dealloc`] with the same length.
#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len);
    let pointer = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    pointer
}

/// Free a buffer from [`alloc`].
///
/// # Safety
/// `pointer` must come from [`alloc`] with the same `len`, and must not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn dealloc(pointer: *mut u8, len: usize) {
    if pointer.is_null() {
        return;
    }
    drop(Vec::from_raw_parts(pointer, 0, len));
}

/// Render a payload as an SVG, returning `(pointer << 32) | length` for the caller to read.
///
/// # Safety
/// `pointer` must point at `len` readable bytes in this module's memory.
#[no_mangle]
pub unsafe extern "C" fn render_svg(pointer: *const u8, len: usize) -> u64 {
    let payload = std::slice::from_raw_parts(pointer, len);
    let Ok(text) = std::str::from_utf8(payload) else {
        return pack(&render_error("the payload is not text"));
    };
    pack(&match svg(text) {
        Ok(svg) => svg,
        Err(error) => render_error(&error),
    })
}

fn pack(bytes: &[u8]) -> u64 {
    let mut buffer = bytes.to_vec().into_boxed_slice();
    let pointer = buffer.as_mut_ptr() as u64;
    let len = buffer.len() as u64;
    std::mem::forget(buffer);
    (pointer << 32) | len
}

fn render_error(message: &str) -> Vec<u8> {
    format!("error: {message}").into_bytes()
}

/// The SVG for `payload`, one black square per dark module, on a white background with the four
/// module quiet zone the specification asks for.
pub fn svg(payload: &str) -> Result<Vec<u8>, String> {
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
        .map_err(|error| format!("cannot encode the payload: {error}"))?;
    let width = code.width();
    if width == 0 {
        return Err("the encoder produced an empty code".to_string());
    }
    let colors = code.to_colors();
    let quiet = 4usize;
    let side = width + quiet * 2;

    let mut out = String::with_capacity(side * side * 8);
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{side}\" height=\"{side}\" viewBox=\"0 0 {side} {side}\" shape-rendering=\"crispEdges\">"
    ));
    out.push_str(&format!(
        "<rect width=\"{side}\" height=\"{side}\" fill=\"#ffffff\"/><path fill=\"#000000\" d=\""
    ));
    for y in 0..width {
        for x in 0..width {
            let dark = colors
                .get(y * width + x)
                .map(|color| *color == qrcode::Color::Dark)
                .unwrap_or(false);
            if dark {
                out.push_str(&format!("M{} {}h1v1h-1z", x + quiet, y + quiet));
            }
        }
    }
    out.push_str("\"/></svg>");
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The modules this module draws must be the modules the app draws: same crate, same level,
    /// same payload, and a comparison of every module rather than a spot check.
    #[test]
    fn the_svg_matches_the_encoder_the_app_uses() {
        let payload = "unified-inbox://pair?v=1&relay=https%3A%2F%2Frelay.example&account=acc-1&pid=p1&secret=s1";
        let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M).unwrap();
        let width = code.width();
        let colors = code.to_colors();
        let svg = String::from_utf8(svg(payload).unwrap()).unwrap();

        let mut expected = String::new();
        for y in 0..width {
            for x in 0..width {
                if colors[y * width + x] == qrcode::Color::Dark {
                    expected.push_str(&format!("M{} {}h1v1h-1z", x + 4, y + 4));
                }
            }
        }
        assert!(
            svg.contains(&expected),
            "the drawn modules are not the encoder's modules"
        );
        assert_eq!(code.width() + 8, width + 8);
    }

    #[test]
    fn an_absurd_payload_is_an_error_not_a_panic() {
        let payload = "x".repeat(5000);
        assert!(svg(&payload).is_err());
    }

    #[test]
    fn a_real_pairing_payload_renders_at_version_ten() {
        // The payload length is not a constant: it carries the relay's URL. This one is 193
        // characters, which is what an https relay address of that length gives.
        let payload = "unified-inbox://pair?v=1&relay=https://relay.example.com&account=67761d61-88f4-4653-a21a-d9eb0bca161c&pid=d8a7b136-7fd3-44bb-9b35-5e1fe4b78caf&secret=xTfSHN07NNFT9x3Fv9oc6UzFbVL_PyF2TSq2lLg4iIM";
        assert_eq!(payload.len(), 193);
        let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M).unwrap();
        assert_eq!(
            code.width(),
            57,
            "193 characters at ECC M is a version 10 code"
        );

        // A longer relay URL, like a workers.dev subdomain, must still encode, and it is the
        // version that changes, not the caller.
        let long = format!("{payload}&pad={}", "x".repeat(40));
        let code = QrCode::with_error_correction_level(long.as_bytes(), EcLevel::M).unwrap();
        assert!(
            code.width() > 57,
            "a longer payload moves to a bigger code, not a failure"
        );
    }
}
