#!/usr/bin/env bash
echo "PATH=$PATH"
echo "which rustc: $(which rustc)"
echo "which cargo: $(which cargo)"
echo "which rustup: $(which rustup || true)"
echo "sysroot: $(rustc --print sysroot)"
ls "$(rustc --print sysroot)/lib/rustlib/" || true
ls /usr/bin/rustc /usr/bin/cargo 2>/dev/null || true
