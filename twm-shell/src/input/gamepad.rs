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
const CURSOR_SPEED: f64 = 18.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamepadState {
    pub cursor: [f64; 2],
    pub scroll: f64,
    pub l1_held: bool,
    pub left_stick: [f64; 2],
    pub right_stick: [f64; 2],
    pub last_button: Option<String>,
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
            left_stick: [0.0, 0.0],
            right_stick: [0.0, 0.0],
            last_button: None,
        }
    }
}

/// Apply deadzone filtering and polynomial acceleration curve.
fn apply_curve(val: f64) -> f64 {
    let abs_val = val.abs();
    if abs_val <= DEADZONE {
        0.0
    } else {
        let norm = (abs_val - DEADZONE) / (1.0 - DEADZONE);
        val.signum() * norm * norm
    }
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
        }
        return Ok(());
    }

    // In AppMode, pass through (do not process WM shortcuts)
    if state.gamepad_mode != "wm" {
        return Ok(());
    }

    // --- In WmMode ---
    match key.as_str() {
        // Left stick: Analog cursor emulation
        "ABS_X" | "LEFT_STICK_X" | "STICK_X" => {
            state.gamepad.left_stick[0] = value;
            let delta = apply_curve(value) * CURSOR_SPEED;
            state.gamepad.cursor[0] = (state.gamepad.cursor[0] + delta).clamp(0.0, 1920.0);
            if state.radial_menu.visible {
                state.radial_menu.update_from_stick(
                    state.gamepad.left_stick[0],
                    state.gamepad.left_stick[1],
                );
            }
        }
        "ABS_Y" | "LEFT_STICK_Y" | "STICK_Y" => {
            state.gamepad.left_stick[1] = value;
            let delta = apply_curve(value) * CURSOR_SPEED;
            state.gamepad.cursor[1] = (state.gamepad.cursor[1] + delta).clamp(0.0, 1080.0);
            if state.radial_menu.visible {
                state.radial_menu.update_from_stick(
                    state.gamepad.left_stick[0],
                    state.gamepad.left_stick[1],
                );
            }
        }

        // Right stick: Smooth scrolling
        "ABS_RY" | "RIGHT_STICK_Y" => {
            state.gamepad.right_stick[1] = value;
            let scroll_delta = apply_curve(value) * 10.0;
            state.gamepad.scroll += scroll_delta;
        }
        "ABS_RX" | "RIGHT_STICK_X" => {
            state.gamepad.right_stick[0] = value;
        }

        // BTN_TL (L1): Chord modifier
        "BTN_TL" | "L1" | "LB" => {
            state.gamepad.l1_held = is_press;
        }

        // BTN_TR (R1): Close window
        "BTN_TR" | "R1" | "RB" => {
            if is_press && state.focused_id != 0 {
                let id = state.focused_id;
                state.pending_closes.push(id);
                state.pending_configures = true;
            }
        }

        // BTN_WEST (X / Square): Toggle floating
        "BTN_WEST" | "X" | "SQUARE" | "BTN_X" => {
            if is_press && state.focused_id != 0 {
                let id = state.focused_id;
                if let Some(w) = state.windows.iter_mut().find(|w| w.id == id) {
                    w.floating = !w.floating;
                }
                recompute_current_layout(state);
            }
        }

        // BTN_NORTH (Y / Triangle): Toggle fullscreen
        "BTN_NORTH" | "Y" | "TRIANGLE" | "BTN_Y" => {
            if is_press && state.focused_id != 0 {
                let id = state.focused_id;
                if let Some(w) = state.windows.iter_mut().find(|w| w.id == id) {
                    w.fullscreen = !w.fullscreen;
                }
                recompute_current_layout(state);
            }
        }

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

        // BTN_EAST (B / Circle): Back / dismiss
        "BTN_EAST" | "B" | "CIRCLE" | "BTN_B" => {
            if is_press {
                if state.radial_menu.visible {
                    state.radial_menu.hide();
                } else if state.osk.visible {
                    state.osk.hide();
                }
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

fn is_mode_button(key: &str) -> bool {
    matches!(key, "BTN_MODE" | "MODE" | "GUIDE" | "PS" | "BTN_GUIDE")
}

fn handle_dpad_nav(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    d_row: i32,
    d_col: i32,
) {
    if state.gamepad.l1_held {
        // L1 + D-Pad cycles window focus next / prev
        let visible: Vec<u32> = state
            .windows
            .iter()
            .filter(|w| is_window_visible(w.tag, state.active_tags))
            .map(|w| w.id)
            .collect();
        if visible.is_empty() {
            return;
        }

        let curr_idx = visible
            .iter()
            .position(|&id| id == state.focused_id)
            .unwrap_or(0);

        if d_col > 0 || d_row > 0 {
            // Next
            let next_id = visible[(curr_idx + 1) % visible.len()];
            update_focus(state, observer, Some(next_id));
        } else {
            // Prev
            let prev_id = visible[(curr_idx + visible.len() - 1) % visible.len()];
            update_focus(state, observer, Some(prev_id));
        }
    } else if state.osk.visible {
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

        // In WmMode, BTN_WEST toggles floating
        process_gamepad_event(&mut state, &obs, "BTN_WEST", 1.0).unwrap();
        assert!(state.windows[0].floating);

        // BTN_NORTH toggles fullscreen
        process_gamepad_event(&mut state, &obs, "BTN_NORTH", 1.0).unwrap();
        assert!(state.windows[0].fullscreen);

        // Toggle BTN_MODE -> AppMode
        process_gamepad_event(&mut state, &obs, "BTN_MODE", 1.0).unwrap();
        assert_eq!(state.gamepad_mode, "app");
    }
}
