//! Compile-time configuration constants for twm-shell.
//!
//! Changing anything here and rebuilding causes a new `.so` to be produced,
//! which can be live-swapped via the hot-reload mechanism.

// ---------------------------------------------------------------------------
// Modifier key
// ---------------------------------------------------------------------------

/// XKB modifier mask used as the primary WM modifier key (Super/Logo).
pub const MOD_KEY: &str = "Super";

// ---------------------------------------------------------------------------
// Colours (ARGB hex strings, used by the renderer)
// ---------------------------------------------------------------------------

/// Normal window border colour
pub const COLOR_BORDER_NORMAL: u32 = 0xff_44_44_55;
/// Focused window border colour
pub const COLOR_BORDER_FOCUSED: u32 = 0xff_88_aa_ff;
/// Bar background colour
pub const COLOR_BAR_BG: u32 = 0xff_1e_1e_2e;
/// Bar foreground (text) colour
pub const COLOR_BAR_FG: u32 = 0xff_cd_d6_f4;
/// Low-battery perimeter border colour
pub const COLOR_BATTERY_ALERT: u32 = 0xff_ff_20_20;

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
