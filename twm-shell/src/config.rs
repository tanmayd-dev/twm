//! Configuration constants and runtime config loader for twm-shell.
//!
//! Runtime configuration is loaded from:
//! 1. `$TWM_CONFIG` (if set)
//! 2. `$XDG_CONFIG_HOME/twm/config`
//! 3. `$HOME/.config/twm/config`
//!
//! Missing files silently fall back to the built-in defaults. Reloading via
//! `SIGUSR1` / `twmctl reload` re-reads the runtime configuration.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Modifier key
// ---------------------------------------------------------------------------

/// XKB modifier mask used as the primary WM modifier key (Super/Logo).
pub const MOD_KEY: &str = "Super";

// ---------------------------------------------------------------------------
// Colours (ARGB hex strings, used by the renderer)
// ---------------------------------------------------------------------------

/// Normal window border colour (Unokai muted olive-gray `#49483e`)
pub const COLOR_BORDER_NORMAL: u32 = 0xff_49_48_3e;
/// Focused window border colour (Unokai cyan `#66d9ef`)
pub const COLOR_BORDER_FOCUSED: u32 = 0xff_66_d9_ef;
/// Bar background colour (Unokai background `#282923`)
pub const COLOR_BAR_BG: u32 = 0xff_28_29_23;
/// Bar foreground (text) colour (Unokai foreground `#f8f8f2`)
pub const COLOR_BAR_FG: u32 = 0xff_f8_f8_f2;
/// Low-battery perimeter border colour (Unokai pink/red `#f92672`)
pub const COLOR_BATTERY_ALERT: u32 = 0xff_f9_26_72;

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Window border width in pixels
pub const BORDER_WIDTH: u32 = 2;
/// Status bar height in pixels
pub const BAR_HEIGHT: u32 = 24;
/// Battery alert perimeter border thickness in pixels
pub const BATTERY_ALERT_THICKNESS: u32 = 2;

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// Default master area factor (0.0 – 1.0); 0.55 ≈ 55 % of screen width.
pub const MASTER_FACTOR: f32 = 0.55;
/// Default number of master windows in the tiling layout.
pub const MASTER_COUNT: u32 = 1;

// ---------------------------------------------------------------------------
// Tags (workspaces)
// ---------------------------------------------------------------------------

/// Number of tags (workspaces). Tags are numbered 1..=NUM_TAGS.
pub const NUM_TAGS: usize = 9;

/// Human-readable tag names (index 0 → tag 1).
pub const TAG_NAMES: [&str; NUM_TAGS] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9",
];

// ---------------------------------------------------------------------------
// IPC
// ---------------------------------------------------------------------------

/// Fallback IPC socket path when $XDG_RUNTIME_DIR is unset.
pub const IPC_SOCKET_FALLBACK: &str = "/tmp/twm-ipc.sock";

// ---------------------------------------------------------------------------
// Power / Game Mode
// ---------------------------------------------------------------------------

/// Battery level (%) below which the perimeter alert is shown.
pub const BATTERY_ALERT_THRESHOLD: u32 = 15;
/// Game-mode activation debounce period in seconds.
pub const GAME_MODE_DEBOUNCE_SECS: u64 = 3;

// ---------------------------------------------------------------------------
// Hot Reload
// ---------------------------------------------------------------------------

/// Signal used to request a hot-reload (SIGUSR1 = 10).
pub const HOT_RELOAD_SIGNAL: i32 = nix::libc::SIGUSR1;

