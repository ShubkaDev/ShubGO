#!/usr/bin/env bash
set -e
echo "== disk =="
df -h "$HOME" | tail -1
echo "== tools =="
which curl wget unzip 2>&1 || true
echo "== speed test =="
curl -sI https://dl.google.com/android/repository/android-ndk-r27c-linux.zip | head -5
