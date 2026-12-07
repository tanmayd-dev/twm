<img src="assets/icon.svg" width="64" height="64" alt="">

# twm — Modular, Hot-Reloadable Wayland Compositor in Rust

`twm` is a `dwl`-inspired Wayland compositor written in Rust on top of Smithay, split into a static supervisor (`twm-host`) and a hot-reloadable compositor shell (`libtwm_shell.so`), paired with a JSON-RPC CLI (`twmctl`).

## Highlights

- **Zero-Downtime Hot Reloading:** `twm-host` catches `SIGUSR1` (or `twmctl reload`), serializes WM state via `twm_shell_handoff`, swaps `libtwm_shell.so`, and restores state via `twm_shell_resume` without disconnecting Wayland clients.
- **5 Tiling & Floating Layouts:** `tile`, `monocle`, `float`, `grid`, and `dwindle` with 9-tag bitmask workspaces, MRU focus stack, scratchpad, and eased geometry animations.
- **Window Swallowing:** Process-tree (`/proc/<pid>/stat`) terminal swallowing hides parent terminals (`foot`, `footclient`, `kitty`, `alacritty`, `wezterm`, `ghostty`, `st`) when they spawn a GUI window, and restores & refocuses them on close.
- **Native Unokai UI Overlays:**
  - **Spotlight HUD (`Super+Shift+p` / `Super+Shift+Return`):** Fuzzy window/app launcher and built-in arithmetic calculator (`+`, `-`, `*`, `/`, `%`, `()`).
  - **Nested Menus (`Super+n`, `Super+BackSpace`):** Stack-based Unokai overlay supporting static submenus and dynamic command-driven lists (e.g. `Super+n` → `empty` / `project` / `find` → `~/.local/src` → `tim`, plus `today` / `index`).
  - **Status Bar, Empty-Workspace Dock & Low-Battery Perimeter Alert.**
- **Modular Scripts & IPC:** Out-of-process scripts in [`scripts/modules/`](scripts/modules/) and `~/.config/twm/scripts/`, plus NDJSON IPC via `twmctl`.
- **Multi-Backend:** Direct DRM/KMS + libseat + libinput for TTY/display managers, nested Winit for desktop testing, and Headless/Headless-GPU for CI.

---

## Repository Structure

```text
twm/
├── twm-host/                 # Static supervisor binary (dlopen + SIGUSR1 hot-reload)
├── twm-shell/                # Hot-reloadable compositor shell (cdylib + rlib)
│   └── src/
│       ├── config.rs         # Compile-time configuration constants
│       ├── input/            # Keyboard bindings, gamepad mode, Wacom tablet
│       ├── ipc/              # NDJSON UNIX socket server & event observer hub
│       ├── power/            # Game mode, direct scanout markers, scratchpad
│       ├── ui/               # Bar, dock, Spotlight, nested menus, OSK, radial,
│       │   └── render/       # Modularized rasterizer (primitives, overlays, PNG)
│       ├── wayland/          # Modularized Smithay server (handlers, scene, status, input)
│       └── wm/               # Tag bitmasks, layouts, and window swallowing
├── twm-ctl/                  # CLI client (`twmctl`) for state, dispatch, subscribe
├── scripts/
│   ├── install.sh            # Builds release binaries & installs to $PREFIX (~/.local)
│   ├── starttwm              # Session launcher (auto-selects DRM on TTY or nested Winit)
│   ├── twm-screenshot        # Region / window / screen capture helper
│   └── modules/              # Modular user-overridable helper scripts
├── docs/
│   ├── CONFIGURATION.md      # Complete map of compiled config locations
│   ├── PLAN.md               # Architecture specification & implementation plan
│   └── HANDOFF.md            # Session verification & milestone handoff notes
└── tests/                    # Autonomous headless & IPC integration test suite
```

---

## Quick Start

### Build & Install

```bash
./scripts/install.sh
```