// ---------------------------------------------------------------------------
// Runtime Configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowRule {
    pub matcher: String,
    pub floating: Option<bool>,
    pub fullscreen: Option<bool>,
    pub tag: Option<u32>,
    #[serde(default)]
    pub swallow: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomBind {
    pub mods: u8,
    pub key: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfig {
    pub gaps_inner: i32,
    pub gaps_outer: i32,
    pub border_width: u32,
    pub smart_borders: bool,
    pub border_focused: [f32; 4],
    pub border_normal: [f32; 4],
    pub bar_height: u32,
    pub bar_visible: bool,
    pub mfact: f32,
    pub nmaster: u32,
    pub default_layout: String,
    pub animation_ms: u64,
    pub repeat_delay: i32,
    pub repeat_rate: i32,
    pub focus_follows_mouse: bool,
    pub natural_scroll: bool,
    pub tap_to_click: bool,
    pub accel_profile: String,
    pub pointer_speed: f64,
    pub window_rules: Vec<WindowRule>,
    pub custom_binds: Vec<CustomBind>,
    pub autostart: Vec<String>,
    pub plugins: Vec<String>,
    #[serde(default = "default_true")]
    pub swallow_enable: bool,
    #[serde(default = "default_swallow_terminals")]
    pub swallow_terminals: Vec<String>,
    #[serde(default)]
    pub swallow_exclude: Vec<String>,
}

fn default_true() -> bool {
    true
}

fn default_swallow_terminals() -> Vec<String> {
    vec![
        "foot".into(),
        "footclient".into(),
        "kitty".into(),
        "alacritty".into(),
        "wezterm".into(),
        "org.wezfurlong.wezterm".into(),
        "ghostty".into(),
        "com.mitchellh.ghostty".into(),
        "st".into(),
        "st-256color".into(),
    ]
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            gaps_inner: 0,
            gaps_outer: 0,
            border_width: BORDER_WIDTH,
            smart_borders: false,
            border_focused: [0.40, 0.85, 0.94, 1.0],
            border_normal: [0.29, 0.28, 0.24, 1.0],
            bar_height: BAR_HEIGHT,
            bar_visible: true,
            mfact: MASTER_FACTOR,
            nmaster: MASTER_COUNT,
            default_layout: "tile".to_string(),
            animation_ms: 110,
            repeat_delay: 300,
            repeat_rate: 40,
            focus_follows_mouse: true,
            natural_scroll: true,
            tap_to_click: true,
            accel_profile: "adaptive".to_string(),
            pointer_speed: 0.0,
            window_rules: Vec::new(),
            custom_binds: Vec::new(),
            autostart: Vec::new(),
            plugins: Vec::new(),
            swallow_enable: true,
            swallow_terminals: default_swallow_terminals(),
            swallow_exclude: Vec::new(),
        }
    }
}

pub fn config_file_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("TWM_CONFIG") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg).join("twm/config");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let p = PathBuf::from(home).join(".config/twm/config");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn parse_hex_color(s: &str) -> Option<[f32; 4]> {
    let hex = s.trim().trim_start_matches('#').trim_start_matches("0x");
    match hex.len() {
        6 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            Some([
                ((v >> 16) & 0xff) as f32 / 255.0,
                ((v >> 8) & 0xff) as f32 / 255.0,
                (v & 0xff) as f32 / 255.0,
                1.0,
            ])
        }
        8 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            Some([
                ((v >> 16) & 0xff) as f32 / 255.0,
                ((v >> 8) & 0xff) as f32 / 255.0,
                (v & 0xff) as f32 / 255.0,
                ((v >> 24) & 0xff) as f32 / 255.0,
            ])
        }
        _ => None,
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_mods(s: &str) -> (u8, String) {
    let mut mods = 0u8;
    let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let Some((key, rest)) = parts.split_last() else {
        return (0, String::new());
    };
    for m in rest {
        match m.to_ascii_lowercase().as_str() {
            "super" | "logo" | "mod4" => mods |= 1,
            "ctrl" | "control" => mods |= 2,
            "shift" => mods |= 4,
            "alt" | "mod1" => mods |= 8,
            _ => {}
        }
    }
    (mods, key.to_ascii_lowercase())
}

