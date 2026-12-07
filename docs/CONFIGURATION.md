# `twm` Configuration & Customization Guide

`twm` separates **runtime configuration** (reloaded live on `twmctl reload` or `SIGUSR1`) from **compiled defaults & compositor extensions** (rebuilt and hot-reloaded without dropping Wayland clients).

---

## Quick Map: Where to Edit What

| What you want to change | File / Location | Reload method |
| :--- | :--- | :--- |
| Gaps, borders, colors, layout, touchpad, rules, custom binds, swallowing, autostart | `~/.config/twm/config` (or `$TWM_CONFIG`) | `twmctl reload` / `kill -USR1 $(pidof twm-host)` |
| Built-in fallback constants (colors, bar height, mfact, tag count) | [`twm-shell/src/config.rs`](../twm-shell/src/config.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Default `Super+*` keybindings & script bindings | [`twm-shell/src/input/keyboard.rs`](../twm-shell/src/input/keyboard.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Nested menus & System Menu (`Super+n`, `Super+BackSpace`) | [`twm-shell/src/ui/sysmenu.rs`](../twm-shell/src/ui/sysmenu.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Spotlight built-in application catalog | [`twm-shell/src/ui/spotlight.rs`](../twm-shell/src/ui/spotlight.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Empty-workspace dock pinned items | [`twm-shell/src/ui/dock.rs`](../twm-shell/src/ui/dock.rs) | Rebuild `twm-shell` + `twmctl reload` |
| Modular launcher & helper scripts | [`scripts/modules/`](../scripts/modules/) or `~/.config/twm/scripts/` | Immediate (no rebuild) |
| Session environment variables & backend selection | [`scripts/starttwm`](../scripts/starttwm) | Next session start |

---

## 1. Runtime Config (`~/.config/twm/config`)

`twm-shell` checks, in order:
1. `$TWM_CONFIG`
2. `$XDG_CONFIG_HOME/twm/config`
3. `$HOME/.config/twm/config`

Example `~/.config/twm/config`:

```ini
# Appearance & Layout
gaps_inner = 4
gaps_outer = 8
border_width = 2
smart_borders = true
border_focused = #66d9ef
border_normal = #49483e
bar_height = 24
bar_visible = true
mfact = 0.55
nmaster = 1
default_layout = tile
animation_ms = 110

# Input & Touchpad
repeat_delay = 300
repeat_rate = 40
focus_follows_mouse = true
natural_scroll = true
tap_to_click = true
accel_profile = adaptive
pointer_speed = 0.0

# Window Swallowing (process-tree /proc/<pid>/stat)
swallow_enable = true
swallow_terminals = foot, footclient, kitty, alacritty, wezterm, ghostty, st
swallow_exclude = pavucontrol

# Window Rules (match app_id or title substring)
windowrule = float, pavucontrol
windowrule = tag:2, zen-browser
windowrule = noswallow, xwaylandvideobridge

# Custom Keybindings
bind = Super+Alt+t, foot

# Autostart & Out-of-process IPC Plugins
exec = foot --server
plugin = ~/.config/twm/plugins/my-bar-widget.sh
```

---

## 2. Modular Scripts (`scripts/modules/` & `~/.config/twm/scripts/`)

Scripts are resolved in order:
1. `$XDG_CONFIG_HOME/twm/scripts/<name>`
2. `$HOME/.config/twm/scripts/<name>`
3. `$HOME/.local/share/twm/scripts/<name>` (installed by `./scripts/install.sh`)
4. `$HOME/.local/bin/<name>`

Included modular scripts in [`scripts/modules/`](../scripts/modules/):
- `twm-terminal`: Launches `footclient` when `foot --server` is running, otherwise `foot`.
- `twm-nvim`: Opens empty `nvim` or a project under `~/.local/src`.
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
