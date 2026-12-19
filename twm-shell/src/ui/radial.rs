//! Radial Pie Menu Overlay (`twm-shell/src/ui/radial.rs`)
//!
//! A circular pie menu supporting an arbitrary number of slices (`slices.len()`).
//! Default 6-slice symmetric layout (starting at Bottom = +PI/2, clockwise):
//! - Slice 0 (Bottom):       Close (closes focused window)
//! - Slice 1 (Bottom-Left):  Focus Prev (focus previous window in workspace stack)
//! - Slice 2 (Top-Left):     Move Prev (move focused window to previous workspace tag)
//! - Slice 3 (Top):          Fullscreen (toggle fullscreen state)
//! - Slice 4 (Top-Right):    Move Next (move focused window to next workspace tag)
//! - Slice 5 (Bottom-Right): Focus Next (focus next window in workspace stack)

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::wm::{focus_step, recompute_current_layout, tag_to_mask, update_focus};
use crate::ShellState;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const RADIAL_SLICES: [&str; 6] = [
    "Close",
    "Focus Prev",
    "Move Prev",
    "Fullscreen",
    "Move Next",
    "Focus Next",
];

fn default_start_angle() -> f64 {
    std::f64::consts::FRAC_PI_2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadialMenuState {
    pub visible: bool,
    pub center: [i32; 2],
    pub radius: f32,
    pub selected_slice: Option<u32>,
    pub slices: Vec<String>,
    /// Center angle (in radians) of slice 0. Default: +PI/2 (Bottom).
    #[serde(default = "default_start_angle")]
    pub start_angle: f64,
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
            start_angle: default_start_angle(),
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
        if mag < 0.4 || self.slices.is_empty() {
            self.selected_slice = None;
            return;
        }

        let n = self.slices.len();
        let slice_arc = (2.0 * std::f64::consts::PI) / (n as f64);
        // Angle in radians (-PI to PI). 0 is right, PI/2 is down (screen coordinates)
        let angle = stick_y.atan2(stick_x);
        let rel = (angle - self.start_angle + slice_arc * 0.5)
            .rem_euclid(2.0 * std::f64::consts::PI);
        let slice_idx = ((rel / slice_arc).floor() as usize) % n;
        self.selected_slice = Some(slice_idx as u32);
    }
}

fn single_tag_number(tags: u32) -> Option<u32> {
    (tags.count_ones() == 1).then(|| tags.trailing_zeros() + 1)
}

fn step_tag_number(current: u32, delta: i32) -> u32 {
    let num_tags = crate::config::NUM_TAGS as i32;
    let idx = (current.clamp(1, num_tags as u32) - 1) as i32;
    ((idx + delta).rem_euclid(num_tags) + 1) as u32
}

fn move_focused_window_by_tag_step(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    delta: i32,
) {
    if state.focused_id == 0 {
        return;
    }
    if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        let base = single_tag_number(state.active_tags)
            .or_else(|| single_tag_number(w.tag))
            .unwrap_or(1);
        let target_tag = step_tag_number(base, delta);
        w.tag = tag_to_mask(target_tag);
    }
    update_focus(state, observer, None);
    recompute_current_layout(state);
}

fn switch_active_tag_by_step(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    delta: i32,
) {
    let active_num = single_tag_number(state.active_tags).unwrap_or(1);
    let target_tag = step_tag_number(active_num, delta);
    let prev_mask = state.active_tags;
    let new_mask = tag_to_mask(target_tag);
    state.active_tags = new_mask;
    observer.broadcast(TwmEvent::TagChanged {
        previous: prev_mask,
        current: new_mask,
    });
    update_focus(state, observer, None);
    recompute_current_layout(state);
}