impl RuntimeConfig {
    /// Discover executable plugin scripts/binaries under `$XDG_CONFIG_HOME/twm/plugins`
    /// or `$HOME/.config/twm/plugins`, combined with explicit `plugin = ...` entries.
    pub fn plugin_commands(&self) -> Vec<String> {
        let mut out = self.plugins.clone();
        let dir = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|x| PathBuf::from(x).join("twm/plugins"))
            .or_else(|| std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".config/twm/plugins")));
        if let Some(dir) = dir {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                let mut paths: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file())
                    .collect();
                paths.sort();
                for p in paths {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(meta) = p.metadata() {
                        if (meta.permissions().mode() & 0o111) != 0 {
                            out.push(p.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
        out
    }

    pub fn load() -> Self {
        let started = std::time::Instant::now();
        let Some(path) = config_file_path() else {
            return Self::default();
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                crate::telemetry::record_error(
                    "config_error",
                    &format!("Failed to read {}: {e}", path.display()),
                );
                return Self::default();
            }
        };
        let cfg = Self::parse(&contents);
        crate::telemetry::record_latency_us(
            "config.load",
            started.elapsed().as_micros().min(u64::MAX as u128) as u64,
        );
        cfg
    }

    pub fn parse(contents: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in contents.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "gaps_inner" | "inner_gaps" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.gaps_inner = n.clamp(0, 64);
                    }
                }
                "gaps_outer" | "outer_gaps" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.gaps_outer = n.clamp(0, 128);
                    }
                }
                "border_width" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.border_width = n.min(16);
                    }
                }
                "smart_borders" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.smart_borders = b;
                    }
                }
                "border_focused" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.border_focused = c;
                    }
                }
                "border_normal" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.border_normal = c;
                    }
                }
                "bar_height" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.bar_height = n.clamp(16, 64);
                    }
                }
                "bar_visible" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.bar_visible = b;
                    }
                }
                "mfact" => {
                    if let Ok(f) = val.parse::<f32>() {
                        cfg.mfact = f.clamp(0.1, 0.9);
                    }
                }
                "nmaster" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.nmaster = n.clamp(1, 8);
                    }
                }
                "default_layout" | "layout" => {
                    cfg.default_layout = val.to_ascii_lowercase();
                }
                "animation_ms" => {
                    if let Ok(n) = val.parse::<u64>() {
                        cfg.animation_ms = n.min(1000);
                    }
                }
                "repeat_delay" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.repeat_delay = n.clamp(100, 2000);
                    }
                }
                "repeat_rate" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.repeat_rate = n.clamp(5, 120);
                    }
                }
                "focus_follows_mouse" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.focus_follows_mouse = b;
                    }
                }
                "natural_scroll" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.natural_scroll = b;
                    }
                }
                "tap_to_click" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.tap_to_click = b;
                    }
                }
                "accel_profile" => {
                    let lower = val.to_ascii_lowercase();
                    if lower == "flat" || lower == "adaptive" {
                        cfg.accel_profile = lower;
                    }
                }
                "pointer_speed" => {
                    if let Ok(f) = val.parse::<f64>() {
                        cfg.pointer_speed = f.clamp(-1.0, 1.0);
                    }
                }
                "exec" | "exec_once" => {
                    if !val.is_empty() {
                        cfg.autostart.push(val.to_string());
                    }
                }
                "plugin" => {
                    if !val.is_empty() {
                        cfg.plugins.push(val.to_string());
                    }
                }
                "bind" => {
                    if let Some((combo, cmd)) = val.split_once(',') {
                        let (mods, bind_key) = parse_mods(combo);
                        if !bind_key.is_empty() && !cmd.trim().is_empty() {
                            cfg.custom_binds.push(CustomBind {
                                mods,
                                key: bind_key,
                                command: cmd.trim().to_string(),
                            });
                        }
                    }
                }
                "swallow" | "swallow_enable" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.swallow_enable = b;
                    }
                }
                "swallow_terminals" => {
                    let terms: Vec<String> = val
                        .split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !terms.is_empty() {
                        cfg.swallow_terminals = terms;
                    }
                }
                "swallow_exclude" => {
                    let excl: Vec<String> = val
                        .split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect();
                    cfg.swallow_exclude = excl;
                }
                "windowrule" => {
                    if let Some((rule_kind, matcher)) = val.split_once(',') {
                        let matcher = matcher.trim().to_string();
                        if !matcher.is_empty() {
                            let rk = rule_kind.trim().to_ascii_lowercase();
                            let mut rule = WindowRule {
                                matcher,
                                floating: None,
                                fullscreen: None,
                                tag: None,
                                swallow: None,
                            };
                            match rk.as_str() {
                                "float" | "floating" => rule.floating = Some(true),
                                "tile" | "tiled" => rule.floating = Some(false),
                                "fullscreen" => rule.fullscreen = Some(true),
                                "swallow" => rule.swallow = Some(true),
                                "noswallow" | "no_swallow" => rule.swallow = Some(false),
                                _ if rk.starts_with("tag:") => {
                                    if let Ok(t) = rk[4..].trim().parse::<u32>() {
                                        if (1..=9).contains(&t) {
                                            rule.tag = Some(t);
                                        }
                                    }
                                }
                                _ => {}
                            }
                            cfg.window_rules.push(rule);
                        }
                    }
                }
                _ => {}
            }
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_config_parses_options_binds_and_rules() {
        let cfg = RuntimeConfig::parse(
            r#"
            # Comment
            gaps_inner = 8
            gaps_outer = 12
            smart_borders = true
            animation_ms = 90
            repeat_delay = 250
            repeat_rate = 50
            accel_profile = flat
            bind = Super+Alt+t, foot
            windowrule = float, pavucontrol
            windowrule = tag:3, zen-browser
            "#,
        );
        assert_eq!(cfg.gaps_inner, 8);
        assert_eq!(cfg.gaps_outer, 12);
        assert!(cfg.smart_borders);
        assert_eq!(cfg.animation_ms, 90);
        assert_eq!(cfg.repeat_delay, 250);
        assert_eq!(cfg.repeat_rate, 50);
        assert_eq!(cfg.accel_profile, "flat");
        assert_eq!(cfg.custom_binds.len(), 1);
        assert_eq!(cfg.custom_binds[0].mods, 1 | 8);
        assert_eq!(cfg.custom_binds[0].key, "t");
        assert_eq!(cfg.window_rules.len(), 2);
        assert_eq!(cfg.window_rules[0].floating, Some(true));
        assert_eq!(cfg.window_rules[1].tag, Some(3));
    }
}
