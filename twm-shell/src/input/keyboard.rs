//! Dwl-style keyboard bindings and window-manager actions.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::wm::{is_window_visible, recompute_current_layout, update_focus};
use crate::ShellState;
use std::process::{Command, Stdio};
use std::sync::Arc;

const LOGO: u8 = 1;
const CTRL: u8 = 2;
const SHIFT: u8 = 4;
const ALT: u8 = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers(u8);

impl KeyModifiers {
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(SHIFT);
    pub const LOGO: Self = Self(LOGO);
    pub const ALT: Self = Self(ALT);
    pub const CTRL_ALT: Self = Self(CTRL | ALT);
    pub const LOGO_SHIFT: Self = Self(LOGO | SHIFT);
    pub const LOGO_CTRL: Self = Self(LOGO | CTRL);
    pub const LOGO_ALT: Self = Self(LOGO | ALT);
    pub const LOGO_CTRL_SHIFT: Self = Self(LOGO | CTRL | SHIFT);

    pub const fn new(logo: bool, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self(
            (if logo { LOGO } else { 0 })
                | (if ctrl { CTRL } else { 0 })
                | (if shift { SHIFT } else { 0 })
                | (if alt { ALT } else { 0 }),
        )
    }
}

/// Run a key binding. Returns true if the key was consumed by the compositor.
pub fn process_key_event(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    key: &str,
    modifiers: KeyModifiers,
) -> bool {
    let key = key.to_ascii_lowercase();
    if state.spotlight.visible {
        if modifiers != KeyModifiers::NONE && modifiers != KeyModifiers::SHIFT {
            return true;
        }
        match key.as_str() {
            "escape" => state.spotlight.hide(),
            "up" => state.spotlight.select_prev(),
            "down" | "tab" => state.spotlight.select_next(),
            "backspace" => {
                let windows = state.windows.clone();
                state.spotlight.backspace(&windows);
            }
            "return" | "enter" => {
                let candidate = state.spotlight.selected_candidate().cloned();
                state.spotlight.hide();
                if let Some(candidate) = candidate {
                    match candidate.kind.as_str() {
                        "window" => {
                            if let Some(id) = candidate.id {
                                if let Some(w) = state.windows.iter_mut().find(|w| w.id == id) {
                                    w.scratchpad = false;
                                    if (w.tag & state.active_tags) == 0 {
                                        state.active_tags = w.tag.max(1);
                                    }
                                }
                                update_focus(state, observer, Some(id));
                                recompute(state);
                            }
                        }
                        "application" => {
                            if let Some(exec) = candidate.exec {
                                run_shell(&exec);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "space" => {
                let windows = state.windows.clone();
                state.spotlight.input_char(' ', &windows);
            }
            _ if key.chars().count() == 1 => {
                let windows = state.windows.clone();
                if let Some(character) = key.chars().next() {
                    state.spotlight.input_char(character, &windows);
                }
            }
            _ => return true,
        }
        return true;
    }
    if state.sysmenu.visible {
        if modifiers != KeyModifiers::NONE && modifiers != KeyModifiers::LOGO {
            return true;
        }
        let mut relayout = false;
        match key.as_str() {
            "escape" => state.sysmenu.hide(),
            "backspace" if modifiers == KeyModifiers::LOGO => state.sysmenu.hide(),
            "up" | "k" if modifiers == KeyModifiers::NONE => state.sysmenu.select_prev(),
            "down" | "j" | "tab" if modifiers == KeyModifiers::NONE => state.sysmenu.select_next(),
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                if let Some(action_id) = state.sysmenu.selected_id().map(str::to_string) {
                    state.sysmenu.hide();
                    relayout = execute_sysmenu_action(state, observer, &action_id);
                } else {
                    state.sysmenu.hide();
                }
            }
            d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && d != "0" && modifiers == KeyModifiers::NONE => {
                let idx = (d.as_bytes()[0] - b'1') as usize;
                if let Some(item) = state.sysmenu.items.get(idx).cloned() {
                    state.sysmenu.hide();
                    relayout = execute_sysmenu_action(state, observer, &item.id);
                }
            }
            _ => return true,
        }
        if relayout {
            recompute(state);
        }
        return true;
    }
    if let Some(bind) = state
        .runtime_config
        .custom_binds
        .iter()
        .find(|b| b.mods == modifiers.0 && b.key == key)
        .cloned()
    {
        run_shell(&bind.command);
        return true;
    }
    let exact = |wanted| modifiers == wanted;
    let mut needs_relayout = true;
    match key.as_str() {
        "d" if exact(KeyModifiers::LOGO) => {
            run_terminal("nvim -c NotesToday");
            needs_relayout = false;
        }
        "d" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.nmaster = state.nmaster.saturating_sub(1).max(1)
        }
        "e" if exact(KeyModifiers::LOGO) => {
            run_shell("emacsclient -c -a ''");
            needs_relayout = false;
        }
        "i" if exact(KeyModifiers::LOGO) => {
            run_terminal("nmtui");
            needs_relayout = false;
        }
        "i" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.nmaster = state.nmaster.saturating_add(1).min(8)
        }
        "m" if exact(KeyModifiers::LOGO) => {
            run_terminal("--app-id sp-math mathypad");
            needs_relayout = false;
        }
        "n" if exact(KeyModifiers::LOGO) => {
            run_terminal("nvim");
            needs_relayout = false;
        }
        "o" if exact(KeyModifiers::LOGO) => {
            run_terminal("--working-directory \"$HOME/.local/src\" t3code");
            needs_relayout = false;
        }
        "o" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell("\"$HOME/.local/bin/oc-select\"");
            needs_relayout = false;
        }
        "p" if exact(KeyModifiers::LOGO) => {
            run_shell("playerctl play-pause");
            needs_relayout = false;
        }
        "p" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.spotlight.toggle();
            needs_relayout = false;
        }
        "s" if exact(KeyModifiers::LOGO) => {
            run_shell("if command -v twm-screenshot >/dev/null 2>&1; then exec twm-screenshot region; else exec \"$HOME/.local/bin/screenshot\" region; fi");
            needs_relayout = false;
        }
        "s" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell("if command -v twm-screenshot >/dev/null 2>&1; then exec twm-screenshot window; else exec \"$HOME/.local/bin/screenshot\" window; fi");
            needs_relayout = false;
        }
        "s" if exact(KeyModifiers::LOGO_CTRL_SHIFT) => {
            run_shell("if command -v twm-screenshot >/dev/null 2>&1; then exec twm-screenshot screen; else exec \"$HOME/.local/bin/screenshot\" screen; fi");
            needs_relayout = false;
        }
        "t" if exact(KeyModifiers::LOGO) => {
            state.tablet_confined = !state.tablet_confined;
            needs_relayout = false;
        }
        "u" if exact(KeyModifiers::LOGO) => {
            run_terminal("nvim -c NotesIndex");
            needs_relayout = false;
        }
        "v" if exact(KeyModifiers::LOGO) => {
            run_shell("\"$HOME/.local/bin/clipmenu\"");
            needs_relayout = false;
        }
        "v" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell("\"$HOME/.local/bin/clipmenu\" delete");
            needs_relayout = false;
        }
        "w" if exact(KeyModifiers::LOGO) => {
            run_shell("zen-browser");
            needs_relayout = false;
        }
        "grave" if exact(KeyModifiers::LOGO) => {
            toggle_scratchpad(state, observer);
        }
        "grave" if exact(KeyModifiers::LOGO_SHIFT) => {
            toggle_focused_in_scratchpad(state, observer);
        }
        "backspace" if exact(KeyModifiers::LOGO) => {
            let [ow, oh] = state.output_size;
            state.sysmenu.reposition(ow, oh);
            state.sysmenu.toggle();
            needs_relayout = false;
        }
        "backspace" if exact(KeyModifiers::CTRL_ALT) => {
            close_focused(state);
            needs_relayout = false;
        }
        "return" | "enter" if exact(KeyModifiers::LOGO) => {
            log::info!("Keybinding Super+Return: launching terminal");
            run_terminal("");
            needs_relayout = false;
        }
        "return" | "enter" if exact(KeyModifiers::LOGO_SHIFT) => {
            log::info!("Keybinding Super+Shift+Return: toggling native Spotlight launcher");
            state.spotlight.toggle();
            needs_relayout = false;
        }
        "j" if exact(KeyModifiers::LOGO) => {
            focus_step(state, observer, 1);
            needs_relayout = false;
        }
        "k" if exact(KeyModifiers::LOGO) => {
            focus_step(state, observer, -1);
            needs_relayout = false;
        }
        "j" | "down" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_stack(state, 1),
        "k" | "up" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_stack(state, -1),
        "q" if exact(KeyModifiers::LOGO) => {
            close_focused(state);
            needs_relayout = false;
        }
        "q" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.status = "quitting".into();
            return true;
        }
        "c" if exact(KeyModifiers::LOGO_SHIFT) => {
            close_focused(state);
            needs_relayout = false;
        }
        "f" if exact(KeyModifiers::LOGO) => toggle_focused(state, true),
        "space" if exact(KeyModifiers::LOGO_SHIFT) => toggle_focused(state, false),
        "space" if exact(KeyModifiers::LOGO) => {
            toggle_focus_float(state, observer);
            needs_relayout = false;
        }
        "space" if exact(KeyModifiers::LOGO_CTRL) => cycle_layout(state),
        "h" if exact(KeyModifiers::LOGO) => state.mfact = (state.mfact - 0.05).clamp(0.1, 0.9),
        "l" if exact(KeyModifiers::LOGO) => state.mfact = (state.mfact + 0.05).clamp(0.1, 0.9),
        "left" | "h" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, -1, 0),
        "right" | "l" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 1, 0),
        "up" | "k" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 0, -1),
        "down" | "j" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 0, 1),
        "xf86audioraisevolume" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86audiolowervolume" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86audiomute" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86monbrightnessup" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("brightnessctl set +5%", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86monbrightnessdown" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("brightnessctl set 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "minus" | "-" if exact(KeyModifiers::LOGO) => {
            run_shell_and_refresh("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "equal" | "=" if exact(KeyModifiers::LOGO) => {
            run_shell_and_refresh("wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+", &state.status_refresh);
            needs_relayout = false;
        }
        "minus" | "-" | "underscore" | "_" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell_and_refresh("brightnessctl set 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "equal" | "=" | "plus" | "+" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell_and_refresh("brightnessctl set +5%", &state.status_refresh);
            needs_relayout = false;
        }
        "minus" | "-" if exact(KeyModifiers::ALT) => {
            run_shell("wtype —");
            needs_relayout = false;
        }
        "b" if exact(KeyModifiers::LOGO) => state.bar.visible = !state.bar.visible,
        "comma" | "," | "less" | "<" if exact(KeyModifiers::LOGO) => {
            focus_monitor(state, observer, -1);
            needs_relayout = false;
        }
        "period" | "." | "greater" | ">" if exact(KeyModifiers::LOGO) => {
            focus_monitor(state, observer, 1);
            needs_relayout = false;
        }
        "comma" | "," | "less" | "<" if exact(KeyModifiers::LOGO_SHIFT) => {
            tag_monitor(state, observer, -1);
        }
        "period" | "." | "greater" | ">" if exact(KeyModifiers::LOGO_SHIFT) => {
            tag_monitor(state, observer, 1);
        }
        "tab" if exact(KeyModifiers::LOGO) => {
            toggle_scratchpad(state, observer);
        }
        "tab" if exact(KeyModifiers::LOGO_SHIFT) => {
            toggle_focused_in_scratchpad(state, observer);
        }
        "0" if exact(KeyModifiers::LOGO) => view_tags(state, observer, tag_mask()),
        "0" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_to_tag(state, observer, tag_mask()),
        "0" if exact(KeyModifiers::LOGO_CTRL) => view_tags(state, observer, tag_mask()),
        "0" if exact(KeyModifiers::LOGO_CTRL_SHIFT) => {
            if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                let tags = window.tag ^ tag_mask();
                if tags != 0 {
                    window.tag = tags;
                }
            }
        }
        digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() && digit != "0" => {
            let number = digit.parse::<u32>().unwrap_or(1);
            let bit = 1 << (number - 1);
            if exact(KeyModifiers::LOGO) {
                view_tags(state, observer, bit);
            } else if exact(KeyModifiers::LOGO_SHIFT) {
                move_focused_to_tag(state, observer, bit);
            } else if exact(KeyModifiers::LOGO_CTRL) {
                let tags = state.active_tags ^ bit;
                if tags != 0 {
                    view_tags(state, observer, tags);
                }
            } else if exact(KeyModifiers::LOGO_CTRL_SHIFT) {
                if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                    let tags = window.tag ^ bit;
                    if tags != 0 {
                        window.tag = tags;
                    }
                }
            } else {
                return false;
            }
        }
        _ => return false,
    }
    if needs_relayout {
        recompute(state);
    }
    true
}

