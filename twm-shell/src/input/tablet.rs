//! Wacom Tablet Subsystem (`twm-shell/src/input/tablet.rs`)
//!
//! High-precision tablet event processing:
//! - Sub-pixel coordinates, normalized pressure (0.0..1.0), and tilt (tilt_x, tilt_y).
//! - Surface confinement toggle (`Super+T` or `twmctl dispatch toggle-tablet-confinement`).
//!   - When active (`tablet_confined: true`): maps and clamps coordinates strictly to the
//!     focused window's bounding box [x, y, w, h].
//!   - When inactive: maps across the entire output surface [0, 0, width, height].

use crate::ShellState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabletState {
    pub cursor: [f64; 2],
    pub pressure: f64,
    pub tilt: [f64; 2],
    pub last_mapped: [f64; 2],
}

impl Default for TabletState {
    fn default() -> Self {
        Self::new()
    }
}

impl TabletState {
    pub fn new() -> Self {
        TabletState {
            cursor: [0.0, 0.0],
            pressure: 0.0,
            tilt: [0.0, 0.0],
            last_mapped: [0.0, 0.0],
        }
    }
}

/// Process a tablet motion/stylus event and update `ShellState`.
pub fn process_tablet_event(
    state: &mut ShellState,
    x: f64,
    y: f64,
    pressure: f64,
    tilt_x: f64,
    tilt_y: f64,
) -> [f64; 2] {
    let pressure = pressure.clamp(0.0, 1.0);

    let (cx, cy) = if state.tablet_confined {
        // Find focused window
        if let Some(w) = state.windows.iter().find(|w| w.id == state.focused_id) {
            let [wx, wy, ww, wh] = w.geometry;
            let wx_f = wx as f64;
            let wy_f = wy as f64;
            let ww_f = (ww as f64).max(1.0);
            let wh_f = (wh as f64).max(1.0);
            let min_x = wx_f;
            let max_x = wx_f + ww_f;
            let min_y = wy_f;
            let max_y = wy_f + wh_f;
            let mapped_x = (min_x + x * ww_f).clamp(min_x, max_x);
            let mapped_y = (min_y + y * wh_f).clamp(min_y, max_y);
            (mapped_x, mapped_y)
        } else {
            let mapped_x = (x * 1920.0).clamp(0.0, 1920.0);
            let mapped_y = (y * 1080.0).clamp(0.0, 1080.0);
            (mapped_x, mapped_y)
        }
    } else {
        let mapped_x = (x * 1920.0).clamp(0.0, 1920.0);
        let mapped_y = (y * 1080.0).clamp(0.0, 1080.0);
        (mapped_x, mapped_y)
    };

    state.tablet.cursor = [cx, cy];
    state.tablet.pressure = pressure;
    state.tablet.tilt = [tilt_x, tilt_y];
    state.tablet.last_mapped = [cx, cy];

    [cx, cy]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WindowEntry;

    #[test]
    fn test_tablet_confinement_clamping() {
        let mut state = ShellState::new();
        state.windows.push(WindowEntry {
            id: 1,
            title: "Krita".to_string(),
            app_id: "krita".to_string(),
            tag: 1,
            geometry: [100, 100, 800, 600],
            floating: true,
            fullscreen: false,
            focused: true,
            visible: true,
            floating_geometry: Some([100, 100, 800, 600]),
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        });
        state.focused_id = 1;
        state.tablet_confined = true;

        let [x0, y0] = process_tablet_event(&mut state, 0.0, 0.0, 0.5, 0.0, 0.0);
        assert_eq!([x0, y0], [100.0, 100.0]);

        let [x1, y1] = process_tablet_event(&mut state, 1.0, 1.0, 0.8, 0.1, -0.1);
        assert_eq!([x1, y1], [900.0, 700.0]);

        // Beyond bounds clamped strictly to window geometry
        let [x_oob, y_oob] = process_tablet_event(&mut state, -0.5, 2.0, 1.0, 0.0, 0.0);
        assert_eq!([x_oob, y_oob], [100.0, 700.0]);

        // Unconfined maps to output (1920x1080)
        state.tablet_confined = false;
        let [ux, uy] = process_tablet_event(&mut state, 0.5, 0.5, 0.5, 0.0, 0.0);
        assert_eq!([ux, uy], [960.0, 540.0]);

        // Degenerate/zero window geometry does not panic
        state.tablet_confined = true;
        state.windows[0].geometry = [50, 50, 0, -10];
        let [dx, dy] = process_tablet_event(&mut state, 0.5, 0.5, 0.5, 0.0, 0.0);
        assert!(dx >= 50.0 && dy >= 50.0);

        // Near i32::MAX does not overflow
        state.windows[0].geometry = [i32::MAX - 100, i32::MAX - 100, 200, 200];
        let [ox, oy] = process_tablet_event(&mut state, 0.5, 0.5, 0.5, 0.0, 0.0);
        assert!(ox.is_finite() && oy.is_finite());
    }
}
