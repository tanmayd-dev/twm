# `twm` Configuration & Customization Guide

`twm` follows a `dwm`-style compile-time configuration model: compositor settings, keybindings, window rules, and UI definitions live in Rust source (`twm-shell`) and are applied via rebuild + zero-downtime hot reload (`twmctl reload` or `SIGUSR1`) without dropping Wayland clients.

---

## Quick Map: Where to Edit What

| What you want to change | File / Location | Reload method |
| :--- | :--- | :--- |
| Gaps, borders, colors, layout, input, swallowing, window rules, custom binds, autostart | [`twm-shell/src/config.rs`](../twm-shell/src/config.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Default `Super+*` keybindings & script bindings | [`twm-shell/src/input/keyboard.rs`](../twm-shell/src/input/keyboard.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Nested menus & System Menu (`Super+n`, `Super+BackSpace`) | [`twm-shell/src/ui/sysmenu.rs`](../twm-shell/src/ui/sysmenu.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Spotlight built-in application catalog | [`twm-shell/src/ui/spotlight.rs`](../twm-shell/src/ui/spotlight.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Empty-workspace dock pinned items | [`twm-shell/src/ui/dock.rs`](../twm-shell/src/ui/dock.rs) | Rebuild `twm-shell` + `twmctl reload` |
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
- `twm-nvim`: Opens empty `tim`, a project under `~/.local/src`, fuzzy-find (`--find`), or notes (`today`/`index`).
- `twm-opencode`: Launches `antigravity` in `~/.local/src` or `oc-select`.
- `twm-clipmenu`: Clipboard history picker / delete helper.

To add or override a script without recompiling, drop an executable script into `~/.config/twm/scripts/<name>` or add it to `scripts/modules/` and re-run `./scripts/install.sh`.

---

## 3. Nested Menus (`twm-shell/src/ui/sysmenu.rs`)

`SysMenuState` supports arbitrarily nested menus via `MenuAction`:
- `MenuAction::Builtin` — built-in compositor actions (`lock`, `reload`, `leave`, etc.)
- `MenuAction::Exec { command }` — run any shell command
- `MenuAction::Terminal { args }` — launch inside `footclient`/`foot`
- `MenuAction::Submenu { title, items }` — push a static submenu onto the navigation stack
- `MenuAction::DynamicList { title, list_command, on_select, in_terminal }` — run `list_command` (e.g. `ls -1A "$HOME/.local/src"`), show each line as a menu item, and execute `on_select` with `{}` substituted by the shell-escaped selection.

Use `Escape`, `Backspace`, `Left`, or `h` to pop back one level, or close when at the root menu.

---

## 4. Zero-Downtime Hot Reload

After editing [`twm-shell/`](../twm-shell/):
```bash
./scripts/install.sh
twmctl reload
# or: kill -USR1 $(pidof twm-host)
```
Existing Wayland clients remain connected across the reload.