fn toggle_scratchpad(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    if let Some(idx) = state.windows.iter().position(|w| w.scratchpad) {
        let out = state.output_geometry();
        let bar_h = state.effective_bar_height() as i32;
        let wid = state.windows[idx].id;
        let w = &mut state.windows[idx];
        w.scratchpad = false;
        w.tag = state.active_tags.max(1);
        w.floating = true;
        if w.floating_geometry.is_none() {
            let avail_w = out[2].max(1);
            let avail_h = (out[3] - bar_h).max(1);
            let fw = (avail_w * 3 / 5).max(480).min(avail_w);
            let fh = (avail_h * 3 / 5).max(360).min(avail_h);
            w.floating_geometry = Some([
                out[0] + (avail_w - fw) / 2,
                out[1] + bar_h + (avail_h - fh) / 2,
                fw,
                fh,
            ]);
        }
        update_focus(state, observer, Some(wid));
    } else if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        w.scratchpad = true;
        w.floating = true;
        update_focus(state, observer, None);
    }
}

fn toggle_focused_in_scratchpad(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        w.scratchpad = !w.scratchpad;
        if w.scratchpad {
            w.floating = true;
        }
        update_focus(state, observer, None);
    }
}

fn focus_step(state: &mut ShellState, observer: &Arc<ObserverHub>, step: isize) {
    let visible: Vec<u32> = state
        .windows
        .iter()
        .filter(|w| crate::wm::is_entry_visible(w, state.active_tags))
        .map(|w| w.id)
        .collect();
    if visible.is_empty() {
        return;
    }
    let current = visible
        .iter()
        .position(|id| *id == state.focused_id)
        .unwrap_or(0) as isize;
    let next = (current + step).rem_euclid(visible.len() as isize) as usize;
    update_focus(state, observer, Some(visible[next]));
}

