//! Compile-time configuration constants for `twm-shell`.
//!
//! All compositor configuration is read-only at compile time (dwm-style).
//! To change any setting, edit this file (or `input/keyboard.rs`, `ui/*.rs`)
//! and rebuild.

// ---------------------------------------------------------------------------
// Modifier key
// ---------------------------------------------------------------------------

/// XKB modifier mask used as the primary WM modifier key (Super/Logo).
pub const MOD_KEY: &str = "Super";

// ---------------------------------------------------------------------------
// Colours (ARGB u32 & RGBA f32, used by the renderer)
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

/// Convert a `0xAARRGGBB` colour constant into `[r, g, b, a]` floats at compile time.
pub const fn argb_to_rgba_f32(argb: u32) -> [f32; 4] {
    [
        ((argb >> 16) & 0xff) as f32 / 255.0,
        ((argb >> 8) & 0xff) as f32 / 255.0,
        (argb & 0xff) as f32 / 255.0,
        ((argb >> 24) & 0xff) as f32 / 255.0,
    ]
}

/// Focused window border colour in `[r, g, b, a]` format.
pub const BORDER_FOCUSED_RGBA: [f32; 4] = argb_to_rgba_f32(COLOR_BORDER_FOCUSED);
/// Normal window border colour in `[r, g, b, a]` format.
pub const BORDER_NORMAL_RGBA: [f32; 4] = argb_to_rgba_f32(COLOR_BORDER_NORMAL);

// ---------------------------------------------------------------------------
// Geometry & Appearance
// ---------------------------------------------------------------------------

/// Window border width in pixels.
pub const BORDER_WIDTH: u32 = 2;
/// Hide window borders when only a single tiled window is visible or in monocle layout.
pub const SMART_BORDERS: bool = false;
/// Inner gap between tiled windows in pixels.
pub const GAPS_INNER: i32 = 0;
/// Outer gap between tiled windows and screen edges in pixels.
pub const GAPS_OUTER: i32 = 0;
/// Status bar height in pixels.
pub const BAR_HEIGHT: u32 = 24;
/// Initial status bar visibility.
pub const BAR_VISIBLE: bool = true;
/// Battery alert perimeter border thickness in pixels.
pub const BATTERY_ALERT_THICKNESS: u32 = 2;
/// Geometry / UI animation duration in milliseconds (`0` disables animations).
pub const ANIMATION_MS: u64 = 110;

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// Default layout name (`"tile"`, `"monocle"`, `"float"`, `"grid"`, `"dwindle"`).
pub const DEFAULT_LAYOUT: &str = "tile";
/// Default master area factor (0.0 – 1.0); 0.55 ≈ 55 % of screen width.
pub const MASTER_FACTOR: f32 = 0.55;
/// Default number of master windows in the tiling layout.
pub const MASTER_COUNT: u32 = 1;

// ---------------------------------------------------------------------------
// Input & Pointer
// ---------------------------------------------------------------------------

/// Keyboard repeat delay in milliseconds.
pub const REPEAT_DELAY: i32 = 300;
/// Keyboard repeat rate in characters per second.
pub const REPEAT_RATE: i32 = 40;
/// Move keyboard focus when the pointer enters a window.
pub const FOCUS_FOLLOWS_MOUSE: bool = true;
/// Enable natural (reverse) scrolling on touchpads/mice that support it.
pub const NATURAL_SCROLL: bool = true;
/// Minimum horizontal 3-finger swipe distance (logical units) to switch workspace.
pub const SWIPE_WORKSPACE_THRESHOLD: f64 = 45.0;
/// Enable tap-to-click on touchpads.
pub const TAP_TO_CLICK: bool = true;
/// Pointer acceleration profile (`"adaptive"` or `"flat"`).
pub const ACCEL_PROFILE: &str = "adaptive";
/// Pointer acceleration speed in `[-1.0, 1.0]`.
pub const POINTER_SPEED: f64 = 0.0;

// ---------------------------------------------------------------------------
// Window Swallowing
// ---------------------------------------------------------------------------

/// Enable process-tree terminal window swallowing.
pub const SWALLOW_ENABLE: bool = true;
/// Terminal `app_id`s eligible to be swallowed by child GUI windows.
pub const SWALLOW_TERMINALS: &[&str] = &[
    "foot",
    "footclient",
    "kitty",
    "alacritty",
    "wezterm",
    "org.wezfurlong.wezterm",
    "ghostty",
    "com.mitchellh.ghostty",
    "st",
    "st-256color",
];
/// `app_id` or title substrings excluded from swallowing.
pub const SWALLOW_EXCLUDE: &[&str] = &[];

// ---------------------------------------------------------------------------
// Window Rules, Custom Keybindings & Autostart
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRule {
    pub matcher: &'static str,
    pub floating: Option<bool>,
    pub fullscreen: Option<bool>,
    pub tag: Option<u32>,
    pub swallow: Option<bool>,
}

