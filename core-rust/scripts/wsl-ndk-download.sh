#!/usr/bin/env bash
set -e
cd "$HOME"
if [ ! -d "$HOME/android-ndk-r27c" ]; then
    if [ ! -f "$HOME/android-ndk-r27c-linux.zip" ]; then
        curl -L --retry 3 -o "$HOME/android-ndk-r27c-linux.zip" https://dl.google.com/android/repository/android-ndk-r27c-linux.zip
    fi
    curl -L -C - --retry 3 -o "$HOME/android-ndk-r27c-linux.zip" https://dl.google.com/android/repository/android-ndk-r27c-linux.zip
    unzip -q -o "$HOME/android-ndk-r27c-linux.zip" -d "$HOME"
    rm -f "$HOME/android-ndk-r27c-linux.zip"
fi
ls "$HOME/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin/clang"