fn view_tags(state: &mut ShellState, observer: &Arc<ObserverHub>, tags: u32) {
    if tags == 0 || state.active_tags == tags {
        return;
    }
    let previous = state.active_tags;
    state.active_tags = tags;
    observer.broadcast(TwmEvent::TagChanged {
        previous,
        current: tags,
    });
    update_focus(state, observer, None);
}

fn move_focused_to_tag(state: &mut ShellState, observer: &Arc<ObserverHub>, tag: u32) {
    if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        window.tag = tag;
    }
    update_focus(state, observer, None);
}

fn tag_mask() -> u32 {
    (1 << crate::config::NUM_TAGS) - 1
}

fn move_focused_stack(state: &mut ShellState, step: isize) {
    let Some(current) = state
        .windows
        .iter()
        .position(|window| window.id == state.focused_id)
    else {
        return;
    };
    let visible_positions: Vec<usize> = state
        .windows
        .iter()
        .enumerate()
        .filter(|(_, window)| is_window_visible(window.tag, state.active_tags))
        .map(|(index, _)| index)
        .collect();
    let Some(slot) = visible_positions.iter().position(|index| *index == current) else {
        return;
    };
    let next_slot = (slot as isize + step).rem_euclid(visible_positions.len() as isize) as usize;
    state.windows.swap(current, visible_positions[next_slot]);
    recompute_current_layout(state);
}

