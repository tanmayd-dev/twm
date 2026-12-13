#!/usr/bin/env bash
# Build and install twm into the current user's ~/.local prefix.
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${PREFIX:-$HOME/.local}"
bindir="$prefix/bin"
sessionsdir="$prefix/share/wayland-sessions"
scriptsdir="$prefix/share/twm/scripts"

cd "$root"
cargo build --release --workspace
install -d "$bindir" "$sessionsdir" "$scriptsdir"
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
fontsdir="$prefix/share/fonts"
if compgen -G "assets/fonts/*.ttf" >/dev/null; then
    install -d "$fontsdir"
    install -m 0644 assets/fonts/*.ttf "$fontsdir/"
    if command -v fc-cache >/dev/null 2>&1; then
        fc-cache -f "$fontsdir" || true
    fi
fi

printf 'Installed twm to %s\n' "$prefix"
printf 'Session command: %s/starttwm\n' "$bindir"
printf 'Wayland session entry: %s/twm.desktop\n' "$sessionsdir"
