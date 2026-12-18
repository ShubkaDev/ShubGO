#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/shubgo-target}"
cargo build -p shubgo_core --features cli
"$CARGO_TARGET_DIR/debug/uniffi-bindgen" generate \
    --library "$CARGO_TARGET_DIR/debug/libshubgo_core.so" \
    --language kotlin \
    --out-dir "$(cd .. && pwd)/app/src/main/java"
echo "bindings regenerated"
