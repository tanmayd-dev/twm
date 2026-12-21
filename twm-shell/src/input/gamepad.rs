//! PS3 Controller / Gamepad WM Navigation Subsystem (`twm-shell/src/input/gamepad.rs`)
//!
//! Modal state machine:
//! - `AppMode` ("app"): Zero-overhead passthrough for games and emulators.
//! - `WmMode` ("wm"): Desktop control mode toggled via `BTN_MODE` (PS / Guide button).
//!
//! Controls in `WmMode`:
//! - Left Stick: Analog cursor emulation with deadzone filtering & acceleration curve.
//! - Right Stick: Smooth scrolling (`REL_WHEEL`).
//! - Face Buttons:
//!   - `BTN_SOUTH` (A/Cross): Select / click / activate radial menu slice.
//!   - `BTN_EAST` (B/Circle): Back / cancel / dismiss radial menu or OSK.
//!   - `BTN_WEST` (X/Square): Toggle floating (`toggle-floating`).
//!   - `BTN_NORTH` (Y/Triangle): Toggle fullscreen (`toggle-fullscreen`).
//! - Bumpers / Triggers:
//!   - `BTN_TL` (L1): Chord modifier (e.g. `L1 + D-Pad` cycles window focus next/prev).
//!   - `BTN_TR` (R1): Close window (`close`).
//!   - `BTN_SELECT` (Select/Share): Toggle dock.
//!   - `BTN_START` (Start/Options): Toggle Spotlight HUD.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::wm::{is_window_visible, recompute_current_layout, update_focus};
use crate::ShellState;
use log::info;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const DEADZONE: f64 = 0.15;
const CURSOR_SPEED: f64 = 9.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamepadState {
    pub cursor: [f64; 2],
    pub scroll: f64,
    pub l1_held: bool,
    #[serde(default)]
    pub l2_held: bool,
    #[serde(default)]
    pub r2_held: bool,
    pub left_stick: [f64; 2],
    pub right_stick: [f64; 2],
    pub last_button: Option<String>,
    #[serde(default)]
    pub connected_controllers: usize,
    #[serde(skip)]
    pub hat_x_key: Option<u32>,
    #[serde(skip)]
    pub hat_y_key: Option<u32>,
    #[serde(skip)]
    pub select_held: bool,
    #[serde(skip)]
    pub start_held: bool,
}

impl Default for GamepadState {
    fn default() -> Self {
        Self::new()
    }
}

impl GamepadState {
    pub fn new() -> Self {
        GamepadState {
            cursor: [960.0, 540.0],
            scroll: 0.0,
            l1_held: false,
            l2_held: false,
            r2_held: false,
            left_stick: [0.0, 0.0],
            right_stick: [0.0, 0.0],
            last_button: None,
            connected_controllers: 0,
            hat_x_key: None,
            hat_y_key: None,
            select_held: false,
            start_held: false,
        }
    }
}

/// Keep the status bar's `twm-gamepad` indicator in sync with `gamepad` state.
pub fn sync_gamepad_bar_widget(state: &mut ShellState) {
    if state.gamepad.connected_controllers == 0 {
        state.bar.remove_widget("twm-gamepad");
        return;
    }
    let text = if state.gamepad_mode == "wm" {
        "GP:WM".to_string()
    } else {
        "GP:APP".to_string()
    };
    if let Some(existing) = state.bar.widgets.iter_mut().find(|w| w.id == "twm-gamepad") {
        existing.text = text;
    } else {
        state.bar.widgets.insert(
            0,
            crate::ui::bar::BarWidget {
                id: "twm-gamepad".to_string(),
                icon: None,
                text,
                click: None,
            },
        );
    }
}

/// Apply deadzone filtering and polynomial acceleration curve.
pub fn apply_curve(val: f64) -> f64 {
    let abs_val = val.abs();
    if abs_val <= DEADZONE {
        0.0
    } else {
        let norm = (abs_val - DEADZONE) / (1.0 - DEADZONE);
        val.signum() * norm * norm
    }
}

/// Returns true if either analog stick is currently deflected beyond the deadzone.
pub fn is_stick_active(gamepad: &GamepadState) -> bool {
    gamepad.left_stick[0].abs() > DEADZONE
        || gamepad.left_stick[1].abs() > DEADZONE
        || gamepad.right_stick[1].abs() > DEADZONE
}

/// Compute per-tick cursor delta from the left analog stick.
pub fn stick_cursor_delta(left_stick: [f64; 2]) -> [f64; 2] {
    [
        apply_curve(left_stick[0]) * CURSOR_SPEED,
        apply_curve(left_stick[1]) * CURSOR_SPEED,
    ]
}

/// Compute per-tick vertical scroll delta from the right analog stick.
pub fn stick_scroll_delta(right_stick_y: f64) -> f64 {
    apply_curve(right_stick_y) * 10.0
}

