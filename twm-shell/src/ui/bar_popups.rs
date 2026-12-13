//! Built-in Unokai-themed bar popups: brightness, battery/power-profile, and clock/calendar.

use serde::{Deserialize, Serialize};
use std::process::Command;

pub const BRIGHTNESS_POPUP_WIDTH: i32 = 288;
pub const BRIGHTNESS_POPUP_HEIGHT: i32 = 136;

pub const BATTERY_POPUP_WIDTH: i32 = 288;
pub const BATTERY_POPUP_HEIGHT: i32 = 178;

pub const CLOCK_POPUP_WIDTH: i32 = 280;
pub const CLOCK_POPUP_HEIGHT: i32 = 252;

fn point_in(x: f64, y: f64, r: [i32; 4]) -> bool {
    x >= r[0] as f64 && x < (r[0] + r[2]) as f64 && y >= r[1] as f64 && y < (r[1] + r[3]) as f64
}

// ---------------------------------------------------------------------------
// Brightness Popup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrightnessHit {
    Slider(u32),
    Preset(u32),
    StepDown,
    StepUp,
    Panel,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BrightnessPopupState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub brightness_pct: u32,
    pub device_name: String,
    #[serde(skip)]
    pub dragging_slider: bool,
}

impl BrightnessPopupState {
    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let x = (output_w - BRIGHTNESS_POPUP_WIDTH - 12).max(8);
        let y = bar_h + 8;
        self.geometry = [x, y, BRIGHTNESS_POPUP_WIDTH, BRIGHTNESS_POPUP_HEIGHT];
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
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.visible && point_in(x, y, self.geometry)
    }

    pub fn slider_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + 14, gy + 54, gw - 28, 16]
    }

    pub fn step_down_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 14, gy + 94, 38, 26]
    }

    pub fn step_up_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 56, gy + 94, 38, 26]
    }

    pub fn preset_rects(&self) -> [(u32, [i32; 4]); 4] {
        let [gx, gy, _, _] = self.geometry;
        [
            (15, [gx + 102, gy + 94, 40, 26]),
            (40, [gx + 146, gy + 94, 40, 26]),
            (70, [gx + 190, gy + 94, 40, 26]),
            (100, [gx + 234, gy + 94, 40, 26]),
        ]
    }

    pub fn slider_pct_at_x(&self, x: f64) -> u32 {
        let sr = self.slider_rect();
        let ratio = ((x - sr[0] as f64) / sr[2].max(1) as f64).clamp(0.0, 1.0);
        (ratio * 100.0).round().max(1.0) as u32
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<BrightnessHit> {
        if !self.contains(x, y) {
            return None;
        }
        let sr = self.slider_rect();
        if x >= (sr[0] - 4) as f64
            && x <= (sr[0] + sr[2] + 4) as f64
            && y >= (sr[1] - 4) as f64
            && y <= (sr[1] + sr[3] + 4) as f64
        {
            return Some(BrightnessHit::Slider(self.slider_pct_at_x(x)));
        }
        if point_in(x, y, self.step_down_rect()) {
            return Some(BrightnessHit::StepDown);
        }
        if point_in(x, y, self.step_up_rect()) {
            return Some(BrightnessHit::StepUp);
        }
        for (pct, r) in self.preset_rects() {
            if point_in(x, y, r) {
                return Some(BrightnessHit::Preset(pct));
            }
        }
        Some(BrightnessHit::Panel)
    }

    pub fn refresh_from_system(&mut self) {
        if let Ok(entries) = std::fs::read_dir("/sys/class/backlight") {
            for entry in entries.flatten() {
                let p = entry.path();
                if let (Ok(cur), Ok(max)) = (
                    std::fs::read_to_string(p.join("brightness")),
                    std::fs::read_to_string(p.join("max_brightness")),
                ) {
                    if let (Ok(c), Ok(m)) = (cur.trim().parse::<u64>(), max.trim().parse::<u64>()) {
                        if m > 0 {
                            self.brightness_pct =
                                ((c.saturating_mul(100) + m / 2) / m).min(100) as u32;
                            self.device_name = entry.file_name().to_string_lossy().into_owned();
                            return;
                        }
                    }
                }
            }
        }
        if self.device_name.is_empty() {
            self.device_name = "backlight".to_string();
        }
    }

    pub fn set_brightness(&mut self, pct: u32) {
        let clamped = pct.clamp(1, 100);
        self.brightness_pct = clamped;
        let _ = Command::new("brightnessctl")
            .args(["set", &format!("{clamped}%")])
            .status();
    }

    pub fn step_brightness(&mut self, delta: i32) {
        let next = (self.brightness_pct as i32 + delta).clamp(1, 100) as u32;
        self.set_brightness(next);
    }
}

// ---------------------------------------------------------------------------
// Battery & Power Profile Popup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryHit {
    Profile(usize),
    Panel,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BatteryPopupState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub percent: u32,
    pub charging: bool,
    pub active_profile: String,
    pub has_native_performance: bool,
}

pub const POWER_PROFILES: [(&str, &str, &str); 3] = [
    ("power-saver", "POWER SAVER", "Max battery life"),
    ("balanced", "BALANCED", "Adaptive performance"),
    ("performance", "PERFORMANCE", "Max CPU boost"),
];

