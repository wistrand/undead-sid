#!/usr/bin/env bash
# Native against wasm32: the same register writes through a native build of sid-core and
# through crates/sid-core/sid_core.wasm must give the same samples and the same
# snapshots, bit for bit (CLAUDE.md "Invariants": the chip is deterministic on every
# target). Builds both, plays the cases of `core_probe parity` on each side and compares
# the hashes. Exits 1 on any difference.
#
# Needs node and the wasm32 target (rustup target add wasm32-unknown-unknown).
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release -p sid-core --example core_probe
./scripts/build-sid-wasm.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
./target/release/examples/core_probe parity > "$tmp/native.txt"
./target/release/examples/core_probe parity writes > "$tmp/cases.txt"
node scripts/wasm-parity.mjs crates/sid-core/sid_core.wasm "$tmp/cases.txt" > "$tmp/wasm.txt"
if diff "$tmp/native.txt" "$tmp/wasm.txt"; then
  echo "native and wasm32 agree on $(wc -l < "$tmp/native.txt") cases"
else
  echo "native and wasm32 differ (native on the < lines)" >&2
  exit 1
fi
