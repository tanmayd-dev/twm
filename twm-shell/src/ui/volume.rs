//! Built-in Unokai-themed volume control popup for `twm-shell`.

use serde::{Deserialize, Serialize};
use std::process::Command;

pub const VOLUME_POPUP_WIDTH: i32 = 288;
pub const VOLUME_POPUP_HEIGHT: i32 = 136;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeHit {
    Slider(u32),
    VolDown,
    VolUp,
    MuteToggle,
    MicMuteToggle,
    Panel,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct VolumePopupState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub volume_pct: u32,
    pub muted: bool,
    pub sink_name: String,
    pub mic_pct: u32,
    pub mic_muted: bool,
    #[serde(skip)]
    pub dragging_slider: bool,
}

impl VolumePopupState {
    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let x = (output_w - VOLUME_POPUP_WIDTH - 12).max(8);
        let y = bar_h + 8;
        self.geometry = [x, y, VOLUME_POPUP_WIDTH, VOLUME_POPUP_HEIGHT];
    }

    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        if self.visible {
            self.hide();
        } else {
            self.reposition(output_w, bar_h);
            self.refresh_from_system();
            self.visible = true;
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.dragging_slider = false;
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        if !self.visible {
            return false;
        }
        let [gx, gy, gw, gh] = self.geometry;
        x >= gx as f64 && x < (gx + gw) as f64 && y >= gy as f64 && y < (gy + gh) as f64
    }

    pub fn slider_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + 14, gy + 54, gw - 28, 16]
    }

    pub fn vol_down_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 14, gy + 94, 38, 26]
    }

    pub fn vol_up_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 58, gy + 94, 38, 26]
    }

    pub fn mute_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 104, gy + 94, 82, 26]
    }

    pub fn mic_mute_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + 194, gy + 94, gw - 208, 26]
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<VolumeHit> {
        if !self.contains(x, y) {
            return None;
        }
        let sr = self.slider_rect();
        if x >= (sr[0] - 4) as f64
            && x <= (sr[0] + sr[2] + 4) as f64
            && y >= (sr[1] - 4) as f64
            && y <= (sr[1] + sr[3] + 4) as f64
        {
            let ratio = ((x - sr[0] as f64) / sr[2].max(1) as f64).clamp(0.0, 1.0);
            let pct = (ratio * 100.0).round() as u32;
            return Some(VolumeHit::Slider(pct));
        }
        if point_in(x, y, self.vol_down_rect()) {
            return Some(VolumeHit::VolDown);
        }
        if point_in(x, y, self.vol_up_rect()) {
            return Some(VolumeHit::VolUp);
        }
        if point_in(x, y, self.mute_rect()) {
            return Some(VolumeHit::MuteToggle);
        }
        if point_in(x, y, self.mic_mute_rect()) {
            return Some(VolumeHit::MicMuteToggle);
        }
        Some(VolumeHit::Panel)
    }

    pub fn slider_pct_at_x(&self, x: f64) -> u32 {
        let sr = self.slider_rect();
        let ratio = ((x - sr[0] as f64) / sr[2].max(1) as f64).clamp(0.0, 1.0);
        (ratio * 100.0).round() as u32
    }

    pub fn refresh_from_system(&mut self) {
        if let Some((pct, muted)) = read_wpctl_volume("@DEFAULT_AUDIO_SINK@") {
            self.volume_pct = pct;
            self.muted = muted;
        }
        if let Some((pct, muted)) = read_wpctl_volume("@DEFAULT_AUDIO_SOURCE@") {
            self.mic_pct = pct;
            self.mic_muted = muted;
        }
        self.sink_name = read_sink_description().unwrap_or_else(|| "Audio Output".to_string());
    }

    pub fn set_volume(&mut self, pct: u32) {
        let clamped = pct.min(100);
        self.volume_pct = clamped;
        let _ = Command::new("wpctl")
            .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{clamped}%")])
            .status();
    }

    pub fn step_volume(&mut self, delta: i32) {
        let next = (self.volume_pct as i32 + delta).clamp(0, 100) as u32;
        self.set_volume(next);
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        let _ = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
            .status();
    }

    pub fn toggle_mic_mute(&mut self) {
        self.mic_muted = !self.mic_muted;
        let _ = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
            .status();
    }
}

fn point_in(x: f64, y: f64, r: [i32; 4]) -> bool {
    x >= r[0] as f64 && x < (r[0] + r[2]) as f64 && y >= r[1] as f64 && y < (r[1] + r[3]) as f64
}

fn read_wpctl_volume(target: &str) -> Option<(u32, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", target])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let muted = text.contains("MUTED");
    let pct = text
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse::<f32>().ok())
        .map(|f| (f * 100.0).round() as u32)
        .unwrap_or(0);
    Some((pct, muted))
}

fn read_sink_description() -> Option<String> {
    let out = Command::new("wpctl")
        .args(["inspect", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for key in ["node.description", "node.nick", "device.description"] {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with(key) || trimmed.contains(key) {
                if let Some((_, val)) = trimmed.split_once('=') {
                    let clean = val.trim().trim_matches('"').trim();
                    if !clean.is_empty() {
                        return Some(clean.to_string());
                    }
                }
            }
        }
    }
    None
}
