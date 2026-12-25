//! twm-shell — compositor shell library

pub mod config;
pub mod input;
pub mod ipc;
pub mod power;
pub mod ui;
pub mod wayland;
pub mod wm;

use crate::ipc::observer::ObserverHub;
use crate::ipc::server::IpcServer;
use crate::wayland::WaylandServer;
use anyhow::Context;
use log::{error, info};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

static WL_SOCK_COUNTER: AtomicUsize = AtomicUsize::new(0);

pub fn init_logger(level: log::LevelFilter) {
    let mut builder = env_logger::Builder::new();
    builder.filter_level(level);
    let _ = builder.try_init();
}

// ---------------------------------------------------------------------------
// Core state
// ---------------------------------------------------------------------------

/// The full runtime state of the compositor shell.
///
/// Wrapped in `Arc<Mutex<>>` so the IPC server thread can share it safely.
#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct ShellState {
    /// Active tag bitmask (tags 1-9, bit 0 = tag 1)
    pub active_tags: u32,
    /// Window list
    pub windows: Vec<WindowEntry>,
    /// Focused window id (0 = none)
    pub focused_id: u32,
    /// Current layout name
    pub layout: String,
    /// Current power mode
    pub power_mode: String,
    /// True only while game mode is active; this is a compositor request/state marker.
    #[serde(default)]
    pub direct_scanout: bool,
    /// Candidate app id and timestamp are used to debounce game detection.
    #[serde(default)]
    pub game_candidate: Option<String>,
    #[serde(skip)]
    pub game_candidate_since: Option<std::time::Instant>,
    /// Window ID manually placed into game mode via sysmenu (if any).
    #[serde(default)]
    pub game_window_id: Option<u32>,
    /// Whether game mode automatically fullscreened `game_window_id`.
    #[serde(default)]
    pub game_window_auto_fs: bool,
    /// Tracked non-critical clients are only signaled when explicitly registered.
    #[serde(default)]
    pub background_pids: Vec<i32>,
    #[serde(default)]
    pub paused_pids: Vec<i32>,
    #[serde(default)]
    pub scratchpad: crate::power::scratchpad::ScratchpadState,
    /// IPC socket path used by this shell instance
    pub socket_path: Option<String>,
    /// Wayland display socket name or path
    pub wayland_socket: Option<String>,
    /// Active primary output name
    #[serde(default = "default_output")]
    pub output: String,
    #[serde(default = "default_output_size")]
    pub output_size: [i32; 2],
    /// Compositor status
    #[serde(default = "default_status")]
    pub status: String,
    /// Master factor (0.05 .. 0.95, default 0.55)
    #[serde(default = "default_mfact")]
    pub mfact: f32,
    /// Number of master windows
    #[serde(default = "default_nmaster")]
    pub nmaster: u32,
    /// MRU focus stack (window IDs)
    #[serde(default)]
    pub focus_stack: Vec<u32>,
    /// Status bar state
    #[serde(default)]
    pub bar: crate::ui::bar::BarState,
    /// Empty-workspace dock state
    #[serde(default)]
    pub dock: crate::ui::dock::DockState,
    /// Endless wallpaper Wordle idle game state
    #[serde(default)]
    pub wordle: crate::ui::wordle::WordleState,
    /// Top-center MPRIS Now Playing wallpaper widget
    #[serde(default)]
    pub mpris_card: crate::ui::mpris_card::MprisTrackState,
    /// Bottom-center in-memory Type Sprint wallpaper widget
    #[serde(default)]
    pub type_sprint: crate::ui::type_sprint::TypeSprintState,
    /// Right-side persisted Notes & Sketch card
    #[serde(default)]
    pub scratch_board: crate::ui::scratch_board::ScratchBoardState,
    /// Spotlight HUD state
    #[serde(default)]
    pub spotlight: crate::ui::spotlight::SpotlightState,
    /// Battery & perimeter alert state
    #[serde(default)]
    pub battery: crate::ui::battery::BatteryState,
    /// Gamepad navigation mode ("app" vs "wm")
    #[serde(default = "default_gamepad_mode")]
    pub gamepad_mode: String,
    /// Wacom tablet surface confinement state
    #[serde(default)]
    pub tablet_confined: bool,
    /// Recent on-demand CPU scene-composition durations collected by `twmctl metrics`.
    #[serde(default)]
    pub scene_composition_latencies_us: Vec<u64>,
    #[serde(default)]
    pub input_injection_active: bool,
    /// Radial pie menu overlay state
    #[serde(default)]
    pub radial_menu: crate::ui::radial::RadialMenuState,
    /// Virtual on-screen keyboard overlay state
    #[serde(default)]
    pub osk: crate::ui::osk::OskState,
    /// Native system/power menu overlay state
    #[serde(default)]
    pub sysmenu: crate::ui::sysmenu::SysMenuState,
    /// Native in-memory clipboard history overlay state
    #[serde(default)]
    pub clipboard: crate::ui::clipboard::ClipboardState,
    /// Native screenshot frozen region/window/screen selector state
    #[serde(default)]
    pub screenshot: crate::ui::screenshot::ScreenshotState,
    /// Native Emoji & Unicode Picker overlay state
    #[serde(default)]
    pub emoji: crate::ui::emoji::EmojiPickerState,
    /// Native FileChooser portal overlay state
    #[serde(default)]
    pub file_picker: crate::ui::file_picker::FilePickerState,
    /// Native Screen-Share Target Picker overlay state
    #[serde(default)]
    pub share_picker: crate::ui::share_picker::SharePickerState,
    /// Built-in notification daemon toast stack
    #[serde(default)]
    pub notifications: crate::ui::notifications::NotificationState,
    /// Built-in volume control popup
    #[serde(default)]
    pub volume_popup: crate::ui::volume::VolumePopupState,
    /// Built-in brightness control popup
    #[serde(default)]
    pub brightness_popup: crate::ui::bar_popups::BrightnessPopupState,
    /// Built-in battery & power-profile popup
    #[serde(default)]
    pub battery_popup: crate::ui::bar_popups::BatteryPopupState,
    /// Built-in clock & calendar popup
    #[serde(default)]
    pub clock_popup: crate::ui::bar_popups::ClockPopupState,
    /// Built-in Wi-Fi (NetworkManager) popup
    #[serde(default)]
    pub network_popup: crate::ui::net_bt::NetworkPopupState,
    /// Built-in Bluetooth (BlueZ) popup
    #[serde(default)]
    pub bt_popup: crate::ui::net_bt::BluetoothPopupState,
    /// Built-in System Monitor popup
    #[serde(default)]
    pub sysmon: crate::ui::sysmon::SysMonState,
    /// Native Polkit authentication prompt overlay
    #[serde(default)]
    pub polkit_prompt: crate::ui::polkit::PolkitPromptState,
    /// Native PAM lockscreen overlay
    #[serde(default)]
    pub lockscreen: crate::ui::lockscreen::LockScreenState,
    /// Native idle policy engine (dim / DPMS / lock / suspend)
    #[serde(default)]
    pub idle: crate::power::idle::IdlePolicyState,
    /// Toggleable Night Light state
    #[serde(default)]
    pub night_light: crate::ui::night_light::NightLightState,
    /// Gamepad state
    #[serde(default)]
    pub gamepad: crate::input::gamepad::GamepadState,
    /// Tablet state
    #[serde(default)]
    pub tablet: crate::input::tablet::TabletState,
    /// Window IDs queued for close requests by IPC/WM
    #[serde(skip)]
    pub pending_closes: Vec<u32>,
    /// Flag indicating that toplevel geometries/states need reconfiguring
    #[serde(skip)]
    pub pending_configures: bool,
    /// Starting geometries for the current ease-out layout transition.
    #[serde(skip)]
    pub animation_from: Vec<(u32, [i32; 4])>,
    #[serde(skip)]
    pub animation_started: Option<std::time::Instant>,
    /// Invisible micro-animations, hover, and press feedback state.
    #[serde(skip)]
    pub ui_anim: crate::ui::anim::UiAnimations,
    /// Wakeup handle into `WaylandServer`'s calloop event loop.
    #[serde(skip)]
    pub wakeup: Option<smithay::reexports::calloop::ping::Ping>,
    /// Usable work area override from layer-shell exclusive zones (`[x, y, w, h]`).
    #[serde(skip)]
    pub work_area: Option<[i32; 4]>,
    /// Active physical/virtual output rectangles and per-output layer work areas.
    #[serde(skip)]
    pub outputs: Vec<OutputLayoutInfo>,
    /// Live GPU framebuffer screenshot request fulfilled on the compositor render pass.
    #[serde(skip)]
    pub pending_screenshot: Option<Arc<Mutex<PendingScreenshot>>>,
    /// Real GPU frame render latencies (microseconds) when GPU backend is active.
    #[serde(default)]
    pub render_latencies_us: std::collections::VecDeque<u64>,
    /// True when running on a GPU backend (DRM, Winit, or Headless-GPU).
    #[serde(default)]
    pub gpu_backend_active: bool,
    /// Backend mode (0=DRM, 1=Headless, 2=Winit, 3=HeadlessGpu).
    #[serde(default)]
    pub backend_mode: u32,
    /// Window ID currently brought forward from the scratchpad (if any).
    #[serde(default)]
    pub scratchpad_active: Option<u32>,
    /// Window IDs already visited during the current scratchpad cycle.
    #[serde(default)]
    pub scratchpad_visited: Vec<u32>,
    /// Live status-widget refresh signal shared with background status watcher.
    #[serde(skip, default = "default_status_refresh")]
    pub status_refresh: Arc<(Mutex<StatusControl>, std::sync::Condvar)>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StatusControl {
    pub seq: u64,
    pub stop: bool,
}

