#!/bin/sh
# Build the sealing module and put it where the Worker entry imports it from.
#
# The relay has one implementation of the envelope format, and it is the Rust crate the app uses.
# Building it here instead of committing the binary keeps the two from drifting.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target_dir=${CARGO_TARGET_DIR:-"$here/../target"}
cargo build --manifest-path "$here/../Cargo.toml" -p unified-crypto \
  --target wasm32-unknown-unknown --release
cp "$target_dir/wasm32-unknown-unknown/release/unified_crypto.wasm" "$here/src/sealing_module.wasm"
echo "sealing module: $here/src/sealing_module.wasm ($(wc -c < "$here/src/sealing_module.wasm") bytes)"
