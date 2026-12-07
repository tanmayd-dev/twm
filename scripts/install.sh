#!/usr/bin/env bash
# Build and install twm into the current user's ~/.local prefix.
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${PREFIX:-$HOME/.local}"
bindir="$prefix/bin"
libdir="$prefix/lib"
sessionsdir="$prefix/share/wayland-sessions"
scriptsdir="$prefix/share/twm/scripts"

cd "$root"
cargo build --release --workspace
install -d "$bindir" "$libdir" "$sessionsdir" "$scriptsdir"
install -m 0755 target/release/twm-host "$bindir/twm-host"
install -m 0755 target/release/twmctl "$bindir/twmctl"
install -m 0644 target/release/libtwm_shell.so "$libdir/libtwm_shell.so"
# Remove any legacy .so next to twm-host that would shadow $libdir/libtwm_shell.so
rm -f "$bindir/libtwm_shell.so"
install -m 0755 scripts/starttwm "$bindir/starttwm"
install -m 0755 scripts/twm-screenshot "$bindir/twm-screenshot"
for mod_script in scripts/modules/*; do
    if [[ -f "$mod_script" ]]; then
        install -m 0755 "$mod_script" "$scriptsdir/$(basename -- "$mod_script")"
    fi
done
sed "s|@STARTTWM@|$bindir/starttwm|g" assets/twm.desktop > "$sessionsdir/twm.desktop"
chmod 0644 "$sessionsdir/twm.desktop"
ln -sfn "$bindir/twm-host" "$bindir/twm"

printf 'Installed twm to %s\n' "$prefix"
printf 'Session command: %s/starttwm\n' "$bindir"
printf 'Wayland session entry: %s/twm.desktop\n' "$sessionsdir"