impl BatteryPopupState {
    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let x = (output_w - BATTERY_POPUP_WIDTH - 12).max(8);
        let y = bar_h + 8;
        self.geometry = [x, y, BATTERY_POPUP_WIDTH, BATTERY_POPUP_HEIGHT];
    }

    pub fn toggle(&mut self, output_w: i32, bar_h: i32, percent: u32, charging: bool) {
        if self.visible {
            self.hide();
        } else {
            self.percent = percent;
            self.charging = charging;
            self.refresh_from_system();
            self.reposition(output_w, bar_h);
            self.visible = true;
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.visible && point_in(x, y, self.geometry)
    }

    pub fn profile_rect(&self, idx: usize) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + 14, gy + 54 + idx as i32 * 38, gw - 28, 32]
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<BatteryHit> {
        if !self.contains(x, y) {
            return None;
        }
        for idx in 0..POWER_PROFILES.len() {
            if point_in(x, y, self.profile_rect(idx)) {
                return Some(BatteryHit::Profile(idx));
            }
        }
        Some(BatteryHit::Panel)
    }

    pub fn refresh_from_system(&mut self) {
        if let Ok(out) = Command::new("powerprofilesctl").arg("list").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                self.has_native_performance = text.contains("performance:");
            }
        }
        if let Ok(out) = Command::new("powerprofilesctl").arg("get").output() {
            if out.status.success() {
                let current = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !current.is_empty() && self.active_profile != "performance" {
                    self.active_profile = current;
                }
            }
        }
        if self.active_profile.is_empty() {
            self.active_profile = "balanced".to_string();
        }
    }

    pub fn select_profile(&mut self, idx: usize) -> Option<String> {
        let (id, _, _) = POWER_PROFILES.get(idx)?;
        self.active_profile = (*id).to_string();

        // Allow a user-provided hook (`~/.local/bin/twm-power-profile` or `~/.config/twm/scripts/twm-power-profile`)
        // to completely replace how power profiles are applied.
        if let Some(home) = std::env::var_os("HOME") {
            let home_p = std::path::PathBuf::from(home);
            for candidate in [
                home_p.join(".config/twm/scripts/twm-power-profile"),
                home_p.join(".local/bin/twm-power-profile"),
            ] {
                if candidate.is_file() {
                    let _ = Command::new(candidate).arg(id).status();
                    return Some(self.active_profile.clone());
                }
            }
        }

        if *id == "performance" && !self.has_native_performance {
            let _ = Command::new("powerprofilesctl")
                .args(["set", "balanced"])
                .status();
            let _ = Command::new("cpupower")
                .args(["frequency-set", "-g", "performance"])
                .status();
        } else {
            let _ = Command::new("powerprofilesctl").args(["set", id]).status();
        }
        Some(self.active_profile.clone())
    }
}

// ---------------------------------------------------------------------------
// Clock & Calendar Popup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockHit {
    PrevMonth,
    NextMonth,
    Today,
    Panel,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ClockPopupState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
    pub wday: u32,
    pub view_year: i32,
    pub view_month: u32,
}

impl ClockPopupState {
    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let x = (output_w - CLOCK_POPUP_WIDTH - 12).max(8);
        let y = bar_h + 8;
        self.geometry = [x, y, CLOCK_POPUP_WIDTH, CLOCK_POPUP_HEIGHT];
    }

    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        if self.visible {
            self.hide();
        } else {
            self.refresh_now(true);
            self.reposition(output_w, bar_h);
            self.visible = true;
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.visible && point_in(x, y, self.geometry)
    }

    pub fn prev_month_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + 14, gy + 72, 24, 20]
    }

    pub fn next_month_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + gw - 38, gy + 72, 24, 20]
    }

    pub fn today_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, gh] = self.geometry;
        [gx + gw - 70, gy + gh - 28, 56, 18]
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<ClockHit> {
        if !self.contains(x, y) {
            return None;
        }
        if point_in(x, y, self.prev_month_rect()) {
            return Some(ClockHit::PrevMonth);
        }
        if point_in(x, y, self.next_month_rect()) {
            return Some(ClockHit::NextMonth);
        }
        if point_in(x, y, self.today_rect()) {
            return Some(ClockHit::Today);
        }
        Some(ClockHit::Panel)
    }

    pub fn step_month(&mut self, delta: i32) {
        let total = self.view_year * 12 + (self.view_month as i32 - 1) + delta;
        self.view_year = total.div_euclid(12);
        self.view_month = (total.rem_euclid(12) + 1) as u32;
    }

    pub fn reset_today(&mut self) {
        self.refresh_now(true);
    }

    pub fn refresh_now(&mut self, reset_view: bool) {
        let mut now: libc::time_t = 0;
        unsafe { libc::time(&mut now) };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&now, &mut tm) };
        self.year = tm.tm_year + 1900;
        self.month = (tm.tm_mon + 1) as u32;
        self.day = tm.tm_mday as u32;
        self.hour = tm.tm_hour as u32;
        self.min = tm.tm_min as u32;
        self.sec = tm.tm_sec as u32;
        self.wday = tm.tm_wday as u32;
        if reset_view || self.view_year == 0 {
            self.view_year = self.year;
            self.view_month = self.month;
        }
    }
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Returns 0=Monday .. 6=Sunday for the 1st of `(year, month)`.
pub fn first_weekday_monday(year: i32, month: u32) -> u32 {
    // Sakamoto's algorithm -> 0=Sunday..6=Saturday
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    let dow_sun = (y + y / 4 - y / 100 + y / 400 + t[(month - 1) as usize] + 1).rem_euclid(7);
    ((dow_sun + 6) % 7) as u32
}