fn resize_focused(state: &mut ShellState, dx: i32, dy: i32) {
    let [width, height] = state.output_size;
    if let Some(window) = state
        .windows
        .iter_mut()
        .find(|window| window.id == state.focused_id)
    {
        if !window.floating {
            window.floating = true;
            window.floating_geometry = Some(window.geometry);
        }
        let mut geometry = window.floating_geometry.unwrap_or(window.geometry);
        geometry[2] = (geometry[2] + dx * 24).clamp(1, width.max(1));
        geometry[3] = (geometry[3] + dy * 24).clamp(1, height.max(1));
        window.floating_geometry = Some(geometry);
    }
    recompute_current_layout(state);
}

fn close_focused(state: &mut ShellState) {
    if state.focused_id != 0 {
        state.pending_closes.push(state.focused_id);
    }
}

fn recompute(state: &mut ShellState) {
    recompute_current_layout(state);
}

fn toggle_focused(state: &mut ShellState, fullscreen: bool) {
    if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        if fullscreen {
            window.fullscreen = !window.fullscreen;
        } else {
            window.floating = !window.floating;
            if window.floating && window.floating_geometry.is_none() {
                window.floating_geometry = Some(window.geometry);
            }
        }
    }
}

fn toggle_focus_float(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    let focused_is_floating = state
        .windows
        .iter()
        .find(|window| window.id == state.focused_id)
        .is_some_and(|window| window.floating);
    let next = state.windows.iter().find(|window| {
        is_window_visible(window.tag, state.active_tags) && window.floating != focused_is_floating
    });
    if let Some(window) = next {
        update_focus(state, observer, Some(window.id));
    }
}

