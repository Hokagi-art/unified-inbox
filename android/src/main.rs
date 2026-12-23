//! Desktop entry point, for developing the UI without an emulator.
//!
//! `UNIFIED_INBOX_DATA_DIR` decides where the SQLite file and the vault live; the default is
//! `./data` next to the binary.

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = std::env::var("UNIFIED_INBOX_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./data"));

    unified_inbox_app::run(data_dir)
}
