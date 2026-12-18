#!/usr/bin/env bash
set -e
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/shubgo-target}"
cargo fetch
ls "$HOME/.cargo/registry/src/"index.crates.io-*/ | grep -E 'async_zip|^nix-0' || true
