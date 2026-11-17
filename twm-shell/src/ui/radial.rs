//! Radial Pie Menu Overlay (`twm-shell/src/ui/radial.rs`)
//!
//! An 8-slice circular pie menu centered on the focused window:
//! - Slice 0: Close (closes focused window)
//! - Slice 1: Float (toggle floating state)
//! - Slice 2: Fullscreen (toggle fullscreen state)
//! - Slice 3: Master (promote window to master)
//! - Slice 4: Monocle (switch to monocle layout)
//! - Slice 5: Tag Next (switch to next workspace tag)
//! - Slice 6: Tag Prev (switch to previous workspace tag)
//! - Slice 7: Spotlight (toggle spotlight HUD)

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::wm::{recompute_layout, tag_to_mask, update_focus};
use crate::ShellState;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const RADIAL_SLICES: [&str; 8] = [
    "Close",
    "Float",
    "Fullscreen",
    "Master",
    "Monocle",
    "Tag Next",
    "Tag Prev",
    "Spotlight",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadialMenuState {
    pub visible: bool,
    pub center: [i32; 2],
    pub radius: f32,
    pub selected_slice: Option<u32>,
    pub slices: Vec<String>,
}

impl Default for RadialMenuState {
    fn default() -> Self {
        Self::new()
    }
}

impl RadialMenuState {
    pub fn new() -> Self {
        RadialMenuState {
            visible: false,
            center: [960, 540],
            radius: 150.0,
            selected_slice: None,
            slices: RADIAL_SLICES.iter().map(|&s| s.to_string()).collect(),
        }
    }

    /// Show the radial menu centered at the specified coordinates.
    pub fn show(&mut self, center: [i32; 2]) {
        self.visible = true;
        self.center = center;
        self.selected_slice = None;
    }

    /// Hide the radial menu.
    pub fn hide(&mut self) {
        self.visible = false;
        self.selected_slice = None;
    }

    /// Update slice hover selection based on analog stick input (x, y in -1.0..=1.0).
    pub fn update_from_stick(&mut self, stick_x: f64, stick_y: f64) {
        let mag = (stick_x * stick_x + stick_y * stick_y).sqrt();
        if mag < 0.4 {
            return;
        }

        // Angle in radians (-PI to PI). 0 is right, PI/2 is down (screen coordinates)
        let angle = stick_y.atan2(stick_x);
        // Normalize angle to [0, 2*PI)
        let mut norm_angle = angle;
        if norm_angle < 0.0 {
            norm_angle += 2.0 * std::f64::consts::PI;
        }

        // 8 slices: each covers 2*PI / 8 = PI / 4 radians (45 degrees)
        // Offset by half a slice (PI / 8) so slice 0 is centered around angle 0 (East)
        let slice_arc = std::f64::consts::PI / 4.0;
        let shifted = (norm_angle + slice_arc / 2.0) % (2.0 * std::f64::consts::PI);
        let slice_idx = ((shifted / slice_arc).floor() as u32) % 8;
        self.selected_slice = Some(slice_idx);
    }
}

/// Select and execute a radial menu slice on `ShellState`.
pub fn execute_radial_slice(
    state: &mut ShellState,
    slice: u32,
    observer: &Arc<ObserverHub>,
) -> Result<String, String> {
    if slice >= 8 {
        return Err(format!("Slice index out of bounds: {slice} (must be 0..=7)"));
    }

    state.radial_menu.selected_slice = Some(slice);
    let slice_name = state.radial_menu.slices[slice as usize].clone();

    match slice {
        0 => {
            // Close
            if state.focused_id != 0 {
                let id = state.focused_id;
                state.pending_closes.push(id);
                state.pending_configures = true;
            }
        }
        1 => {
            // Float
            if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                w.floating = !w.floating;
            }
            recompute_layout(state, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
        }
        2 => {
            // Fullscreen
            if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                w.fullscreen = !w.fullscreen;
            }
            recompute_layout(state, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
        }
        3 => {
            // Master
            if state.focused_id != 0 {
                let id = state.focused_id;
                if let Some(pos) = state.windows.iter().position(|w| w.id == id) {
                    let win = state.windows.remove(pos);
                    state.windows.insert(0, win);
                }
                update_focus(state, observer, Some(id));
                recompute_layout(state, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
            }
        }
        4 => {
            // Monocle
            state.layout = "monocle".to_string();
            recompute_layout(state, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
        }
        5 => {
            // Tag Next
            let active_num = if state.active_tags.count_ones() == 1 {
                state.active_tags.trailing_zeros() + 1
            } else {
                1
            };
            let next_tag = if active_num >= 9 { 1 } else { active_num + 1 };
            let prev_mask = state.active_tags;
            let new_mask = tag_to_mask(next_tag);
            state.active_tags = new_mask;
            observer.broadcast(TwmEvent::TagChanged {
                previous: prev_mask,
                current: new_mask,
            });
            update_focus(state, observer, None);
            recompute_layout(state, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
        }
        6 => {
            // Tag Prev
            let active_num = if state.active_tags.count_ones() == 1 {
                state.active_tags.trailing_zeros() + 1
            } else {
                1
            };
            let prev_tag = if active_num <= 1 { 9 } else { active_num - 1 };
            let prev_mask = state.active_tags;
            let new_mask = tag_to_mask(prev_tag);
            state.active_tags = new_mask;
            observer.broadcast(TwmEvent::TagChanged {
                previous: prev_mask,
                current: new_mask,
            });
            update_focus(state, observer, None);
            recompute_layout(state, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
        }
        7 => {
            // Spotlight
            state.spotlight.toggle();
        }
        _ => unreachable!(),
    }

    state.radial_menu.hide();
    Ok(slice_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_radial_menu_slices_and_visibility() {
        let mut menu = RadialMenuState::new();
        assert!(!menu.visible);
        assert_eq!(menu.slices.len(), 8);

        menu.show([500, 400]);
        assert!(menu.visible);
        assert_eq!(menu.center, [500, 400]);

        menu.hide();
        assert!(!menu.visible);
    }
}