pub fn default_status_refresh() -> Arc<(Mutex<StatusControl>, std::sync::Condvar)> {
    Arc::new((Mutex::new(StatusControl::default()), std::sync::Condvar::new()))
}

pub fn signal_status_refresh(ctrl: &Arc<(Mutex<StatusControl>, std::sync::Condvar)>) {
    if let Ok(mut guard) = ctrl.0.lock() {
        guard.seq = guard.seq.wrapping_add(1);
    }
    ctrl.1.notify_all();
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct OutputLayoutInfo {
    pub name: String,
    pub rect: [i32; 4],
    pub work_area: Option<[i32; 4]>,
}

#[derive(Debug, Clone)]
pub struct PendingScreenshot {
    pub path: std::path::PathBuf,
    pub result: Option<std::result::Result<(i32, i32), String>>,
}

fn default_output() -> String {
    "HEADLESS-1".to_string()
}

fn default_output_size() -> [i32; 2] {
    [1920, 1080]
}

fn default_status() -> String {
    "running".to_string()
}

fn default_mfact() -> f32 {
    crate::config::MASTER_FACTOR
}

fn default_nmaster() -> u32 {
    crate::config::MASTER_COUNT
}

fn default_gamepad_mode() -> String {
    "app".to_string()
}

impl ShellState {
    pub fn new() -> Self {
        let mut bar = crate::ui::bar::BarState::new(1920);
        bar.visible = crate::config::BAR_VISIBLE;
        bar.geometry[3] = crate::config::BAR_HEIGHT as i32;
        ShellState {
            active_tags: 1, // tag 1 active by default
            windows: Vec::new(),
            focused_id: 0,
            layout: crate::config::DEFAULT_LAYOUT.to_string(),
            power_mode: "desktop".to_string(),
            direct_scanout: false,
            game_candidate: None,
            game_candidate_since: None,
            game_window_id: None,
            game_window_auto_fs: false,
            background_pids: Vec::new(),
            paused_pids: Vec::new(),
            scratchpad: crate::power::scratchpad::ScratchpadState::new(),
            socket_path: None,
            wayland_socket: None,
            output: default_output(),
            output_size: default_output_size(),
            status: default_status(),
            mfact: crate::config::MASTER_FACTOR,
            nmaster: crate::config::MASTER_COUNT,
            focus_stack: Vec::new(),
            bar,
            dock: crate::ui::dock::DockState::new(1920, 1080),
            wordle: crate::ui::wordle::WordleState::new(1920, 1080),
            mpris_card: crate::ui::mpris_card::MprisTrackState::new(1920, 1080),
            type_sprint: crate::ui::type_sprint::TypeSprintState::new(1920, 1080),
            scratch_board: crate::ui::scratch_board::ScratchBoardState::new(1920, 1080),
            spotlight: crate::ui::spotlight::SpotlightState::new(1920, 1080),
            notifications: Default::default(),
            volume_popup: Default::default(),
            brightness_popup: Default::default(),
            battery_popup: Default::default(),
            clock_popup: Default::default(),
            network_popup: Default::default(),
            bt_popup: Default::default(),
            sysmon: Default::default(),
            polkit_prompt: Default::default(),
            lockscreen: crate::ui::lockscreen::LockScreenState::new(),
            idle: crate::power::idle::IdlePolicyState::default(),
            night_light: crate::ui::night_light::NightLightState::default(),
            battery: crate::ui::battery::BatteryState::new(),
            gamepad_mode: default_gamepad_mode(),
            tablet_confined: false,
            scene_composition_latencies_us: Vec::new(),
            input_injection_active: false,
            radial_menu: crate::ui::radial::RadialMenuState::new(),
            osk: crate::ui::osk::OskState::new(1920, 1080),
            sysmenu: crate::ui::sysmenu::SysMenuState::new(1920, 1080),
            clipboard: crate::ui::clipboard::ClipboardState::new(1920, 1080),
            screenshot: crate::ui::screenshot::ScreenshotState::new(1920, 1080),
            emoji: crate::ui::emoji::EmojiPickerState::new(1920, 1080),
            file_picker: crate::ui::file_picker::FilePickerState::new(1920, 1080),
            share_picker: crate::ui::share_picker::SharePickerState::new(1920, 1080),
            gamepad: crate::input::gamepad::GamepadState::new(),
            tablet: crate::input::tablet::TabletState::new(),
            pending_closes: Vec::new(),
            pending_configures: false,
            animation_from: Vec::new(),
            animation_started: None,
            ui_anim: crate::ui::anim::UiAnimations::default(),
            wakeup: None,
            work_area: None,
            outputs: Vec::new(),
            pending_screenshot: None,
            render_latencies_us: std::collections::VecDeque::with_capacity(600),
            gpu_backend_active: false,
            backend_mode: 0,
            scratchpad_active: None,
            scratchpad_visited: Vec::new(),
            status_refresh: default_status_refresh(),
        }
    }

    pub fn request_status_refresh(&self) {
        signal_status_refresh(&self.status_refresh);
    }

    pub fn wake_compositor(&self) {
        if let Some(ref ping) = self.wakeup {
            ping.ping();
        }
    }

    /// Hide all bar-triggered status popups.
    pub fn hide_bar_popups(&mut self) {
        self.volume_popup.hide();
        self.brightness_popup.hide();
        self.battery_popup.hide();
        self.clock_popup.hide();
        self.night_light.hide_popup();
        self.network_popup.hide();
        self.bt_popup.hide();
        self.sysmon.hide();
    }

    pub fn output_geometry(&self) -> [i32; 4] {
        if let Some(out) = self.outputs.iter().find(|o| o.name == self.output) {
            return out.rect;
        }
        [0, 0, self.output_size[0].max(1), self.output_size[1].max(1)]
    }

    pub fn effective_bar_height(&self) -> u32 {
        if self.bar.visible {
            crate::config::BAR_HEIGHT
        } else {
            0
        }
    }

    pub fn animation_duration_secs(&self) -> f32 {
        (crate::config::ANIMATION_MS as f32 / 1000.0).max(0.001)
    }

    #[inline]
    pub fn anim_scale(&self) -> f32 {
        crate::ui::anim::UiAnimations::scale_from_ms(crate::config::ANIMATION_MS)
    }

    /// Synchronize transient UI micro-animations against current shell state.
    pub fn sync_ui_animations(&mut self, now: std::time::Instant) {
        let scale = self.anim_scale();
        let any_fullscreen = self
            .windows
            .iter()
            .any(|w| w.fullscreen && w.visible);
        let visible_windows = self
            .windows
            .iter()
            .filter(|w| crate::wm::is_entry_visible(w, self.active_tags))
            .count();
        let bar_wanted = !any_fullscreen && self.bar.visible;
        let dock_wanted = self.dock.is_visible(visible_windows);
        let spotlight_wanted = self.spotlight.visible;
        let sysmenu_wanted = self.sysmenu.visible;
        let radial_wanted = self.radial_menu.visible;
        let osk_wanted = self.osk.visible;
        let battery_wanted = self.battery.perimeter_border.active;
        let focused_id = self.focused_id;
        let sysmenu_sel = self.sysmenu.selected_index;
        let spotlight_sel = self.spotlight.selected_index;

        self.ui_anim.sync_state(
            now,
            scale,
            bar_wanted,
            dock_wanted,
            spotlight_wanted,
            sysmenu_wanted,
            radial_wanted,
            osk_wanted,
            battery_wanted,
            focused_id,
            sysmenu_sel,
            spotlight_sel,
        );
    }

    /// True if any window geometry transition or invisible UI micro-animation is active.
    pub fn is_animating(&self, now: std::time::Instant) -> bool {
        if crate::config::ANIMATION_MS == 0 {
            return false;
        }
        self.animation_started.is_some()
            || self.ui_anim.is_active(now, self.anim_scale())
            || self.wordle.is_animating(now)
            || self.scratch_board.is_animating(now)
    }

    /// Release keyboard focus from all wallpaper widgets (saving notes/sketch if dirty)
    /// without wiping in-progress Wordle / Type Sprint game state.
    pub fn blur_wallpaper_widgets(&mut self) {
        self.wordle.focused = false;
        self.type_sprint.focused = false;
        if self.scratch_board.focused {
            self.scratch_board.save_all();
            self.scratch_board.focused = false;
        }
    }

    pub fn animated_geometry(&self, window: &WindowEntry, now: std::time::Instant) -> [i32; 4] {
        if crate::config::ANIMATION_MS == 0 {
            return window.geometry;
        }
        let Some(started) = self.animation_started else {
            return window.geometry;
        };
        let Some((_, from)) = self.animation_from.iter().find(|(id, _)| *id == window.id) else {
            return window.geometry;
        };
        let progress =
            (now.duration_since(started).as_secs_f32() / self.animation_duration_secs()).clamp(0.0, 1.0);
        let eased = crate::ui::anim::ease_out_cubic(progress);
        std::array::from_fn(|i| {
            (from[i] as f32 + (window.geometry[i] - from[i]) as f32 * eased).round() as i32
        })
    }
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct WindowEntry {
    pub id: u32,
    pub title: String,
    pub app_id: String,
    pub tag: u32,
    pub geometry: [i32; 4], // x, y, w, h
    pub floating: bool,
    pub fullscreen: bool,
    pub focused: bool,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub floating_geometry: Option<[i32; 4]>,
    /// Output connector/name owning this window in multi-output setups (empty = primary).
    #[serde(default)]
    pub output_name: String,
    /// True if window is hidden in the compositor scratchpad.
    #[serde(default)]
    pub scratchpad: bool,
    /// Client PID owning this window (used for process-tree window swallowing).
    #[serde(default)]
    pub pid: Option<i32>,
    /// ID of the child window currently swallowing this terminal window, if any.
    #[serde(default)]
    pub swallowed_by: Option<u32>,
}

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// ShellConfig & ShellHandle
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum BackendMode {
    /// Real DRM/KMS display (production)
    Drm = 0,
    /// No display — for headless testing & CI
    Headless = 1,
    /// Render into an existing Wayland/X11 window (nested)
    Winit = 2,
    /// Offscreen GPU-accelerated GBM/EGL/GLES compositor (60Hz virtual output)
    HeadlessGpu = 3,
}

pub struct ShellConfig {
    pub backend_mode: BackendMode,
    pub wayland_socket: Option<String>,
    pub ipc_socket: Option<PathBuf>,
    pub quit_flag: Option<Arc<AtomicBool>>,
}

pub struct ShellHandle {
    pub state: Arc<Mutex<ShellState>>,
    pub observer: Arc<ObserverHub>,
    pub ipc_server: Option<IpcServer>,
    pub wayland_server: Option<WaylandServer>,
    pub quit_flag: Option<Arc<AtomicBool>>,
}

impl ShellHandle {
    pub fn start(config: ShellConfig) -> anyhow::Result<Self> {
        let socket_path = config
            .ipc_socket
            .unwrap_or_else(crate::ipc::server::ipc_socket_path);
        let wl_sock_name = config.wayland_socket.unwrap_or_else(|| {
            let count = WL_SOCK_COUNTER.fetch_add(1, Ordering::SeqCst);
            format!("wayland-twm-{}-{}", std::process::id(), count)
        });

        let backend_mode = config.backend_mode as u32;
        let mut initial_state = ShellState::new();
        initial_state.socket_path = Some(socket_path.to_string_lossy().to_string());
        initial_state.wayland_socket = Some(wl_sock_name.clone());
        initial_state.backend_mode = backend_mode;

        let state = Arc::new(Mutex::new(initial_state));
        let observer = Arc::new(ObserverHub::new());

        let ipc_server = match IpcServer::start_at(
            socket_path,
            Arc::clone(&state),
            Arc::clone(&observer),
        ) {
            Ok(srv) => {
                info!("IPC server started successfully.");
                Some(srv)
            }
            Err(e) => {
                error!("Failed to start IPC server: {e}");
                None
            }
        };

        let wayland_server = WaylandServer::new(
            &wl_sock_name,
            Arc::clone(&state),
            Arc::clone(&observer),
            backend_mode,
        )
        .context("failed to initialize Wayland compositor")?;
        info!("Wayland compositor initialized successfully.");

        Ok(ShellHandle {
            state,
            observer,
            ipc_server,
            wayland_server: Some(wayland_server),
            quit_flag: config.quit_flag,
        })
    }

    pub fn tick(&mut self) {
        if let Some(ref mut srv) = self.wayland_server {
            if let Err(e) = srv.dispatch() {
                error!("Wayland server stopped: {e}");
                if let Some(ref flag) = self.quit_flag {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            let should_quit = self
                .state
                .lock()
                .is_ok_and(|state| state.status == "quitting");
            if should_quit {
                if let Some(ref flag) = self.quit_flag {
                    flag.store(true, Ordering::SeqCst);
                }
            }
        }
    }
}

impl Drop for ShellHandle {
    fn drop(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            if !s.paused_pids.is_empty() {
                crate::power::resume_clients(&s.paused_pids);
                s.paused_pids.clear();
            }
        }
        drop(self.wayland_server.take());
    }
}