/// Process an injected gamepad event (button or axis).
pub fn process_gamepad_event(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    button_or_axis: &str,
    value: f64,
) -> Result<(), String> {
    let key = button_or_axis.trim().to_uppercase();
    let is_press = value > 0.5;

    // Check BTN_MODE toggle (Guide / PS button)
    if is_mode_button(&key) {
        if is_press {
            toggle_gamepad_mode(state, observer);
        }
        return Ok(());
    }

    // Track SELECT + START chord so controllers without a working PS/BTN_MODE
    // button over Bluetooth can still toggle between AppMode and WmMode.
    if is_select_button(&key) {
        let was_held = state.gamepad.select_held;
        state.gamepad.select_held = is_press;
        if is_press && !was_held && state.gamepad.start_held {
            toggle_gamepad_mode(state, observer);
            return Ok(());
        }
    } else if is_start_button(&key) {
        let was_held = state.gamepad.start_held;
        state.gamepad.start_held = is_press;
        if is_press && !was_held && state.gamepad.select_held {
            toggle_gamepad_mode(state, observer);
            return Ok(());
        }
    }

    // In AppMode, pass through (do not process WM shortcuts)
    if state.gamepad_mode != "wm" {
        return Ok(());
    }

    // --- In WmMode ---
    match key.as_str() {
        // Left stick: Analog cursor emulation (or radial menu selection when open)
        "ABS_X" | "LEFT_STICK_X" | "STICK_X" => {
            state.gamepad.left_stick[0] = value;
            if state.radial_menu.visible {
                state.radial_menu.update_from_stick(
                    state.gamepad.left_stick[0],
                    state.gamepad.left_stick[1],
                );
            } else {
                let delta = apply_curve(value) * CURSOR_SPEED;
                state.gamepad.cursor[0] = (state.gamepad.cursor[0] + delta).clamp(0.0, 1920.0);
            }
        }
        "ABS_Y" | "LEFT_STICK_Y" | "STICK_Y" => {
            state.gamepad.left_stick[1] = value;
            if state.radial_menu.visible {
                state.radial_menu.update_from_stick(
                    state.gamepad.left_stick[0],
                    state.gamepad.left_stick[1],
                );
            } else {
                let delta = apply_curve(value) * CURSOR_SPEED;
                state.gamepad.cursor[1] = (state.gamepad.cursor[1] + delta).clamp(0.0, 1080.0);
            }
        }

        // Right stick: Smooth scrolling (or OSK navigation when OSK is open)
        "ABS_RY" | "RIGHT_STICK_Y" => {
            state.gamepad.right_stick[1] = value;
            if !state.osk.visible {
                let scroll_delta = apply_curve(value) * 10.0;
                state.gamepad.scroll += scroll_delta;
            }
        }
        "ABS_RX" | "RIGHT_STICK_X" => {
            state.gamepad.right_stick[0] = value;
        }

        // BTN_TL (L1): Previous workspace
        "BTN_TL" | "L1" | "LB" => {
            state.gamepad.l1_held = is_press;
            if is_press {
                cycle_workspace(state, observer, -1);
            }
        }

        // BTN_TR (R1): Next workspace
        "BTN_TR" | "R1" | "RB" => {
            if is_press {
                cycle_workspace(state, observer, 1);
            }
        }

        // R2 (ABS_RZ / BTN_TR2): Hold to show radial menu, release to execute/hide
        "ABS_RZ" | "BTN_TR2" | "R2" | "RT" => {
            if is_press && !state.gamepad.r2_held {
                state.gamepad.r2_held = true;
                let cx = state.gamepad.cursor[0].round() as i32;
                let cy = state.gamepad.cursor[1].round() as i32;
                state.radial_menu.show([cx, cy]);
            } else if !is_press && state.gamepad.r2_held {
                state.gamepad.r2_held = false;
                if state.radial_menu.visible {
                    if let Some(slice) = state.radial_menu.selected_slice {
                        let _ = crate::ui::radial::execute_radial_slice(state, slice, observer);
                    }
                    state.radial_menu.hide();
                }
            }
        }

        // L2 (ABS_Z / BTN_TL2): Hold to show virtual keyboard (OSK), release to hide
        "ABS_Z" | "BTN_TL2" | "L2" | "LT" => {
            if is_press && !state.gamepad.l2_held {
                state.gamepad.l2_held = true;
                state.osk.show();
            } else if !is_press && state.gamepad.l2_held {
                state.gamepad.l2_held = false;
                state.osk.hide();
            }
        }

        // BTN_NORTH (Xbox X / PS Square position) & BTN_WEST (Xbox Y / PS Triangle position):
        // Handled as right-click / middle-click in WaylandState.
        "BTN_NORTH" | "BTN_WEST" | "X" | "Y" | "SQUARE" | "TRIANGLE" | "BTN_X" | "BTN_Y" => {}

        // BTN_SOUTH (A / Cross): Select / click / confirm
        "BTN_SOUTH" | "A" | "CROSS" | "BTN_A" => {
            if is_press {
                if state.radial_menu.visible {
                    if let Some(slice) = state.radial_menu.selected_slice {
                        let _ = crate::ui::radial::execute_radial_slice(state, slice, observer);
                    } else {
                        state.radial_menu.hide();
                    }
                } else if state.osk.visible {
                    let _ = crate::ui::osk::press_osk_key(state);
                } else {
                    // Pointer click at current gamepad cursor: check if hitting any window
                    let [cx, cy] = state.gamepad.cursor;
                    let target_id = state
                        .windows
                        .iter()
                        .filter(|w| is_window_visible(w.tag, state.active_tags))
                        .find(|w| {
                            let [wx, wy, ww, wh] = w.geometry;
                            let wx_f = wx as f64;
                            let wy_f = wy as f64;
                            let ww_f = ww as f64;
                            let wh_f = wh as f64;
                            cx >= wx_f
                                && cx <= wx_f + ww_f
                                && cy >= wy_f
                                && cy <= wy_f + wh_f
                        })
                        .map(|w| w.id);
                    if let Some(id) = target_id {
                        update_focus(state, observer, Some(id));
                    }
                }
            }
        }

        // BTN_EAST (B / Circle): Enter (handled in WaylandState; also submits Spotlight)
        "BTN_EAST" | "B" | "CIRCLE" | "BTN_B" => {
            if is_press && state.spotlight.visible {
                crate::input::process_key_event(
                    state,
                    observer,
                    "return",
                    crate::input::KeyModifiers::NONE,
                );
            }
        }

        // BTN_SELECT (Select / Share): Toggle dock
        "BTN_SELECT" | "SELECT" | "SHARE" | "BACK" => {
            if is_press {
                let win_count = state
                    .windows
                    .iter()
                    .filter(|w| is_window_visible(w.tag, state.active_tags))
                    .count();
                state.dock.toggle(win_count);
            }
        }

        // BTN_START (Start / Options): Toggle Spotlight HUD
        "BTN_START" | "START" | "OPTIONS" => {
            if is_press {
                state.spotlight.toggle();
            }
        }

        // D-Pad or ABS_HAT0
        "BTN_DPAD_RIGHT" | "DPAD_RIGHT" | "RIGHT" => {
            if is_press {
                handle_dpad_nav(state, observer, 0, 1);
            }
        }
        "BTN_DPAD_LEFT" | "DPAD_LEFT" | "LEFT" => {
            if is_press {
                handle_dpad_nav(state, observer, 0, -1);
            }
        }
        "BTN_DPAD_DOWN" | "DPAD_DOWN" | "DOWN" => {
            if is_press {
                handle_dpad_nav(state, observer, 1, 0);
            }
        }
        "BTN_DPAD_UP" | "DPAD_UP" | "UP" => {
            if is_press {
                handle_dpad_nav(state, observer, -1, 0);
            }
        }
        "ABS_HAT0X" | "HAT0X" => {
            if value > 0.5 {
                handle_dpad_nav(state, observer, 0, 1);
            } else if value < -0.5 {
                handle_dpad_nav(state, observer, 0, -1);
            }
        }
        "ABS_HAT0Y" | "HAT0Y" => {
            if value > 0.5 {
                handle_dpad_nav(state, observer, 1, 0);
            } else if value < -0.5 {
                handle_dpad_nav(state, observer, -1, 0);
            }
        }

        _ => {}
    }

    state.gamepad.last_button = Some(key);
    Ok(())
}

