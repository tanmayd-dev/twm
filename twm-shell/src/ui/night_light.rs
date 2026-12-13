//! Toggleable Night Light state, Kelvin slider popup, and RGB gamma gain calculation.

use serde::{Deserialize, Serialize};

const POPUP_WIDTH: i32 = 276;
const POPUP_HEIGHT: i32 = 136;
pub const MIN_KELVIN: u32 = 2500;
pub const MAX_KELVIN: u32 = 6500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NightLightHit {
    Toggle,
    Slider(u32),
    StepDown,
    StepUp,
    Preset(u32),
    Panel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NightLightState {
    pub enabled: bool,
    pub kelvin: u32,
    pub visible: bool,
    pub geometry: [i32; 4],
    #[serde(skip)]
    pub dragging_slider: bool,
    #[serde(skip)]
    pub dirty: bool,
}

impl Default for NightLightState {
    fn default() -> Self {
        Self {
            enabled: false,
            kelvin: crate::config::NIGHT_LIGHT_KELVIN,
            visible: false,
            geometry: [1300, 28, POPUP_WIDTH, POPUP_HEIGHT],
            dragging_slider: false,
            dirty: false,
        }
    }
}

impl NightLightState {
    pub fn toggle(&mut self) -> bool {
        self.enabled = !self.enabled;
        self.dirty = true;
        self.enabled
    }

    pub fn set_kelvin(&mut self, kelvin: u32) {
        self.kelvin = kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
        if !self.enabled {
            self.enabled = true;
        }
        self.dirty = true;
    }

    pub fn step_kelvin(&mut self, delta: i32) {
        let next = (self.kelvin as i32 + delta).clamp(MIN_KELVIN as i32, MAX_KELVIN as i32) as u32;
        self.set_kelvin(next);
    }

    pub fn toggle_popup(&mut self, output_w: i32, bar_h: i32) {
        self.visible = !self.visible;
        if self.visible {
            self.reposition(output_w, bar_h);
        }
    }

    pub fn hide_popup(&mut self) {
        self.visible = false;
        self.dragging_slider = false;
    }

    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let x = (output_w - POPUP_WIDTH - 190).max(8);
        let y = bar_h + 6;
        self.geometry = [x, y, POPUP_WIDTH, POPUP_HEIGHT];
    }

    pub fn toggle_btn_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + gw - 74, gy + 10, 60, 20]
    }

    pub fn slider_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + 14, gy + 48, gw - 28, 22]
    }

    pub fn step_down_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 14, gy + 80, 44, 22]
    }

    pub fn step_up_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + gw - 58, gy + 80, 44, 22]
    }

    pub fn preset_rects(&self) -> [(u32, [i32; 4]); 4] {
        let [gx, gy, _, _] = self.geometry;
        let y = gy + 108;
        let presets = [3000u32, 4000, 5000, 6500];
        let w = 56;
        let gap = 8;
        [
            (presets[0], [gx + 14, y, w, 20]),
            (presets[1], [gx + 14 + (w + gap), y, w, 20]),
            (presets[2], [gx + 14 + (w + gap) * 2, y, w, 20]),
            (presets[3], [gx + 14 + (w + gap) * 3, y, w, 20]),
        ]
    }

    pub fn kelvin_at_x(&self, x: f64) -> u32 {
        let [sx, _, sw, _] = self.slider_rect();
        let ratio = ((x - sx as f64) / sw.max(1) as f64).clamp(0.0, 1.0);
        let raw = MIN_KELVIN as f64 + ratio * (MAX_KELVIN - MIN_KELVIN) as f64;
        // Snap to 50K increments for crisp readouts
        (((raw / 50.0).round() as u32) * 50).clamp(MIN_KELVIN, MAX_KELVIN)
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<NightLightHit> {
        if !self.visible {
            return None;
        }
        let [gx, gy, gw, gh] = self.geometry;
        if x < gx as f64 || x >= (gx + gw) as f64 || y < gy as f64 || y >= (gy + gh) as f64 {
            return None;
        }
        if in_rect(x, y, self.toggle_btn_rect()) {
            return Some(NightLightHit::Toggle);
        }
        if in_rect(x, y, self.slider_rect()) {
            return Some(NightLightHit::Slider(self.kelvin_at_x(x)));
        }
        if in_rect(x, y, self.step_down_rect()) {
            return Some(NightLightHit::StepDown);
        }
        if in_rect(x, y, self.step_up_rect()) {
            return Some(NightLightHit::StepUp);
        }
        for (k, r) in self.preset_rects() {
            if in_rect(x, y, r) {
                return Some(NightLightHit::Preset(k));
            }
        }
        Some(NightLightHit::Panel)
    }

    /// Return `[r, g, b]` linear multipliers in `0.0..=1.0`.
    pub fn rgb_gains(&self) -> [f32; 3] {
        if !self.enabled {
            return [1.0, 1.0, 1.0];
        }
        kelvin_to_rgb_gains(self.kelvin)
    }
}

fn in_rect(x: f64, y: f64, r: [i32; 4]) -> bool {
    x >= r[0] as f64 && x < (r[0] + r[2]) as f64 && y >= r[1] as f64 && y < (r[1] + r[3]) as f64
}

/// Approximate Planckian locus RGB gains normalized so red = 1.0 at warm temperatures.
pub fn kelvin_to_rgb_gains(kelvin: u32) -> [f32; 3] {
    let temp = (kelvin.clamp(MIN_KELVIN, MAX_KELVIN) as f32) / 100.0;
    let r = 1.0_f32;
    let g = (99.470_8 * temp.ln() - 161.119_57) / 255.0;
    let b = if temp >= 66.0 {
        1.0
    } else if temp <= 19.0 {
        0.0
    } else {
        (138.517_73 * (temp - 10.0).ln() - 305.044_8) / 255.0
    };
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_light_kelvin_gains_and_slider_hit() {
        let mut nl = NightLightState::default();
        assert_eq!(nl.kelvin, 4000);
        assert_eq!(nl.rgb_gains(), [1.0, 1.0, 1.0]);
        nl.toggle();
        let [r, g, b] = nl.rgb_gains();
        assert_eq!(r, 1.0);
        assert!(g < 0.9 && g > 0.7);
        assert!(b < 0.75 && b > 0.5);

        nl.toggle_popup(1920, 24);
        assert!(nl.visible);
        let sr = nl.slider_rect();
        let mid_hit = nl.hit_test((sr[0] + sr[2] / 2) as f64, (sr[1] + sr[3] / 2) as f64);
        assert_eq!(mid_hit, Some(NightLightHit::Slider(4500)));
    }
}