This builds release binaries and `libtwm_shell.so` and installs into `~/.local` (override with `PREFIX=/path`):
- Binaries: `~/.local/bin/twm-host`, `~/.local/bin/twmctl`, `~/.local/bin/twm`, `~/.local/bin/starttwm`, `~/.local/bin/twm-screenshot`
- Library: `~/.local/lib/libtwm_shell.so`
- Modular scripts: `~/.local/share/twm/scripts/`
- Session entry: `~/.local/share/wayland-sessions/twm.desktop`

### Run

- **Nested inside an existing desktop:** `starttwm` (or `starttwm --winit`)
- **From a TTY:** `starttwm` (or `starttwm --drm`)
- **Headless (for testing):**
  ```bash
  cargo run -p twm-host -- --headless --shell-lib ./target/debug/libtwm_shell.so
  ```

### Test & Lint

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Configuration

See **[docs/CONFIGURATION.md](docs/CONFIGURATION.md)** for the full reference of compiled configuration (`twm-shell/src/config.rs`), keybindings (`twm-shell/src/input/keyboard.rs`), nested menus (`twm-shell/src/ui/sysmenu.rs`), and modular scripts (`scripts/modules/`).

---

## Default Keybindings

| Binding | Action |
| :--- | :--- |
| `Super+Return` | Launch terminal (`footclient` / `foot`) |
| `Super+Shift+p` / `Super+Shift+Return` | Toggle Spotlight HUD (apps, windows, calculator) |
| `Super+BackSpace` | Toggle System Menu |
| `Super+n` | Open nested `tim` editor menu (`empty` → `tim`, `project` → `~/.local/src` → `tim .`, `find` → `tim --find`, `today`, `index`) |
| `Super+d` / `Super+u` | Open `tim --notes-today` / `tim --notes-index` |
| `Super+o` / `Super+Shift+o` | Launch `antigravity` in `~/.local/src` / `oc-select` |
| `Super+e` / `Super+i` / `Super+m` / `Super+w` | Emacs, `nmtui`, `mathypad`, `zen-browser` |
| `Super+s` / `Super+Shift+s` / `Super+Ctrl+Shift+s` | Screenshot (region / window / screen) |
| `Super+v` / `Super+Shift+v` | Clipboard history / delete entry |
| `Super+j` / `Super+k` | Focus next / previous visible window |
| `Super+Shift+j` / `Super+Shift+k` | Move focused window in stack |
| `Super+1` … `Super+9` | Switch to tag (`Shift` moves window, `Ctrl` toggles tag) |
| `Super+0` | View all tags (`Shift` tags focused window with all) |
| `Super+Space` / `Super+Ctrl+Space` | Toggle float-tile focus / cycle layout |
| `Super+f` / `Super+Shift+Space` | Toggle fullscreen / floating |
| `Super+h` / `Super+l` | Adjust master factor (`mfact`) |
| `Super+Shift+i` / `Super+Shift+d` | Increment / decrement `nmaster` |
| `Super+Grave` / `Super+Tab` | Toggle scratchpad (`Shift` moves window to scratchpad) |
| `Super+q` / `Super+Shift+c` / `Ctrl+Alt+BackSpace` | Close focused window |
| `Super+-` / `Super+=` | Volume down / up (`+Shift` for brightness) |
| `Super+b` / `Super+t` | Toggle status bar / Wacom tablet confinement |
| `Super+Shift+q` | Quit compositor |
| `Ctrl+Alt+F1` … `Ctrl+Alt+F12` | Switch virtual terminal in DRM sessions |

---

## `twmctl` CLI

```bash
twmctl get state
twmctl get windows
twmctl get tags
twmctl dispatch set-layout dwindle
twmctl reload
twmctl subscribe window_mapped tag_changed
```

---

## Documentation

- [Configuration & Customization Guide](docs/CONFIGURATION.md)
- [Architecture Specification & Plan](docs/PLAN.md)
- [Project Handoff & Verification Notes](docs/HANDOFF.md)