fn toggle_gamepad_mode(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    let next_mode = if state.gamepad_mode == "wm" {
        "app"
    } else {
        "wm"
    };
    state.gamepad_mode = next_mode.to_string();
    info!("Gamepad mode toggled: {}", state.gamepad_mode);
    observer.broadcast(TwmEvent::GamepadModeChanged {
        mode: state.gamepad_mode.clone(),
    });

    // If exiting WM mode, hide overlays
    if state.gamepad_mode == "app" {
        state.radial_menu.hide();
        state.osk.hide();
    }
    sync_gamepad_bar_widget(state);
}

fn is_mode_button(key: &str) -> bool {
    matches!(key, "BTN_MODE" | "MODE" | "GUIDE" | "PS" | "BTN_GUIDE")
}

fn is_select_button(key: &str) -> bool {
    matches!(key, "BTN_SELECT" | "SELECT" | "SHARE" | "BACK")
}

fn is_start_button(key: &str) -> bool {
    matches!(key, "BTN_START" | "START" | "OPTIONS")
}

fn cycle_workspace(state: &mut ShellState, observer: &Arc<ObserverHub>, delta: i32) {
    let active_num = if state.active_tags.count_ones() == 1 {
        state.active_tags.trailing_zeros() + 1
    } else {
        1
    };
    let next_tag = if delta >= 0 {
        if active_num >= 9 { 1 } else { active_num + 1 }
    } else if active_num <= 1 {
        9
    } else {
        active_num - 1
    };
    let prev_mask = state.active_tags;
    let new_mask = crate::wm::tag_to_mask(next_tag);
    state.active_tags = new_mask;
    observer.broadcast(TwmEvent::TagChanged {
        previous: prev_mask,
        current: new_mask,
    });
    let top = crate::wm::find_top_visible(&state.focus_stack, &state.windows, new_mask);
    update_focus(state, observer, top);
    recompute_current_layout(state);
}