/// Compile-time window rules matched against `app_id` or `title` substrings.
/// Tags 1-5 are free workspaces; Tags 6-9 are dedicated auto-hide app tags:
/// 6 = Chat/Messaging, 7 = Media/Video/Audio, 8 = Browser, 9 = Games.
pub const WINDOW_RULES: &[WindowRule] = &[
    // Tag 6: Chat / Messaging
    WindowRule { matcher: "discord", floating: None, fullscreen: None, tag: Some(6), swallow: None },
    WindowRule { matcher: "vesktop", floating: None, fullscreen: None, tag: Some(6), swallow: None },
    WindowRule { matcher: "slack", floating: None, fullscreen: None, tag: Some(6), swallow: None },
    WindowRule { matcher: "telegram", floating: None, fullscreen: None, tag: Some(6), swallow: None },
    WindowRule { matcher: "element", floating: None, fullscreen: None, tag: Some(6), swallow: None },
    WindowRule { matcher: "signal", floating: None, fullscreen: None, tag: Some(6), swallow: None },
    // Tag 7: Media / Audio / Recording
    WindowRule { matcher: "spotify", floating: None, fullscreen: None, tag: Some(7), swallow: None },
    WindowRule { matcher: "vlc", floating: None, fullscreen: None, tag: Some(7), swallow: None },
    WindowRule { matcher: "mpv", floating: None, fullscreen: None, tag: Some(7), swallow: None },
    WindowRule { matcher: "obs", floating: None, fullscreen: None, tag: Some(7), swallow: None },
    // Tag 8: Web Browsers
    WindowRule { matcher: "firefox", floating: None, fullscreen: None, tag: Some(8), swallow: None },
    WindowRule { matcher: "zen", floating: None, fullscreen: None, tag: Some(8), swallow: None },
    WindowRule { matcher: "chromium", floating: None, fullscreen: None, tag: Some(8), swallow: None },
    WindowRule { matcher: "google-chrome", floating: None, fullscreen: None, tag: Some(8), swallow: None },
    WindowRule { matcher: "brave", floating: None, fullscreen: None, tag: Some(8), swallow: None },
    // Tag 9: Games
    WindowRule { matcher: "steam", floating: None, fullscreen: None, tag: Some(9), swallow: None },
    WindowRule { matcher: "lutris", floating: None, fullscreen: None, tag: Some(9), swallow: None },
    WindowRule { matcher: "heroic", floating: None, fullscreen: None, tag: Some(9), swallow: None },
    WindowRule { matcher: "gamescope", floating: None, fullscreen: Some(true), tag: Some(9), swallow: None },
    WindowRule { matcher: "pineconemc", floating: None, fullscreen: None, tag: Some(9), swallow: None },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomBind {
    pub mods: u8,
    pub key: &'static str,
    pub command: &'static str,
}

/// Compile-time extra keybindings (`mods`: 1=Super, 2=Ctrl, 4=Shift, 8=Alt).
pub const CUSTOM_BINDS: &[CustomBind] = &[];

/// Commands spawned once when the Wayland compositor starts (non-headless).
pub const AUTOSTART_COMMANDS: &[&str] = &[];

// ---------------------------------------------------------------------------
// Tags (workspaces)
// ---------------------------------------------------------------------------

/// Number of tags (workspaces). Tags are numbered 1..=NUM_TAGS.
pub const NUM_TAGS: usize = 9;

/// Number of free (always-visible) tags (`1..=FREE_TAGS`). Tags `6..=9` are
/// dedicated auto-hide tags only shown in the bar when occupied or active.
pub const FREE_TAGS: u32 = 5;

/// Human-readable tag names (index 0 → tag 1).
pub const TAG_NAMES: [&str; NUM_TAGS] = [
    "1", "2", "3", "4", "5", "6M", "7V", "8W", "9G",
];

/// Descriptive labels for the Tag Grid Switcher (index 0 → tag 1).
pub const TAG_GRID_LABELS: [&str; NUM_TAGS] = [
    "1", "2", "3", "4", "5", "6 Chat", "7 Media", "8 Web", "9 Games",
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
// Idle Policy & Night Light
// ---------------------------------------------------------------------------

/// Seconds of inactivity before dimming backlight (`0` disables).
pub const IDLE_DIM_SECS: u64 = 180;
/// Seconds of inactivity before powering off display via DPMS (`0` disables).
pub const IDLE_DPMS_SECS: u64 = 300;
/// Seconds of inactivity before engaging the native lockscreen (`0` disables).
pub const IDLE_LOCK_SECS: u64 = 300;
/// Seconds of inactivity before suspending (`0` disables).
pub const IDLE_SUSPEND_SECS: u64 = 900;
/// Default Night Light color temperature in Kelvin (`2500..=6500`).
pub const NIGHT_LIGHT_KELVIN: u32 = 4000;
