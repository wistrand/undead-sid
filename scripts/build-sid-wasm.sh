#!/usr/bin/env bash
# Build the shippable SID event kernel: sid-core compiled to wasm32-unknown-unknown
# (src/wasm_abi.rs, the `ev_*` ABI). Output: crates/sid-core/sid_core.wasm (gitignored build
# product).
#
# One-time setup: rustup target add wasm32-unknown-unknown
set -euo pipefail
cd "$(dirname "$0")/.."

rustup target list --installed | grep -q '^wasm32-unknown-unknown$' || {
  echo "wasm32 target missing; run: rustup target add wasm32-unknown-unknown" >&2
  exit 1
}
cargo build -p sid-core --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/sid_core.wasm crates/sid-core/sid_core.wasm
echo "built crates/sid-core/sid_core.wasm ($(stat -c%s crates/sid-core/sid_core.wasm) bytes)"
