#!/usr/bin/env bash
NDK=/mnt/c/Users/User/AppData/Local/Android/Sdk/ndk/27.0.12077973
ls "$NDK/toolchains/llvm/prebuilt/" 2>&1
ls "$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/" 2>&1 | head -20
file "$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" 2>&1
"$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" --version 2>&1 | head -3
