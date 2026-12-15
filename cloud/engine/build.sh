#!/bin/sh
# Builds the engine for the Durable Object into pkg/ (wrangler runs this before `dev` or `deploy`).
set -eu
cd "$(dirname "$0")"
cargo build --release --locked --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir pkg target/wasm32-unknown-unknown/release/clio_memory_hive.wasm