fn focus_monitor(state: &mut ShellState, observer: &Arc<ObserverHub>, step: isize) {
    if state.outputs.len() <= 1 {
        return;
    }
    let current = state
        .outputs
        .iter()
        .position(|out| out.name == state.output)
        .unwrap_or(0) as isize;
    let next_idx = (current + step).rem_euclid(state.outputs.len() as isize) as usize;
    let next_out = state.outputs[next_idx].clone();
    state.output = next_out.name.clone();
    state.output_size = [next_out.rect[2].max(1), next_out.rect[3].max(1)];
    let primary_name = &state.outputs[0].name;
    let target = state
        .focus_stack
        .iter()
        .copied()
        .find(|id| {
            state.windows.iter().any(|w| {
                w.id == *id
                    && is_window_visible(w.tag, state.active_tags)
                    && effective_window_output(&w.output_name, primary_name) == next_out.name
            })
        })
        .or_else(|| {
            state
                .windows
                .iter()
                .find(|w| {
                    is_window_visible(w.tag, state.active_tags)
                        && effective_window_output(&w.output_name, primary_name) == next_out.name
                })
                .map(|w| w.id)
        });
    if let Some(id) = target {
        update_focus(state, observer, Some(id));
    } else {
        update_focus(state, observer, None);
    }
}

fn tag_monitor(state: &mut ShellState, observer: &Arc<ObserverHub>, step: isize) {
    if state.outputs.len() <= 1 || state.focused_id == 0 {
        return;
    }
    let Some(win_pos) = state.windows.iter().position(|w| w.id == state.focused_id) else {
        return;
    };
    let primary_name = state.outputs[0].name.clone();
    let cur_name = effective_window_output(&state.windows[win_pos].output_name, &primary_name);
    let current = state
        .outputs
        .iter()
        .position(|out| out.name == cur_name)
        .unwrap_or(0) as isize;
    let next_idx = (current + step).rem_euclid(state.outputs.len() as isize) as usize;
    let next_out = state.outputs[next_idx].clone();
    state.windows[win_pos].output_name = next_out.name.clone();
    if let Some(fg) = state.windows[win_pos].floating_geometry {
        let w = fg[2].min(next_out.rect[2].max(1));
        let h = fg[3].min(next_out.rect[3].max(1));
        state.windows[win_pos].floating_geometry = Some([
            next_out.rect[0] + (next_out.rect[2] - w) / 2,
            next_out.rect[1] + (next_out.rect[3] - h) / 2,
            w,
            h,
        ]);
    }
    state.output = next_out.name;
    state.output_size = [next_out.rect[2].max(1), next_out.rect[3].max(1)];
    recompute_current_layout(state);
    update_focus(state, observer, Some(state.focused_id));
}

fn effective_window_output<'a>(window_output: &'a str, primary_name: &'a str) -> &'a str {
    if window_output.is_empty() {
        primary_name
    } else {
        window_output
    }
}

fn cycle_layout(state: &mut ShellState) {
    state.layout = match state.layout.as_str() {
        "tile" => "monocle",
        "monocle" => "float",
        "float" => "grid",
        "grid" => "dwindle",
        _ => "tile",
    }
    .into();
}

