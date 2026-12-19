<img src="assets/icon.svg" width="64" height="64" alt="">

# twm — Single-Binary Wayland Compositor in Rust

`twm` is a `dwl`-inspired Wayland compositor written in Rust on top of Smithay as a single self-contained binary (`twm`), paired with an IPC CLI (`twmctl`).

## Design Philosophy

`twm` is built for **one user on one machine**:
- **Single binary over separate daemons:** Keep the entire desktop—compositor, status bar, popups, Spotlight launcher, notifications, wallpaper, and IPC—inside `twm` wherever possible.
- **Compile-time over runtime:** Minimize runtime filesystem reads, directory scans, and parsing. Configuration, wallpaper, keybindings, menus, and the `.desktop` app catalog (`twm-shell/build.rs`) are baked directly into the binary at build time.
- **No unnecessary generality:** Do not add abstractions, config parsers, or compatibility features for other users or hardware. Only build and maintain what this user and this device actually use.
- **Lazy by default:** Avoid background polling when a feature is not open (for example, the bar shows a compact `SYS` pill and only reads `/proc` and `/sys` telemetry while the System Monitor popup is open).

## Highlights

- **Single-Binary Architecture:** All compositor, layout, rendering, D-Bus notifications, and UI subsystems live in `twm` with zero runtime external bar/notification/wallpaper daemons required.
- **5 Tiling & Floating Layouts:** `tile`, `monocle`, `float`, `grid`, and `dwindle` with 9-tag bitmask workspaces, MRU focus stack, scratchpad, and eased geometry animations.
- **Window Swallowing:** Process-tree (`/proc/<pid>/stat`) terminal swallowing hides parent terminals (`foot`, `footclient`, `kitty`, `alacritty`, `wezterm`, `ghostty`, `st`) when they spawn a GUI window, and restores & refocuses them on close.
- **Native Unokai UI & Bar Popups:**
  - **Spotlight HUD (`Super+Shift+p` / `Super+Shift+Return`):** Fuzzy window/app launcher backed by a compile-time `.desktop` catalog (`twm-shell/build.rs`, zero runtime directory scanning) and built-in arithmetic calculator (`+`, `-`, `*`, `/`, `%`, `()`).
  - **Nested Menus (`Super+n`, `Super+BackSpace`):** Stack-based Unokai overlay supporting static submenus and dynamic command-driven lists (e.g. `Super+n` → `empty` / `project` / `find` → `~/.local/src` → `nvim`, plus `today` / `index`).
  - **Interactive Status Bar:** Compact `SYS` monitor trigger (lazy polling — only reads `/proc`/`/sys` while the popup is open), clickable volume/sound manager (master, output device, per-app streams), brightness slider, battery/power-profile switcher, and clock/calendar popup.
  - **Built-in D-Bus Notifications (`org.freedesktop.Notifications`):** Native Unokai toast notifications and low-battery perimeter alert.
  - **Native Compiled Wallpaper:** Embeds `assets/wallpaper.ppm` directly into the `twm` binary (zero runtime file reads).
- **Modular Scripts & IPC:** Out-of-process scripts in [`scripts/modules/`](scripts/modules/) and `~/.config/twm/scripts/`, plus NDJSON IPC via `twmctl`.
- **Multi-Backend:** Direct DRM/KMS + libseat + libinput for TTY/display managers, nested Winit for desktop testing, and Headless/Headless-GPU for CI.

---

## Repository Structure

```text
twm/
├── twm-shell/                # Single-binary compositor (`twm`) & core library
│   └── src/
│       ├── bin/twm.rs        # Compositor entrypoint
│       ├── config.rs         # Compile-time configuration constants
│       ├── input/            # Keyboard bindings, gamepad mode, Wacom tablet
│       ├── ipc/              # NDJSON UNIX socket server & event observer hub
│       ├── power/            # Game mode, direct scanout markers, scratchpad
│       ├── ui/               # Bar, bar popups, dock, Spotlight, menus, OSK, radial,
│       │   └── render/       # Software rasterizer (primitives, overlays, PNG, PPM)
│       ├── wayland/          # Smithay server (handlers, scene, status, D-Bus notify)
│       └── wm/               # Tag bitmasks, layouts, and window swallowing
├── twm-ctl/                  # CLI client (`twmctl`) for state, dispatch, subscribe
├── scripts/
│   ├── install.sh            # Builds release binaries & installs to $PREFIX (~/.local)
│   ├── starttwm              # Session launcher (auto-selects DRM on TTY or nested Winit)
│   ├── twm-screenshot        # Region / window / screen capture helper
│   └── modules/              # Modular user-overridable helper scripts
├── docs/
│   ├── CONFIGURATION.md      # Complete map of compiled config locations
│   ├── benchmark-before-after.html
│   └── telemetry-data-summary.html
└── tests/                    # Autonomous headless & IPC integration test suite
```

---

## Quick Start

### Build & Install

```bash
./scripts/install.sh
```

This builds the release binaries and installs into `~/.local` (override with `PREFIX=/path`):
- Binaries: `~/.local/bin/twm`, `~/.local/bin/twmctl`, `~/.local/bin/starttwm`, `~/.local/bin/twm-screenshot`
- Modular scripts: `~/.local/share/twm/scripts/`
- Session entry: `~/.local/share/wayland-sessions/twm.desktop`

### Run

- **Nested inside an existing desktop:** `starttwm` (or `starttwm --winit`)
- **From a TTY:** `starttwm` (or `starttwm --drm`)
- **Headless (for testing):**
  ```bash
  cargo run -p twm-shell --bin twm -- --headless
  ```

### Test & Lint

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Configuration

See **[docs/CONFIGURATION.md](docs/CONFIGURATION.md)** for the full reference of compiled configuration (`twm-shell/src/config.rs`), keybindings (`twm-shell/src/input/keyboard.rs`), nested menus (`twm-shell/src/ui/sysmenu.rs`), bar popups (`twm-shell/src/ui/bar_popups.rs`), and modular scripts (`scripts/modules/`).

---

## Default Keybindings

| Binding | Action |
| :--- | :--- |
| `Super+Return` | Launch terminal (`footclient` / `foot`) |
| `Super+Shift+p` / `Super+Shift+Return` | Toggle Spotlight HUD (apps, windows, calculator) |
| `Super+BackSpace` | Toggle System Menu |
| `Super+n` | Open nested `nvim` editor menu (`empty` → `nvim`, `project` → `~/.local/src` → `nvim .`, `find` → `nvim -c "FzfLua files"`, `today`, `index`) |
| `Super+o` / `Super+Shift+o` | Launch `antigravity` in `~/.local/src` / `oc-select` |
| `Super+e` / `Super+i` / `Super+m` / `Super+w` | Emacs, built-in Wi-Fi manager, `mathypad`, `firefox` |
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
twmctl subscribe window_mapped tag_changed
twmctl screenshot --output shot.png
twmctl record --output demo.mp4 --duration 5
```

---

## Documentation

- [Configuration & Customization Guide](docs/CONFIGURATION.md)
- [Agent Guide](AGENTS.md)
