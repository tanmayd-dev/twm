#!/usr/bin/env bash
# Build and install twm into the current user's ~/.local prefix.
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${PREFIX:-$HOME/.local}"
bindir="$prefix/bin"
libdir="$prefix/lib"

cd "$root"
cargo build --release --workspace
install -d "$bindir" "$libdir"
install -m 0755 target/release/twm-host "$bindir/twm-host"
install -m 0755 target/release/twmctl "$bindir/twmctl"
install -m 0644 target/release/libtwm_shell.so "$libdir/libtwm_shell.so"
install -m 0755 scripts/starttwm "$bindir/starttwm"
ln -sfn "$bindir/twm-host" "$bindir/twm"

printf 'Installed twm to %s\n' "$prefix"
printf 'Session command: %s/starttwm\n' "$bindir"
