#!/usr/bin/env bash
set -o pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/shubgo-target}"
exec cargo "$@"