fn handle_dpad_nav(
    state: &mut ShellState,
    _observer: &Arc<ObserverHub>,
    d_row: i32,
    d_col: i32,
) {
    if state.osk.visible {
        state.osk.navigate(d_row, d_col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WindowEntry;

    #[test]
    fn test_gamepad_mode_toggle_and_actions() {
        let mut state = ShellState::new();
        let obs = Arc::new(ObserverHub::new());

        assert_eq!(state.gamepad_mode, "app");

        // Injecting BTN_WEST in AppMode should have no effect
        process_gamepad_event(&mut state, &obs, "BTN_WEST", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "app");

        // Toggle BTN_MODE -> WmMode
        process_gamepad_event(&mut state, &obs, "BTN_MODE", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "wm");

        // Map window
        state.windows.push(WindowEntry {
            id: 1,
            title: "TestWin".to_string(),
            app_id: "test".to_string(),
            tag: 1,
            geometry: [0, 24, 1920, 1056],
            floating: false,
            fullscreen: false,
            focused: true,
            visible: true,
            floating_geometry: None,
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        });
        state.focused_id = 1;

        // Map second window on tag 1
        state.windows.push(WindowEntry {
            id: 2,
            title: "TestWin2".to_string(),
            app_id: "test2".to_string(),
            tag: 1,
            geometry: [0, 24, 1920, 1056],
            floating: false,
            fullscreen: false,
            focused: false,
            visible: true,
            floating_geometry: None,
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        });

        // D-Pad acts as normal arrow keys when OSK is closed (no WM focus hijacking)
        process_gamepad_event(&mut state, &obs, "BTN_DPAD_DOWN", 1.0).unwrap();
        assert_eq!(state.focused_id, 1);

        // L1 / R1 cycle workspaces
        process_gamepad_event(&mut state, &obs, "BTN_TR", 1.0).unwrap();
        assert_eq!(state.active_tags, 2);
        process_gamepad_event(&mut state, &obs, "BTN_TL", 1.0).unwrap();
        assert_eq!(state.active_tags, 1);

        // R2 shows radial menu and hides when lifted
        process_gamepad_event(&mut state, &obs, "ABS_RZ", 1.0).unwrap();
        assert!(state.radial_menu.visible);
        process_gamepad_event(&mut state, &obs, "ABS_RZ", 0.0).unwrap();
        assert!(!state.radial_menu.visible);

        // L2 shows OSK and hides when lifted
        process_gamepad_event(&mut state, &obs, "ABS_Z", 1.0).unwrap();
        assert!(state.osk.visible);
        process_gamepad_event(&mut state, &obs, "ABS_Z", 0.0).unwrap();
        assert!(!state.osk.visible);

        // Toggle BTN_MODE -> AppMode
        process_gamepad_event(&mut state, &obs, "BTN_MODE", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "app");
    }

    #[test]
    fn test_select_start_chord_toggles_gamepad_mode() {
        let mut state = ShellState::new();
        let obs = Arc::new(ObserverHub::new());
        assert_eq!(state.gamepad_mode, "app");

        // Pressing SELECT alone stays in app mode
        process_gamepad_event(&mut state, &obs, "BTN_SELECT", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "app");

        // Pressing START while SELECT is held toggles to wm mode
        process_gamepad_event(&mut state, &obs, "BTN_START", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "wm");

        // Release both
        process_gamepad_event(&mut state, &obs, "BTN_START", 0.0).unwrap();
        process_gamepad_event(&mut state, &obs, "BTN_SELECT", 0.0).unwrap();
        assert_eq!(state.gamepad_mode, "wm");

        // Reverse order (START then SELECT) toggles back to app mode
        process_gamepad_event(&mut state, &obs, "BTN_START", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "wm");
        process_gamepad_event(&mut state, &obs, "BTN_SELECT", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "app");
    }
}