pub fn execute_sysmenu_action(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    action_id: &str,
) -> bool {
    match action_id {
        "lock" => {
            run_shell("if command -v swaylock >/dev/null 2>&1; then exec swaylock; else exec loginctl lock-session; fi");
            false
        }
        "reload" => {
            unsafe {
                nix::libc::raise(crate::config::HOT_RELOAD_SIGNAL);
            }
            false
        }
        "screenshot-region" => {
            run_shell("if command -v twm-screenshot >/dev/null 2>&1; then exec twm-screenshot region; else exec \"$HOME/.local/bin/screenshot\" region; fi");
            false
        }
        "screenshot-screen" => {
            run_shell("if command -v twm-screenshot >/dev/null 2>&1; then exec twm-screenshot screen; else exec \"$HOME/.local/bin/screenshot\" screen; fi");
            false
        }
        "toggle-bar" => {
            state.bar.visible = !state.bar.visible;
            true
        }
        "toggle-gamemode" => {
            let enabling = state.power_mode != "game";
            if !enabling {
                crate::power::resume_clients(&state.paused_pids);
                state.paused_pids.clear();
                state.power_mode = "normal".to_string();
            } else {
                state.power_mode = "game".to_string();
                let to_pause: Vec<i32> = state
                    .background_pids
                    .iter()
                    .copied()
                    .filter(|p| !state.paused_pids.contains(p))
                    .collect();
                if !to_pause.is_empty() {
                    crate::power::pause_clients(&to_pause);
                    state.paused_pids.extend(to_pause);
                }
            }
            observer.broadcast(TwmEvent::GameModeChanged {
                active: enabling,
                reason: "sysmenu".to_string(),
                scanout: if state.direct_scanout {
                    "direct_kms".to_string()
                } else {
                    "composited".to_string()
                },
                direct_scanout: state.direct_scanout,
            });
            false
        }
        "clipmenu" => {
            run_shell("\"$HOME/.local/bin/clipmenu\"");
            false
        }
        "suspend" => {
            run_shell("if command -v swaylock >/dev/null 2>&1; then swaylock -f; fi; exec systemctl suspend");
            false
        }
        "hibernate" => {
            run_shell("if command -v swaylock >/dev/null 2>&1; then swaylock -f; fi; exec systemctl hibernate");
            false
        }
        "reboot" => {
            run_shell("exec systemctl reboot");
            false
        }
        "poweroff" => {
            run_shell("exec systemctl poweroff");
            false
        }
        "leave" => {
            state.status = "quitting".to_string();
            false
        }
        _ => false,
    }
}

fn run_shell_and_refresh(
    command: &str,
    status_refresh: &Arc<(std::sync::Mutex<crate::StatusControl>, std::sync::Condvar)>,
) {
    let wake = Arc::clone(status_refresh);
    match Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
                crate::signal_status_refresh(&wake);
            });
        }
        Err(error) => {
            log::warn!("Could not run key binding command {command:?}: {error}");
        }
    }
}

fn run_shell(command: &str) {
    match Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => {
            log::warn!("Could not run key binding command {command:?}: {error}");
        }
    }
}

