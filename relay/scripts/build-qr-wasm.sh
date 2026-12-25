#!/bin/sh
# Build the QR module the relay renders pairing codes with.
#
# It comes from the same crate the app draws its pairing screen with, so the two cannot drift: a
# second encoder would be a second thing to get wrong, and a code that is nearly right does not scan.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target_dir=${CARGO_TARGET_DIR:-"$here/../target"}
cargo build --manifest-path "$here/../Cargo.toml" -p unified-qr-wasm \
  --target wasm32-unknown-unknown --release
cp "$target_dir/wasm32-unknown-unknown/release/unified_qr_wasm.wasm" "$here/src/qr_module.wasm"
echo "qr module: $here/src/qr_module.wasm ($(wc -c < "$here/src/qr_module.wasm") bytes)"
