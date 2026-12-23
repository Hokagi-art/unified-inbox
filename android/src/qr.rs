//! Renders a pairing payload as a QR image for the pairing screen.
//!
//! The payload is the same string the other device parses with
//! `unified_relay_client::parse_qr_payload`, so this module only draws it.

use qrcode::{EcLevel, QrCode};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Render `payload` as a square QR image, black on white.
///
/// The image is returned unscaled: the UI sizes it, and a QR code stays scannable as long as the
/// screen keeps the module edges sharp, which is why the image is not smoothed by the layout.
pub fn render(payload: &str) -> Result<Image, String> {
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
        .map_err(|error| format!("cannot encode the pairing payload: {error}"))?;
    let width = code.width() as u32;
    if width == 0 {
        return Err("the QR encoder produced an empty code".to_owned());
    }

    let colors = code.to_colors();
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, width);
    let stride = buffer.width() as usize;
    let pixels = buffer.make_mut_slice();

    for y in 0..width as usize {
        for x in 0..width as usize {
            let dark = colors
                .get(y * width as usize + x)
                .map(|color| *color == qrcode::Color::Dark)
                .unwrap_or(false);
            let value = if dark { 0 } else { 255 };
            let pixel = &mut pixels[y * stride + x];
            pixel.r = value;
            pixel.g = value;
            pixel.b = value;
            pixel.a = 255;
        }
    }

    Ok(Image::from_rgba8(buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_payload_renders() {
        let payload = "unified-inbox://pair?v=1&relay=https%3A%2F%2Frelay.example&account=acc-1&pid=p1&secret=s1";
        let image = render(payload).expect("renders");
        assert!(image.size().width > 0);
    }

    #[test]
    fn an_absurd_payload_is_an_error_not_a_panic() {
        let payload = "x".repeat(5000);
        assert!(render(&payload).is_err());
    }
}
