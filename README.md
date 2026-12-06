<img src="assets/icon.svg" width="64" height="64" alt="">

# twm — Suckless, High-Performance Wayland Compositor in Rust

`twm` is a suckless, modular Wayland compositor written in Rust inspired by `dwl`, featuring zero-downtime hot-reloading, an IPC controlling interface (`twmctl`), and planned features including an integrated status bar, empty-workspace dock, Spotlight HUD launcher, native PS3 controller navigation mode, creative Wacom tablet support, and hardware-safe gaming power mode.

## Architecture

The project is structured as a Cargo workspace with separation between the static supervisor and the hot-reloadable shell:

```
twm/
├── twm-host/       # Static Host Supervisor (~800 LOC)
│                   # Manages Wayland display socket, nested/headless backend,
│                   # and dynamically loads libtwm_shell.so via libloading.
├── twm-shell/      # Hot-Reloadable Compositor Shell (cdylib + rlib)
│                   # Implements WM logic, tiling, internal UI, and UNIX domain socket IPC.
├── twm-ctl/        # CLI Control & Observability Tool (twmctl)
│                   # Talk to the compositor via line-delimited JSON-RPC 2.0.
└── tests/          # Autonomous Integration Test Suite
```

## Milestone 1: Workspace Skeleton, IPC Protocol & Hot-Reload Harness

- **Zero-Downtime Hot Reloading**: `twm-host` intercepts `SIGUSR1`, serialises shell state via C ABI `twm_shell_handoff`, cleanly drops the old shell, loads the new generation library, and restores state via `twm_shell_resume`.
- **UNIX Domain Socket IPC**: High-performance NDJSON / JSON-RPC 2.0 server at `$XDG_RUNTIME_DIR/twm-ipc.sock`.
- **Observer Hub**: Multi-subscriber live event streaming (`twmctl subscribe`) with name filtering.
- **`twmctl` CLI**: Full CLI tool supporting state queries, action dispatch, Spotlight/Dock control, input injection, and mock telemetry.

## Building & Testing

### Requirements
- Rust 1.75+ (stable toolchain)
- `libc` & POSIX development libraries

### Build Workspace
```bash
cargo build --workspace
```

### Install a user session launcher
```bash
./scripts/install.sh
```

This builds the release binaries and shell library, installs them under
`~/.local`, installs `~/.local/bin/starttwm`, and installs a Wayland session
entry at `~/.local/share/wayland-sessions/twm.desktop`. Set `PREFIX` to install
to a different prefix. `starttwm` selects DRM/KMS from a TTY and nested Winit
when launched without a TTY; it starts `foot` when installed. Pass `--drm`,
`--headless`, or `--winit` to choose a backend, or `--startup 'command'` to
replace the default terminal command. The installed desktop entry uses
`Exec=starttwm --drm` so display managers start a physical session.

### Run Integration Tests
```bash
cargo test --workspace
```

## Usage

### Starting the Host Supervisor (Headless Mode for Testing)
```bash
cargo run -p twm-host -- --headless --shell-lib ./target/debug/libtwm_shell.so
```

The nested Winit backend creates a Wayland server, presents client surface
buffers, and forwards keyboard and pointer events. It runs in a window inside
an existing Wayland or X11 desktop. For a standalone session, run `starttwm`
from a TTY or select the installed "twm" Wayland session in your display
manager. Headless mode remains intended for tests and development.

### Session startup

- **TTY/manual start:** log in on a virtual terminal and run `starttwm` (or
  `$PREFIX/bin/starttwm`). The launcher sets up a private `XDG_RUNTIME_DIR`
  when needed, selects DRM/KMS, and starts `foot` unless
  `--startup` is given.
- **Display manager:** after installation, select the "twm" entry in your
  display manager. The session desktop entry invokes `starttwm --drm`.
  Display managers normally provide `XDG_RUNTIME_DIR` and other session
  environment variables.

### Inspecting State with `twmctl`
```bash
# Query full compositor state
cargo run -p twm-ctl -- get state

# Query workspace tags 1-9
cargo run -p twm-ctl -- get tags

# Trigger a zero-downtime hot reload
cargo run -p twm-ctl -- reload
# or send SIGUSR1 directly to twm-host:
kill -USR1 $(pidof twm-host)

# Subscribe to real-time events
cargo run -p twm-ctl -- subscribe battery_alert tag_changed
```

### Default keyboard controls

Bindings follow the Super-based layout used by `dwl` in `~/.local/src/dwl`,
including its tag and window-management shortcuts. On direct DRM sessions,
libinput touchpads with tap support use one-, two-, and three-finger taps for
left, right, and middle click; tap-and-drag and drag lock are enabled as well.

| Binding | Action |
| --- | --- |
| `Super+Return` | Open `foot` |
| `Super+Shift+Return` | Open `fuzzel`, falling back to `wofi` or `bemenu-run` |
| `Super+j` / `Super+k` | Focus next / previous visible window |
| `Super+Shift+j` / `Super+Shift+k` | Move focused window through the visible stack |
| `Super+1` … `Super+9` | View a tag; add `Shift` to move the focused window there |
| `Super+Ctrl+1` … `Super+Ctrl+9` | Toggle a tag in the view |
| `Super+Ctrl+Shift+1` … `Super+Ctrl+Shift+9` | Add or remove the focused window from a tag |
| `Super+0` / `Super+Ctrl+0` / `Super+Shift+0` | View all tags / tag the focused window with all tags |
| `Super+Space` | Focus the next floating or tiled window |
| `Super+Ctrl+Space` | Cycle tile, monocle, float, and grid layouts |
| `Super+f` / `Super+Shift+Space` | Toggle fullscreen / floating |
| `Super+h` / `Super+l` | Decrease / increase the master area |
| `Super+Shift+d` / `Super+Shift+i` | Remove / add a master window |
| `Super+,` / `Super+.` | Focus previous / next monitor (`Shift` moves focused window) |
| `Super+Left-Drag` / `Super+Right-Drag` | Move / resize floating windows (`Super+Shift+Left-Drag` also resizes) |
| `Super+Ctrl+Arrow` or `Super+Ctrl+h/j/k/l` | Resize the focused window as a floating window |
| `Super+q` / `Super+Shift+c` / `Ctrl+Alt+BackSpace` | Close the focused window |
| `Super+d/e/i/m/n/o/p/s/t/u/v/w` | NotesToday, Emacs, nmtui, mathypad, nvim, t3code, play-pause, screenshot, tablet, NotesIndex, clipmenu, zen-browser |
| `Super+-` / `Super+=` (and `Shift` / `XF86` keys) | Volume down/up (`Super+-`/`=`), brightness down/up (`Super+Shift+-`/`=` or `XF86MonBrightness*`) |
| `Super+b` | Toggle the status bar |
| `Super+Shift+p` | Open Spotlight; type to search, Enter to open, Escape to close |
| `Super+Shift+q` | Quit the compositor |
| `Ctrl+Alt+F1` … `Ctrl+Alt+F12` | Switch virtual terminals in DRM sessions |

The bar's tag indicators switch workspaces, its `X` closes the focused window,
and dock items launch their configured command. Tiling geometry transitions use
a short ease-out animation. These controls work in nested and DRM sessions.
