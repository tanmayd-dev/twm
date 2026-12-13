#!/usr/bin/env bash
# Build and install twm into the current user's ~/.local prefix.
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${PREFIX:-$HOME/.local}"
bindir="$prefix/bin"
sessionsdir="$prefix/share/wayland-sessions"
portalsdir="$prefix/share/xdg-desktop-portal/portals"
scriptsdir="$prefix/share/twm/scripts"

cd "$root"
cargo build --release --workspace
install -d "$bindir" "$sessionsdir" "$portalsdir" "$scriptsdir" "${XDG_CONFIG_HOME:-$HOME/.config}/xdg-desktop-portal"
install -m 0755 target/release/twm "$bindir/twm"
install -m 0755 target/release/twmctl "$bindir/twmctl"
# Remove legacy binaries/libraries from earlier twm-host / hot-reload installs
rm -f "$bindir/twm-host" "$bindir/libtwm_shell.so" "$prefix/lib/libtwm_shell.so"
install -m 0755 scripts/starttwm "$bindir/starttwm"
install -m 0755 scripts/twm-screenshot "$bindir/twm-screenshot"
for mod_script in scripts/modules/*; do
    if [[ -f "$mod_script" ]]; then
        install -m 0755 "$mod_script" "$scriptsdir/$(basename -- "$mod_script")"
    fi
done
sed "s|@STARTTWM@|$bindir/starttwm|g" assets/twm.desktop > "$sessionsdir/twm.desktop"
chmod 0644 "$sessionsdir/twm.desktop"
install -m 0644 assets/twm.portal "$portalsdir/twm.portal"
install -m 0644 assets/twm-portals.conf "${XDG_CONFIG_HOME:-$HOME/.config}/xdg-desktop-portal/twm-portals.conf"

printf 'Installed twm to %s\n' "$prefix"
printf 'Session command: %s/starttwm\n' "$bindir"
printf 'Wayland session entry: %s/twm.desktop\n' "$sessionsdir"
