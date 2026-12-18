#!/usr/bin/env bash
R=$(echo "$HOME/.cargo/registry/src/"index.crates.io-*/async_zip-0.0.19)
cd "$R/src"
echo "=== seek.rs pub fns ==="
grep -n "pub fn\|pub async fn\|pub type" base/read/seek.rs | head -30
echo "=== read/mod.rs ZipEntryReader ==="
sed -n '1,80p' base/read/io/entry.rs | head -90