/// Select and execute a radial menu slice on `ShellState`.
pub fn execute_radial_slice(
    state: &mut ShellState,
    slice: u32,
    observer: &Arc<ObserverHub>,
) -> Result<String, String> {
    let count = state.radial_menu.slices.len();
    if (slice as usize) >= count {
        return Err(format!(
            "Slice index out of bounds: {slice} (must be 0..{})",
            count
        ));
    }

    state.radial_menu.selected_slice = Some(slice);
    let slice_name = state.radial_menu.slices[slice as usize].clone();

    match slice_name.as_str() {
        "Close" => {
            if state.focused_id != 0 {
                let id = state.focused_id;
                state.pending_closes.push(id);
                state.pending_configures = true;
            }
        }
        "Fullscreen" => {
            if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                w.fullscreen = !w.fullscreen;
            }
            recompute_current_layout(state);
        }
        "Focus Next" => {
            focus_step(state, observer, 1);
        }
        "Focus Prev" => {
            focus_step(state, observer, -1);
        }
        "Move Next" => {
            move_focused_window_by_tag_step(state, observer, 1);
        }
        "Move Prev" => {
            move_focused_window_by_tag_step(state, observer, -1);
        }
        "Float" => {
            if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                w.floating = !w.floating;
            }
            recompute_current_layout(state);
        }
        "Tag Next" => {
            switch_active_tag_by_step(state, observer, 1);
        }
        "Tag Prev" => {
            switch_active_tag_by_step(state, observer, -1);
        }
        "Spotlight" => {
            state.spotlight.toggle();
        }
        _ => {}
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
        assert_eq!(menu.slices.len(), 6);
        assert_eq!(
            menu.slices,
            vec![
                "Close",
                "Focus Prev",
                "Move Prev",
                "Fullscreen",
                "Move Next",
                "Focus Next",
            ]
        );

        // Symmetric stick directions: Down -> Close (0), Up -> Fullscreen (3),
        // Bottom-Right -> Focus Next (5), Bottom-Left -> Focus Prev (1),
        // Top-Right -> Move Next (4), Top-Left -> Move Prev (2)
        menu.update_from_stick(0.0, 1.0);
        assert_eq!(menu.selected_slice, Some(0));
        menu.update_from_stick(0.0, -1.0);
        assert_eq!(menu.selected_slice, Some(3));
        menu.update_from_stick(0.866, 0.5);
        assert_eq!(menu.selected_slice, Some(5));
        menu.update_from_stick(-0.866, 0.5);
        assert_eq!(menu.selected_slice, Some(1));
        menu.update_from_stick(0.866, -0.5);
        assert_eq!(menu.selected_slice, Some(4));
        menu.update_from_stick(-0.866, -0.5);
        assert_eq!(menu.selected_slice, Some(2));

        // Arbitrary number of entries works too (e.g. 3 entries)
        menu.slices = vec!["A".into(), "B".into(), "C".into()];
        menu.update_from_stick(0.0, 1.0);
        assert_eq!(menu.selected_slice, Some(0));

        menu.show([500, 400]);
        assert!(menu.visible);
        assert_eq!(menu.center, [500, 400]);

        menu.hide();
        assert!(!menu.visible);
    }

    #[test]
    fn test_radial_menu_move_window_prev_and_next_workspace() {
        let mut state = ShellState::new();
        let observer = Arc::new(ObserverHub::new());
        state.active_tags = tag_to_mask(1);
        state.windows.push(crate::WindowEntry {
            id: 1,
            title: "w1".to_string(),
            tag: tag_to_mask(1),
            focused: true,
            ..Default::default()
        });
        state.windows.push(crate::WindowEntry {
            id: 2,
            title: "w2".to_string(),
            tag: tag_to_mask(1),
            ..Default::default()
        });
        state.focused_id = 1;

        assert_eq!(RADIAL_SLICES[0], "Close");
        assert_eq!(RADIAL_SLICES[1], "Focus Prev");
        assert_eq!(RADIAL_SLICES[2], "Move Prev");
        assert_eq!(RADIAL_SLICES[3], "Fullscreen");
        assert_eq!(RADIAL_SLICES[4], "Move Next");
        assert_eq!(RADIAL_SLICES[5], "Focus Next");

        // Focus Next -> focuses w2, Focus Prev -> focuses w1
        assert_eq!(execute_radial_slice(&mut state, 5, &observer).unwrap(), "Focus Next");
        assert_eq!(state.focused_id, 2);
        assert_eq!(execute_radial_slice(&mut state, 1, &observer).unwrap(), "Focus Prev");
        assert_eq!(state.focused_id, 1);

        // Fullscreen toggles fullscreen on w1
        assert_eq!(execute_radial_slice(&mut state, 3, &observer).unwrap(), "Fullscreen");
        assert!(state.windows[0].fullscreen);

        // Move focused window (id=1) to next workspace (tag 2)
        let label = execute_radial_slice(&mut state, 4, &observer).unwrap();
        assert_eq!(label, "Move Next");
        assert_eq!(state.windows[0].tag, tag_to_mask(2));
        assert_eq!(state.focused_id, 2);

        // Move newly focused window (id=2) to previous workspace (tag 1 wraps to tag 5)
        let label = execute_radial_slice(&mut state, 2, &observer).unwrap();
        assert_eq!(label, "Move Prev");
        assert_eq!(state.windows[1].tag, tag_to_mask(5));
        assert_eq!(state.focused_id, 0);
    }
}
