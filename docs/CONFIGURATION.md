# `twm` Configuration & Customization Guide

`twm` is a single-binary Wayland compositor following a `dwm`-style compile-time configuration model: compositor settings, keybindings, window rules, and UI definitions live in Rust source (`twm-shell`) and are applied by rebuilding and restarting `twm`.

> **Design Philosophy:** `twm` targets a **single user on a single device**. The entire desktop should live inside a single binary as much as possible, with zero runtime reads wherever data can be compiled in (config, wallpaper, menus, `.desktop` app catalog via `twm-shell/build.rs`). We intentionally do not carry abstractions or features for other users or hardware. Background telemetry (like the System Monitor) stays idle until opened.

---

## Quick Map: Where to Edit What

| What you want to change | File / Location | Apply method |
| :--- | :--- | :--- |
| Gaps, borders, colors, layout, input, swallowing, window rules, custom binds, autostart | [`twm-shell/src/config.rs`](../twm-shell/src/config.rs) | `./scripts/install.sh` + restart `twm` |
| Default `Super+*` keybindings & script bindings | [`twm-shell/src/input/keyboard.rs`](../twm-shell/src/input/keyboard.rs) | `./scripts/install.sh` + restart `twm` |
| Nested menus & System Menu (`Super+n`, `Super+BackSpace`) | [`twm-shell/src/ui/sysmenu.rs`](../twm-shell/src/ui/sysmenu.rs) | `./scripts/install.sh` + restart `twm` |
| Bar popups (brightness, battery/power profiles, clock/calendar) | [`twm-shell/src/ui/bar_popups.rs`](../twm-shell/src/ui/bar_popups.rs) | `./scripts/install.sh` + restart `twm` |
| Sound manager popup (master volume, sinks, app streams) | [`twm-shell/src/ui/volume.rs`](../twm-shell/src/ui/volume.rs) | `./scripts/install.sh` + restart `twm` |
| Spotlight built-in application catalog & build-time `.desktop` scanner | [`twm-shell/build.rs`](../twm-shell/build.rs), [`twm-shell/src/ui/spotlight.rs`](../twm-shell/src/ui/spotlight.rs) | `./scripts/install.sh` + restart `twm` |
| Empty-workspace dock pinned items | [`twm-shell/src/ui/dock.rs`](../twm-shell/src/ui/dock.rs) | `./scripts/install.sh` + restart `twm` |
| Desktop wallpaper | [`assets/wallpaper.ppm`](../assets/wallpaper.ppm) (compiled into binary) | `./scripts/install.sh` + restart `twm` |
| Modular launcher & helper scripts | [`scripts/modules/`](../scripts/modules/) or `~/.config/twm/scripts/` | Immediate (no rebuild) |
| Session environment variables & backend selection | [`scripts/starttwm`](../scripts/starttwm) | Next session start |

---

## 1. Compile-Time Config (`twm-shell/src/config.rs`)

All core compositor constants (`BORDER_WIDTH`, `SMART_BORDERS`, `GAPS_INNER`, `GAPS_OUTER`, `COLOR_*`, `BAR_HEIGHT`, `MASTER_FACTOR`, `DEFAULT_LAYOUT`, `ANIMATION_MS`, `REPEAT_DELAY`, `REPEAT_RATE`, `FOCUS_FOLLOWS_MOUSE`, `NATURAL_SCROLL`, `TAP_TO_CLICK`, `ACCEL_PROFILE`, `POINTER_SPEED`, `SWALLOW_*`, `WINDOW_RULES`, `CUSTOM_BINDS`, `AUTOSTART_COMMANDS`) are `pub const` values in [`twm-shell/src/config.rs`](../twm-shell/src/config.rs).

---

## 2. Modular Scripts (`scripts/modules/` & `~/.config/twm/scripts/`)

Scripts are resolved in order:
1. `$XDG_CONFIG_HOME/twm/scripts/<name>`
2. `$HOME/.config/twm/scripts/<name>`
3. `$HOME/.local/share/twm/scripts/<name>` (installed by `./scripts/install.sh`)
4. `$HOME/.local/bin/<name>`

Included modular scripts in [`scripts/modules/`](../scripts/modules/):
- `twm-terminal`: Launches `footclient` when `foot --server` is running, otherwise `foot`.
- `twm-nvim`: Opens empty `nvim`, a project under `~/.local/src`, fuzzy-find (`FzfLua files`), or notes (`today`/`index`).
- `twm-opencode`: Launches `antigravity` in `~/.local/src` or `oc-select`.
- `twm-clipmenu`: Clipboard history picker / delete helper.

To add or override a script without recompiling, drop an executable script into `~/.config/twm/scripts/<name>` or add it to `scripts/modules/` and re-run `./scripts/install.sh`.

---

## 3. Power Profiles (`twm-shell/src/ui/bar_popups.rs`)

Clicking the battery widget on the bar opens the 3-profile selector (`power-saver`, `balanced`, `performance`).
- `twm` reads `/sys/devices/system/cpu/cpufreq/policy0/scaling_governor` and writes directly to `/sys/devices/system/cpu/cpufreq/policy*/scaling_governor`, `/sys/devices/system/cpu/cpufreq/boost`, and `/sys/class/drm/card*/device/power_dpm_force_performance_level` asynchronously on a background thread.
- Ensure your user (`wheel`) has write access to those sysfs paths via `/etc/tmpfiles.d/twm-power.conf`.

---

## 4. Nested Menus (`twm-shell/src/ui/sysmenu.rs`)

`SysMenuState` supports arbitrarily nested menus via `MenuAction`:
- `MenuAction::Builtin` — built-in compositor actions (`lock`, `leave`, etc.)
- `MenuAction::Exec { command }` — run any shell command
- `MenuAction::Terminal { args }` — launch inside `footclient`/`foot`
- `MenuAction::Submenu { title, items }` — push a static submenu onto the navigation stack
- `MenuAction::DynamicList { title, list_command, on_select, in_terminal }` — run `list_command` (e.g. `ls -1A "$HOME/.local/src"`), show each line as a menu item, and execute `on_select` with `{}` substituted by the shell-escaped selection.

Use `Escape`, `Backspace`, `Left`, or `h` to pop back one level, or close when at the root menu.
