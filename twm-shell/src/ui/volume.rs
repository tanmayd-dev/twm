//! Built-in Unokai-themed sound manager popup for `twm-shell`.

use serde::{Deserialize, Serialize};
use std::process::Command;

pub const VOLUME_POPUP_WIDTH: i32 = 316;
pub const VOLUME_POPUP_BASE_HEIGHT: i32 = 136;
pub const MAX_VISIBLE_SINKS: usize = 4;
pub const MAX_VISIBLE_APPS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSink {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioAppStream {
    pub id: u32,
    pub name: String,
    pub volume_pct: u32,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeHit {
    Slider(u32),
    VolDown,
    VolUp,
    MuteToggle,
    MicMuteToggle,
    SelectSink(usize),
    AppSlider(u32, u32),
    AppMute(u32),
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
    #[serde(default)]
    pub sinks: Vec<AudioSink>,
    #[serde(default)]
    pub apps: Vec<AudioAppStream>,
    #[serde(skip)]
    pub dragging_slider: bool,
    #[serde(skip)]
    pub dragging_app_id: Option<u32>,
}

impl VolumePopupState {
    pub fn computed_height(&self) -> i32 {
        let mut h = VOLUME_POPUP_BASE_HEIGHT;
        let sink_count = self.sinks.len().min(MAX_VISIBLE_SINKS);
        if sink_count > 0 {
            h += 22 + sink_count as i32 * 24 + 6;
        }
        let app_count = self.apps.len().min(MAX_VISIBLE_APPS);
        if app_count > 0 {
            h += 22 + app_count as i32 * 38 + 6;
        }
        h
    }

    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let h = self.computed_height();
        let x = (output_w - VOLUME_POPUP_WIDTH - 12).max(8);
        let y = bar_h + 8;
        self.geometry = [x, y, VOLUME_POPUP_WIDTH, h];
    }

    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        if self.visible {
            self.hide();
        } else {
            self.refresh_from_system();
            self.reposition(output_w, bar_h);
            self.visible = true;
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.dragging_slider = false;
        self.dragging_app_id = None;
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
        [gx + 14, gy + 94, 42, 26]
    }

    pub fn vol_up_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 62, gy + 94, 42, 26]
    }

    pub fn mute_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 110, gy + 94, 90, 26]
    }

    pub fn mic_mute_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + 206, gy + 94, gw - 220, 26]
    }

    pub fn sinks_section_y(&self) -> i32 {
        self.geometry[1] + VOLUME_POPUP_BASE_HEIGHT
    }

    pub fn sink_rect(&self, idx: usize) -> [i32; 4] {
        let [gx, _, gw, _] = self.geometry;
        let y = self.sinks_section_y() + 20 + idx as i32 * 24;
        [gx + 14, y, gw - 28, 20]
    }

    pub fn apps_section_y(&self) -> i32 {
        let mut y = self.sinks_section_y();
        let sink_count = self.sinks.len().min(MAX_VISIBLE_SINKS);
        if sink_count > 0 {
            y += 22 + sink_count as i32 * 24 + 6;
        }
        y
    }

    pub fn app_row_y(&self, idx: usize) -> i32 {
        self.apps_section_y() + 20 + idx as i32 * 38
    }

    pub fn app_slider_rect(&self, idx: usize) -> [i32; 4] {
        let [gx, _, gw, _] = self.geometry;
        let y = self.app_row_y(idx) + 17;
        [gx + 14, y, gw - 74, 14]
    }

    pub fn app_mute_rect(&self, idx: usize) -> [i32; 4] {
        let [gx, _, gw, _] = self.geometry;
        let y = self.app_row_y(idx) + 14;
        [gx + gw - 52, y, 38, 18]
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
        for idx in 0..self.sinks.len().min(MAX_VISIBLE_SINKS) {
            if point_in(x, y, self.sink_rect(idx)) {
                return Some(VolumeHit::SelectSink(idx));
            }
        }
        for (idx, app) in self.apps.iter().take(MAX_VISIBLE_APPS).enumerate() {
            if point_in(x, y, self.app_mute_rect(idx)) {
                return Some(VolumeHit::AppMute(app.id));
            }
            let asr = self.app_slider_rect(idx);
            if x >= (asr[0] - 4) as f64
                && x <= (asr[0] + asr[2] + 4) as f64
                && y >= (asr[1] - 4) as f64
                && y <= (asr[1] + asr[3] + 4) as f64
            {
                let ratio = ((x - asr[0] as f64) / asr[2].max(1) as f64).clamp(0.0, 1.0);
                let pct = (ratio * 100.0).round() as u32;
                return Some(VolumeHit::AppSlider(app.id, pct));
            }
        }
        Some(VolumeHit::Panel)
    }

    pub fn slider_pct_at_x(&self, x: f64) -> u32 {
        let sr = self.slider_rect();
        let ratio = ((x - sr[0] as f64) / sr[2].max(1) as f64).clamp(0.0, 1.0);
        (ratio * 100.0).round() as u32
    }

    pub fn app_slider_pct_at_x(&self, id: u32, x: f64) -> Option<u32> {
        let idx = self
            .apps
            .iter()
            .take(MAX_VISIBLE_APPS)
            .position(|a| a.id == id)?;
        let sr = self.app_slider_rect(idx);
        let ratio = ((x - sr[0] as f64) / sr[2].max(1) as f64).clamp(0.0, 1.0);
        Some((ratio * 100.0).round() as u32)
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
        self.sinks = read_pactl_sinks();
        self.apps = read_pactl_sink_inputs();
    }

    pub fn set_volume(&mut self, pct: u32) {
        let clamped = pct.min(100);
        self.volume_pct = clamped;
        let mut cmd = Command::new("wpctl");
        cmd.args(["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{clamped}%")]);
        super::spawn_command_bg(cmd);
    }

    pub fn step_volume(&mut self, delta: i32) {
        let next = (self.volume_pct as i32 + delta).clamp(0, 100) as u32;
        self.set_volume(next);
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        let mut cmd = Command::new("wpctl");
        cmd.args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
        super::spawn_command_bg(cmd);
    }

    pub fn toggle_mic_mute(&mut self) {
        self.mic_muted = !self.mic_muted;
        let mut cmd = Command::new("wpctl");
        cmd.args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"]);
        super::spawn_command_bg(cmd);
    }

    pub fn select_sink(&mut self, idx: usize) {
        let Some(sink) = self.sinks.get(idx).cloned() else {
            return;
        };
        for (i, s) in self.sinks.iter_mut().enumerate() {
            s.is_default = i == idx;
        }
        let mut cmd = Command::new("pactl");
        cmd.args(["set-default-sink", &sink.name]);
        super::spawn_command_bg(cmd);
    }

    pub fn set_app_volume(&mut self, id: u32, pct: u32) {
        let clamped = pct.min(100);
        if let Some(app) = self.apps.iter_mut().find(|a| a.id == id) {
            app.volume_pct = clamped;
        }
        let mut cmd = Command::new("pactl");
        cmd.args(["set-sink-input-volume", &id.to_string(), &format!("{clamped}%")]);
        super::spawn_command_bg(cmd);
    }

    pub fn toggle_app_mute(&mut self, id: u32) {
        if let Some(app) = self.apps.iter_mut().find(|a| a.id == id) {
            app.muted = !app.muted;
        }
        let mut cmd = Command::new("pactl");
        cmd.args(["set-sink-input-mute", &id.to_string(), "toggle"]);
        super::spawn_command_bg(cmd);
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

fn read_default_sink_name() -> Option<String> {
    let out = Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn parse_volume_pct_from_json(vol_obj: Option<&serde_json::Value>) -> u32 {
    let Some(obj) = vol_obj.and_then(|v| v.as_object()) else {
        return 100;
    };
    let mut sum = 0u32;
    let mut count = 0u32;
    for ch in obj.values() {
        if let Some(pct_str) = ch.get("value_percent").and_then(|v| v.as_str()) {
            if let Ok(pct) = pct_str.trim().trim_end_matches('%').parse::<u32>() {
                sum += pct;
                count += 1;
            }
        }
    }
    if count > 0 {
        (sum / count).min(150)
    } else {
        100
    }
}

fn read_pactl_sinks() -> Vec<AudioSink> {
    let default_name = read_default_sink_name();
    let Ok(out) = Command::new("pactl")
        .args(["-f", "json", "list", "sinks"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_string();
            let desc = item
                .get("description")
                .and_then(|d| d.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&name)
                .to_string();
            let is_default = default_name.as_deref() == Some(name.as_str());
            Some(AudioSink {
                name,
                description: desc,
                is_default,
            })
        })
        .collect()
}

fn read_pactl_sink_inputs() -> Vec<AudioAppStream> {
    let Ok(out) = Command::new("pactl")
        .args(["-f", "json", "list", "sink-inputs"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item.get("index")?.as_u64()? as u32;
            let props = item.get("properties");
            let name = props
                .and_then(|p| {
                    p.get("application.name")
                        .or_else(|| p.get("node.name"))
                        .or_else(|| p.get("media.name"))
                })
                .and_then(|v| v.as_str())
                .unwrap_or("App")
                .to_string();
            let muted = item
                .get("mute")
                .and_then(|m| m.as_bool())
                .unwrap_or(false);
            let volume_pct = parse_volume_pct_from_json(item.get("volume"));
            Some(AudioAppStream {
                id,
                name,
                volume_pct: volume_pct.min(100),
                muted,
            })
        })
        .collect()
}
