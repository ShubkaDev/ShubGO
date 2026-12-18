#!/usr/bin/env bash
# Builds libshubgo_core.so for arm64-v8a and armeabi-v7a and copies it into
# app/src/main/jniLibs. Run inside WSL or Linux (requires rustup Android targets
# and `cargo install cargo-ndk`).
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

if [ -z "${ANDROID_NDK_HOME:-}" ]; then
    for candidate in \
        "$HOME/android-ndk-r27c" \
        "/mnt/c/Users/User/AppData/Local/Android/Sdk/ndk/27.0.12077973"; do
        if [ -x "$candidate/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ]; then
            export ANDROID_NDK_HOME="$candidate"
            break
        fi
    done
fi

if [ -z "${ANDROID_NDK_HOME:-}" ]; then
    echo "Set ANDROID_NDK_HOME to an installed Linux Android NDK" >&2
    exit 1
fi

OUT_DIR="$(cd .. && pwd)/app/src/main/jniLibs"
PROFILE="${1:-release}"
FLAGS=()
if [ "$PROFILE" = "release" ]; then
    FLAGS+=(--release)
fi

cargo ndk -t arm64-v8a -t armeabi-v7a -o "$OUT_DIR" build -p shubgo_core "${FLAGS[@]}"
ls -lh "$OUT_DIR"/arm64-v8a/libshubgo_core.so "$OUT_DIR"/armeabi-v7a/libshubgo_core.so
