//! Dwl-style keyboard bindings and window-manager actions.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::wm::{is_window_visible, recompute_layout, update_focus};
use crate::ShellState;
use std::process::Command;
use std::sync::Arc;

const LOGO: u8 = 1;
const CTRL: u8 = 2;
const SHIFT: u8 = 4;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers(u8);

impl KeyModifiers {
    pub const NONE: Self = Self(0);
    pub const LOGO: Self = Self(LOGO);
    pub const LOGO_SHIFT: Self = Self(LOGO | SHIFT);
    pub const LOGO_CTRL: Self = Self(LOGO | CTRL);
    pub const LOGO_CTRL_SHIFT: Self = Self(LOGO | CTRL | SHIFT);

    pub const fn new(logo: bool, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self(
            (if logo { LOGO } else { 0 })
                | (if ctrl { CTRL } else { 0 })
                | (if shift { SHIFT } else { 0 })
                | (if alt { 8 } else { 0 }),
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
        if modifiers != KeyModifiers::NONE {
            return true;
        }
        match key.as_str() {
            "escape" => state.spotlight.hide(),
            "backspace" => {
                let windows = state.windows.clone();
                state.spotlight.backspace(&windows);
            }
            "return" | "enter" => {
                let candidate = state.spotlight.candidates.first().cloned();
                state.spotlight.hide();
                if let Some(candidate) = candidate {
                    match candidate.kind.as_str() {
                        "window" => {
                            if let Some(id) = candidate.id {
                                update_focus(state, observer, Some(id));
                            }
                        }
                        "application" => {
                            if let Some(exec) = candidate.exec {
                                spawn(&[&exec]);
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
    let exact = |wanted| modifiers == wanted;
    match key.as_str() {
        "e" if exact(KeyModifiers::LOGO) => run_shell("emacsclient -c -a ''"),
        "i" if exact(KeyModifiers::LOGO) => run_shell("footclient nmtui"),
        "o" if exact(KeyModifiers::LOGO) => {
            run_shell("footclient --working-directory \"$HOME/.local/src\" t3code")
        }
        "o" if exact(KeyModifiers::LOGO_SHIFT) => run_shell("\"$HOME/.local/bin/oc-select\""),
        "p" if exact(KeyModifiers::LOGO) => run_shell("playerctl play-pause"),
        "p" if exact(KeyModifiers::LOGO_SHIFT) => state.spotlight.toggle(),
        "s" if exact(KeyModifiers::LOGO) => run_shell("\"$HOME/.local/bin/screenshot\" region"),
        "s" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell("\"$HOME/.local/bin/screenshot\" window")
        }
        "s" if exact(KeyModifiers::LOGO_CTRL_SHIFT) => {
            run_shell("\"$HOME/.local/bin/screenshot\" screen")
        }
        "t" if exact(KeyModifiers::LOGO) => state.tablet_confined = !state.tablet_confined,
        "v" if exact(KeyModifiers::LOGO) => run_shell("\"$HOME/.local/bin/clipmenu\""),
        "v" if exact(KeyModifiers::LOGO_SHIFT) => run_shell("\"$HOME/.local/bin/clipmenu\" delete"),
        "w" if exact(KeyModifiers::LOGO) => run_shell("zen-browser"),
        "backspace" if exact(KeyModifiers::LOGO) => run_shell("\"$HOME/.local/bin/sysmenu\""),
        "return" | "enter" if exact(KeyModifiers::LOGO) => {
            log::info!("Keybinding Super+Return: launching terminal");
            spawn(&["footclient"]);
        }
        "return" | "enter" if exact(KeyModifiers::LOGO_SHIFT) => {
            log::info!("Keybinding Super+Shift+Return: launching application menu");
            spawn(&["fuzzel", "wofi", "bemenu-run"]);
        }
        "j" if exact(KeyModifiers::LOGO) => focus_step(state, observer, 1),
        "k" if exact(KeyModifiers::LOGO) => focus_step(state, observer, -1),
        "j" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_stack(state, 1),
        "k" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_stack(state, -1),
        "q" if exact(KeyModifiers::LOGO) => close_focused(state),
        "q" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.status = "quitting".into();
            return true;
        }
        "c" if exact(KeyModifiers::LOGO_SHIFT) => close_focused(state),
        "f" if exact(KeyModifiers::LOGO) => toggle_focused(state, true),
        "space" if exact(KeyModifiers::LOGO_SHIFT) => toggle_focused(state, false),
        "space" if exact(KeyModifiers::LOGO) => toggle_focus_float(state, observer),
        "space" if exact(KeyModifiers::LOGO_CTRL) => cycle_layout(state),
        "h" if exact(KeyModifiers::LOGO) => state.mfact = (state.mfact - 0.05).clamp(0.1, 0.9),
        "l" if exact(KeyModifiers::LOGO) => state.mfact = (state.mfact + 0.05).clamp(0.1, 0.9),
        "d" if exact(KeyModifiers::LOGO) => state.nmaster = state.nmaster.saturating_sub(1).max(1),
        "left" | "h" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, -1, 0),
        "right" | "l" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 1, 0),
        "up" | "k" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 0, -1),
        "down" | "j" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 0, 1),
        "b" if exact(KeyModifiers::LOGO) => state.bar.visible = !state.bar.visible,
        "tab" if exact(KeyModifiers::LOGO) => focus_step(state, observer, 1),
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
                recompute(state);
            } else {
                return false;
            }
        }
        _ => return false,
    }
    recompute(state);
    true
}

fn focus_step(state: &mut ShellState, observer: &Arc<ObserverHub>, step: isize) {
    let visible: Vec<u32> = state
        .windows
        .iter()
        .filter(|w| is_window_visible(w.tag, state.active_tags))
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
    let [width, height] = state.output_size;
    recompute_layout(state, [0, 0, width, height], crate::config::BAR_HEIGHT);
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
    recompute_layout(state, [0, 0, width, height], crate::config::BAR_HEIGHT);
}

fn close_focused(state: &mut ShellState) {
    if state.focused_id != 0 {
        state.pending_closes.push(state.focused_id);
    }
}

fn recompute(state: &mut ShellState) {
    let [width, height] = state.output_size;
    recompute_layout(state, [0, 0, width, height], crate::config::BAR_HEIGHT);
}

fn toggle_focused(state: &mut ShellState, fullscreen: bool) {
    if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        if fullscreen {
            window.fullscreen = !window.fullscreen;
        } else {
            window.floating = !window.floating;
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

fn cycle_layout(state: &mut ShellState) {
    state.layout = match state.layout.as_str() {
        "tile" => "monocle",
        "monocle" => "float",
        "float" => "grid",
        _ => "tile",
    }
    .into();
}

fn spawn(candidates: &[&str]) {
    for candidate in candidates {
        match Command::new(candidate).spawn() {
            Ok(child) => {
                log::info!(
                    "Started keybinding command {candidate:?} (pid {})",
                    child.id()
                );
                return;
            }
            Err(error) => {
                log::debug!("Could not start keybinding command {candidate:?}: {error}");
            }
        }
    }
    log::warn!("No executable found for binding candidates: {candidates:?}");
}

fn run_shell(command: &str) {
    if let Err(error) = Command::new("sh").arg("-c").arg(command).spawn() {
        log::warn!("Could not run key binding command {command:?}: {error}");
    }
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
}
