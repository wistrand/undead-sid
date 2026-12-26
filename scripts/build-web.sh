#!/usr/bin/env bash
# Build the browser player for the docs/ site: sid-web (sid-player + sid-core) compiled to
# wasm32-unknown-unknown. Output: docs/sid_web.wasm, which the site loads and which is
# committed so the site works without a build step. And docs/sid_grains.wasm, the same
# for the grain lab page.
#
# One-time setup: rustup target add wasm32-unknown-unknown
# Serve the site locally (audio worklets need http, not file://):
#   node scripts/serve.mjs
set -euo pipefail
cd "$(dirname "$0")/.."

rustup target list --installed | grep -q '^wasm32-unknown-unknown$' || {
  echo "wasm32 target missing; run: rustup target add wasm32-unknown-unknown" >&2
  exit 1
}
cargo build -p sid-web -p sid-grains-web --release --target wasm32-unknown-unknown
mkdir -p docs
cp target/wasm32-unknown-unknown/release/sid_web.wasm docs/sid_web.wasm
echo "built docs/sid_web.wasm ($(stat -c%s docs/sid_web.wasm) bytes)"
# The grain lab (docs/grains.html): crates/sid-grains-web.
cp target/wasm32-unknown-unknown/release/sid_grains_web.wasm docs/sid_grains.wasm
echo "built docs/sid_grains.wasm ($(stat -c%s docs/sid_grains.wasm) bytes)"