fn run_terminal(args: &str) {
    let cmd = if args.is_empty() {
        "if [ -S \"$XDG_RUNTIME_DIR/foot-${WAYLAND_DISPLAY:-wayland-0}.sock\" ] && command -v footclient >/dev/null 2>&1; then exec footclient; else exec foot; fi".to_string()
    } else {
        format!(
            "if [ -S \"$XDG_RUNTIME_DIR/foot-${{WAYLAND_DISPLAY:-wayland-0}}.sock\" ] && command -v footclient >/dev/null 2>&1; then exec footclient {args}; else exec foot {args}; fi"
        )
    };
    run_shell(&cmd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ShellState, WindowEntry};

    fn state_with_windows() -> (ShellState, Arc<ObserverHub>) {
        let mut state = ShellState::new();
        state.windows = (1..=3)
            .map(|id| WindowEntry {
                id,
                tag: 1,
                visible: true,
                ..WindowEntry::default()
            })
            .collect();
        state.focused_id = 1;
        (state, Arc::new(ObserverHub::new()))
    }

    #[test]
    fn dwl_navigation_and_tags_work() {
        let (mut state, observer) = state_with_windows();
        assert!(process_key_event(
            &mut state,
            &observer,
            "j",
            KeyModifiers::LOGO
        ));
        assert_eq!(state.focused_id, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "2",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.windows[1].tag, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "2",
            KeyModifiers::LOGO
        ));
        assert_eq!(state.active_tags, 2);
        state.windows[1].tag = 2;
        assert!(process_key_event(
            &mut state,
            &observer,
            "2",
            KeyModifiers::LOGO_CTRL_SHIFT
        ));
        assert_eq!(state.windows[1].tag, 2);
        assert!(!process_key_event(
            &mut state,
            &observer,
            "x",
            KeyModifiers::NONE
        ));
    }

    #[test]
    fn layout_and_window_shortcuts_work() {
        let (mut state, observer) = state_with_windows();
        process_key_event(&mut state, &observer, "space", KeyModifiers::LOGO_CTRL);
        assert_eq!(state.layout, "monocle");
        process_key_event(&mut state, &observer, "f", KeyModifiers::LOGO);
        assert!(state.windows[0].fullscreen);
        process_key_event(&mut state, &observer, "c", KeyModifiers::LOGO_SHIFT);
        assert_eq!(state.pending_closes, vec![1]);
    }

    #[test]
    fn bar_toggle_and_nmaster_and_monitors_work() {
        let (mut state, observer) = state_with_windows();
        state.output_size = [1920, 1080];
        recompute_current_layout(&mut state);
        assert_eq!(state.windows[0].geometry[1], 24);

        // Super+b hides bar and reclaims top 24px
        assert!(process_key_event(&mut state, &observer, "b", KeyModifiers::LOGO));
        assert!(!state.bar.visible);
        assert_eq!(state.windows[0].geometry[1], 0);
        assert_eq!(state.windows[0].geometry[3], 1080);

        // Super+Shift+i increments nmaster; Super+Shift+d decrements
        assert_eq!(state.nmaster, 1);
        assert!(process_key_event(
            &mut state,
            &observer,
            "i",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.nmaster, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "d",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.nmaster, 1);

        // dwl brightness & volume bindings are recognized
        assert!(process_key_event(
            &mut state,
            &observer,
            "xf86monbrightnessup",
            KeyModifiers::NONE
        ));
        assert!(process_key_event(
            &mut state,
            &observer,
            "minus",
            KeyModifiers::LOGO_SHIFT
        ));
        assert!(process_key_event(
            &mut state,
            &observer,
            "equal",
            KeyModifiers::LOGO_SHIFT
        ));

        // Multi-monitor focus & tag move
        state.output = "DP-1".into();
        state.outputs = vec![
            crate::OutputLayoutInfo {
                name: "DP-1".into(),
                rect: [0, 0, 1920, 1080],
                work_area: None,
            },
            crate::OutputLayoutInfo {
                name: "HDMI-A-1".into(),
                rect: [1920, 0, 1280, 1024],
                work_area: None,
            },
        ];
        state.windows[0].output_name = "DP-1".into();
        state.windows[1].output_name = "HDMI-A-1".into();
        state.focused_id = 1;

        assert!(process_key_event(
            &mut state,
            &observer,
            "period",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.windows[0].output_name, "HDMI-A-1");
        assert_eq!(state.output, "HDMI-A-1");

        assert!(process_key_event(
            &mut state,
            &observer,
            "comma",
            KeyModifiers::LOGO
        ));
        assert_eq!(state.output, "DP-1");
    }

    #[test]
    fn mod_tab_toggles_scratchpad_and_shift_tab_moves_window() {
        let (mut state, observer) = state_with_windows();
        state.output_size = [1920, 1080];
        recompute_current_layout(&mut state);
        assert_eq!(state.focused_id, 1);

        // Super+Shift+Tab sends focused window #1 to scratchpad and shifts focus to #2
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO_SHIFT
        ));
        assert!(state.windows[0].scratchpad);
        assert!(state.windows[0].floating);
        assert_eq!(state.focused_id, 2);

        // Super+Tab opens scratchpad window #1 on current tag as centered floating & focused
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(!state.windows[0].scratchpad);
        assert!(state.windows[0].floating);
        assert!(state.windows[0].floating_geometry.is_some());
        assert_eq!(state.focused_id, 1);

        // Super+Tab again hides focused window #1 back into scratchpad
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(state.windows[0].scratchpad);
        assert_eq!(state.focused_id, 2);
    }
}
