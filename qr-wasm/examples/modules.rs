//! Print the module matrix the app's encoder produces, so the relay's wasm can be compared to it.
//!
//! The app draws its pairing screen with `QrCode::with_error_correction_level(payload, M)`. This
//! example runs exactly that and prints the result as JSON: the payload, the width, and one string
//! of 0s and 1s per row. `relay/test/qr_route.test.mjs` renders the same payload through the wasm
//! module and compares every module.

use qrcode::{EcLevel, QrCode};

fn main() {
    for payload in std::env::args().skip(1) {
        let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
            .expect("the payload encodes");
        let width = code.width();
        let colors = code.to_colors();
        let rows: Vec<String> = (0..width)
            .map(|y| {
                (0..width)
                    .map(|x| {
                        if colors[y * width + x] == qrcode::Color::Dark {
                            '1'
                        } else {
                            '0'
                        }
                    })
                    .collect()
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({ "payload": payload, "width": width, "rows": rows })
        );
    }
}
