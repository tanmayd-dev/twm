//! twm-shell — hot-reloadable compositor shell
//!
//! Compiled as `cdylib` (for dynamic loading by twm-host) *and* `rlib`
//! (so integration tests can link it directly without dlopen).
//!
//! # FFI surface
//!
//! All exported functions follow a simple raw-pointer ABI:
//! - `twm_shell_init`      — called once after dlopen
//! - `twm_shell_tick`      — called in a tight loop by the host
//! - `twm_shell_handoff`   — serialise state before unloading
//! - `twm_shell_resume`    — deserialise + continue in the new version
//! - `twm_shell_drop`      — clean shutdown
//! - `twm_shell_drop_handoff` — free a HandoffState that was not consumed

pub mod config;
pub mod input;
pub mod ipc;
pub mod power;
pub mod telemetry;
pub mod ui;
pub mod wayland;
pub mod wm;

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::ipc::server::IpcServer;
use crate::wayland::WaylandServer;
use log::{error, info};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

static WL_SOCK_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn init_shell_logger() {
    // The shell is a cdylib loaded by twm-host, so its `log` crate has its
    // own logger even when the host already initialized one.
    let level = std::env::var("TWM_LOG_LEVEL")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(log::LevelFilter::Info);
    let inner = env_logger::Builder::new().filter_level(level).build();
    let max_level = inner.filter();
    let logger = Box::new(crate::telemetry::TelemetryLogger::new(inner));
    if log::set_boxed_logger(logger).is_ok() {
        log::set_max_level(max_level);
    }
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
    /// Tracked non-critical clients are only signaled when explicitly registered.
    #[serde(default)]
    pub background_pids: Vec<i32>,
    #[serde(default)]
    pub paused_pids: Vec<i32>,
    #[serde(default)]
    pub scratchpad: crate::power::scratchpad::ScratchpadState,
    /// Total number of hot-reloads performed
    pub reload_count: u32,
    /// IPC socket path used by this shell instance
    pub socket_path: Option<String>,
    /// Wayland display socket name or path
    pub wayland_socket: Option<String>,
    /// Pointer to live WaylandServer across hot reload
    #[serde(default)]
    pub wayland_server_ptr: usize,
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
    /// Backend mode from `twm-host` (0=DRM, 1=Headless, 2=Winit, 3=HeadlessGpu).
    #[serde(default)]
    pub backend_mode: u32,
    /// Runtime configuration loaded from ~/.config/twm/config.
    #[serde(default)]
    pub runtime_config: crate::config::RuntimeConfig,
    /// Live status-widget refresh signal shared with background status watcher.
    #[serde(skip, default = "default_status_refresh")]
    pub status_refresh: Arc<(Mutex<StatusControl>, std::sync::Condvar)>,
    /// Compile-time layout signature used to verify hot-reload ABI compatibility.
    #[serde(default)]
    pub abi_version: u64,
}

const SHELL_ABI_EPOCH: u64 = 1;

const fn fnv1a_mix(mut hash: u64, value: u64) -> u64 {
    let bytes = value.to_le_bytes();
    let mut i = 0;
    while i < 8 {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        i += 1;
    }
    hash
}

/// Deterministic ABI fingerprint covering structs dereferenced across hot-reload.
pub const fn shell_abi_version() -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    h = fnv1a_mix(h, SHELL_ABI_EPOCH);
    h = fnv1a_mix(h, std::mem::size_of::<WaylandServer>() as u64);
    h = fnv1a_mix(h, std::mem::align_of::<WaylandServer>() as u64);
    h = fnv1a_mix(h, std::mem::size_of::<crate::wayland::WaylandState>() as u64);
    h = fnv1a_mix(h, std::mem::size_of::<ShellState>() as u64);
    h = fnv1a_mix(h, std::mem::size_of::<WindowEntry>() as u64);
    h = fnv1a_mix(h, std::mem::size_of::<HostState>() as u64);
    h
}

/// Exported ABI version queried by `twm-host` before dropping the active shell.
#[no_mangle]
pub extern "C" fn twm_shell_abi_version() -> u64 {
    shell_abi_version()
}

pub(crate) fn check_handoff_abi(state: &ShellState) -> bool {
    state.wayland_server_ptr == 0 || state.abi_version == shell_abi_version()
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
        let runtime_config = crate::config::RuntimeConfig::load();
        let mut bar = crate::ui::bar::BarState::new(1920);
        bar.visible = runtime_config.bar_visible;
        bar.geometry[3] = runtime_config.bar_height as i32;
        ShellState {
            active_tags: 1, // tag 1 active by default
            windows: Vec::new(),
            focused_id: 0,
            layout: runtime_config.default_layout.clone(),
            power_mode: "desktop".to_string(),
            direct_scanout: false,
            game_candidate: None,
            game_candidate_since: None,
            background_pids: Vec::new(),
            paused_pids: Vec::new(),
            scratchpad: crate::power::scratchpad::ScratchpadState::new(),
            reload_count: 0,
            socket_path: None,
            wayland_socket: None,
            wayland_server_ptr: 0,
            output: default_output(),
            output_size: default_output_size(),
            status: default_status(),
            mfact: runtime_config.mfact,
            nmaster: runtime_config.nmaster,
            focus_stack: Vec::new(),
            bar,
            dock: crate::ui::dock::DockState::new(1920, 1080),
            spotlight: crate::ui::spotlight::SpotlightState::new(1920, 1080),
            battery: crate::ui::battery::BatteryState::new(),
            gamepad_mode: default_gamepad_mode(),
            tablet_confined: false,
            scene_composition_latencies_us: Vec::new(),
            input_injection_active: false,
            radial_menu: crate::ui::radial::RadialMenuState::new(),
            osk: crate::ui::osk::OskState::new(1920, 1080),
            sysmenu: crate::ui::sysmenu::SysMenuState::new(1920, 1080),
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
            runtime_config,
            status_refresh: default_status_refresh(),
            abi_version: shell_abi_version(),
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

    pub fn output_geometry(&self) -> [i32; 4] {
        if let Some(out) = self.outputs.iter().find(|o| o.name == self.output) {
            return out.rect;
        }
        [0, 0, self.output_size[0].max(1), self.output_size[1].max(1)]
    }

    pub fn effective_bar_height(&self) -> u32 {
        if self.bar.visible {
            self.runtime_config.bar_height
        } else {
            0
        }
    }

    pub fn animation_duration_secs(&self) -> f32 {
        (self.runtime_config.animation_ms as f32 / 1000.0).max(0.001)
    }

    #[inline]
    pub fn anim_scale(&self) -> f32 {
        crate::ui::anim::UiAnimations::scale_from_ms(self.runtime_config.animation_ms)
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
        if self.runtime_config.animation_ms == 0 {
            return false;
        }
        self.animation_started.is_some() || self.ui_anim.is_active(now, self.anim_scale())
    }

    pub fn animated_geometry(&self, window: &WindowEntry, now: std::time::Instant) -> [i32; 4] {
        if self.runtime_config.animation_ms == 0 {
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
// ShellHandle — boxed on the heap, passed as opaque *mut to host
// ---------------------------------------------------------------------------

pub struct ShellHandle {
    pub state: Arc<Mutex<ShellState>>,
    pub observer: Arc<ObserverHub>,
    pub ipc_server: Option<IpcServer>,
    pub wayland_server: Option<*mut WaylandServer>,
    pub reloading: bool,
    pub request_quit: Option<extern "C" fn()>,
}

impl ShellHandle {
    pub fn new(state: Arc<Mutex<ShellState>>, observer: Arc<ObserverHub>) -> Self {
        ShellHandle {
            state,
            observer,
            ipc_server: None,
            wayland_server: None,
            reloading: false,
            request_quit: None,
        }
    }
}

impl Drop for ShellHandle {
    fn drop(&mut self) {
        if !self.reloading {
            if let Ok(mut s) = self.state.lock() {
                if !s.paused_pids.is_empty() {
                    crate::power::resume_clients(&s.paused_pids);
                    s.paused_pids.clear();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// HandoffState — serialised across a reload boundary (C ABI)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct HandoffState {
    /// Pointer to UTF-8 JSON bytes (allocated via libc::malloc)
    pub data: *mut libc::c_char,
    /// Length of UTF-8 JSON bytes (excluding null terminator)
    pub len: usize,
    pub request_quit: Option<extern "C" fn()>,
}

// ---------------------------------------------------------------------------
// Host-side state pointer forwarded from twm-host (must match host ABI)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct HostState {
    pub backend_mode: u32,
    pub wayland_socket: *const std::os::raw::c_char,
    pub ipc_socket: *const std::os::raw::c_char,
    pub request_quit: Option<extern "C" fn()>,
}

// ---------------------------------------------------------------------------
// FFI exports
// ---------------------------------------------------------------------------

/// Initialise the shell after dlopen.
///
/// # Safety
/// `host_ptr` must be a valid `*mut HostState` created by twm-host and kept
/// alive for the lifetime of the returned handle.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_init(host_ptr: *mut HostState) -> *mut ShellHandle {
    init_shell_logger();

    if host_ptr.is_null() {
        error!("twm_shell_init called with null host_ptr");
        return std::ptr::null_mut();
    }

    info!("twm_shell_init called");

    let backend_mode = unsafe { (*host_ptr).backend_mode };

    let explicit_ipc_path: Option<std::path::PathBuf> =
        if !unsafe { (*host_ptr).ipc_socket }.is_null() {
            let cstr = unsafe { std::ffi::CStr::from_ptr((*host_ptr).ipc_socket) };
            cstr.to_str().ok().map(std::path::PathBuf::from)
        } else {
            None
        };
    let socket_path = explicit_ipc_path.unwrap_or_else(crate::ipc::server::ipc_socket_path);

    let explicit_wl_sock: Option<String> = if !unsafe { (*host_ptr).wayland_socket }.is_null() {
        let cstr = unsafe { std::ffi::CStr::from_ptr((*host_ptr).wayland_socket) };
        cstr.to_str().ok().map(String::from)
    } else {
        None
    };
    let wl_sock_name = explicit_wl_sock.unwrap_or_else(|| {
        let count = WL_SOCK_COUNTER.fetch_add(1, Ordering::SeqCst);
        format!("wayland-twm-{}-{}", std::process::id(), count)
    });

    let mut initial_state = ShellState::new();
    initial_state.socket_path = Some(socket_path.to_string_lossy().to_string());
    initial_state.wayland_socket = Some(wl_sock_name.clone());
    initial_state.backend_mode = backend_mode;
    crate::telemetry::init_session(backend_mode, &initial_state.layout);
    crate::telemetry::inc("feature.wm.session_start");

    let state = Arc::new(Mutex::new(initial_state));
    let observer = Arc::new(ObserverHub::new());

    let mut handle = Box::new(ShellHandle::new(Arc::clone(&state), Arc::clone(&observer)));
    handle.request_quit = unsafe { (*host_ptr).request_quit };

    // Start IPC server at resolved socket path
    match IpcServer::start_at(socket_path, Arc::clone(&state), Arc::clone(&observer)) {
        Ok(srv) => {
            handle.ipc_server = Some(srv);
            info!("IPC server started successfully.");
        }
        Err(e) => {
            error!("Failed to start IPC server: {e}");
        }
    }

    // Initialize WaylandServer
    match WaylandServer::new(
        &wl_sock_name,
        Arc::clone(&state),
        Arc::clone(&observer),
        backend_mode,
    ) {
        Ok(srv) => {
            let srv_ptr = Box::into_raw(Box::new(srv));
            handle.wayland_server = Some(srv_ptr);
            if let Ok(mut s) = state.lock() {
                s.wayland_server_ptr = srv_ptr as usize;
            }
            info!("Wayland compositor initialized successfully.");
        }
        Err(e) => {
            error!("Failed to initialize Wayland compositor: {e}");
            return std::ptr::null_mut();
        }
    }

    // Notify subscribers that shell is live
    observer.broadcast(TwmEvent::HotReload {
        status: "init".to_string(),
        duration_ms: 0,
        clients_preserved: 0,
    });

    Box::into_raw(handle)
}

/// Drive one event-loop iteration.
///
/// # Safety
/// `handle` must be a valid non-null pointer returned by `twm_shell_init` or
/// `twm_shell_resume` and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_tick(handle: *mut ShellHandle) {
    if handle.is_null() {
        return;
    }
    let handle_ref = unsafe { &mut *handle };
    if let Some(srv_ptr) = handle_ref.wayland_server {
        if !srv_ptr.is_null() {
            let srv = unsafe { &mut *srv_ptr };
            if let Err(e) = srv.dispatch() {
                error!("Wayland server stopped: {e}");
                if let Some(request_quit) = handle_ref.request_quit {
                    request_quit();
                }
            }
            let should_quit = handle_ref
                .state
                .lock()
                .is_ok_and(|state| state.status == "quitting");
            if should_quit {
                if let Some(request_quit) = handle_ref.request_quit {
                    request_quit();
                }
            }
        }
    }
    crate::telemetry::maybe_flush();
}

/// Serialise state for handoff across a reload.
///
/// Caller (twm-host) is responsible for eventually calling either
/// `twm_shell_resume` (which consumes it) or `twm_shell_drop_handoff`.
///
/// # Safety
/// `handle` must be a valid non-null pointer. After this call the handle is
/// *still valid* — the host drops it via `twm_shell_drop` after unloading.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_handoff(handle: *mut ShellHandle) -> *mut HandoffState {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    let started = std::time::Instant::now();
    let handle_ref = unsafe { &mut *handle };
    // Mark reloading so twm_shell_drop does NOT drop the live WaylandServer
    handle_ref.reloading = true;

    let mut state_snapshot = match handle_ref.state.lock() {
        Ok(s) => s.clone(),
        Err(e) => {
            error!("Failed to lock state for handoff: {e}");
            return std::ptr::null_mut();
        }
    };
    state_snapshot.abi_version = shell_abi_version();

    let json = match serde_json::to_string(&state_snapshot) {
        Ok(j) => j,
        Err(e) => {
            error!("Failed to serialise state for handoff: {e}");
            return std::ptr::null_mut();
        }
    };

    info!("State serialised for handoff ({} bytes).", json.len());

    let bytes = json.into_bytes();
    let len = bytes.len();
    let ptr = unsafe { libc::malloc(len + 1) as *mut u8 };
    if ptr.is_null() {
        error!("Failed to malloc buffer for handoff state");
        return std::ptr::null_mut();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, len);
        *ptr.add(len) = 0;
    }

    let handoff = unsafe { libc::malloc(std::mem::size_of::<HandoffState>()) as *mut HandoffState };
    if handoff.is_null() {
        unsafe { libc::free(ptr as *mut libc::c_void) };
        error!("Failed to malloc HandoffState struct");
        return std::ptr::null_mut();
    }
    unsafe {
        (*handoff).data = ptr as *mut libc::c_char;
        (*handoff).len = len;
        (*handoff).request_quit = handle_ref.request_quit;
    }
    crate::telemetry::record_latency_us(
        "reload.handoff",
        started.elapsed().as_micros().min(u64::MAX as u128) as u64,
    );
    crate::telemetry::flush_now();
    handoff
}

/// Cancel a handoff and restore the normal shutdown state.
///
/// Called by twm-host if loading the replacement library fails during hot-reload.
///
/// # Safety
/// `handle` must be a valid non-null pointer returned by `twm_shell_init` or
/// `twm_shell_resume`.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_cancel_handoff(handle: *mut ShellHandle) {
    if handle.is_null() {
        return;
    }
    let handle_ref = unsafe { &mut *handle };
    handle_ref.reloading = false;
    info!("Handoff cancelled; restored normal shutdown state on shell handle.");
}

/// Deserialise handoff state and return a live handle.
///
/// Consumes `state` — frees the C-allocated HandoffState and its buffer.
///
/// # Safety
/// `state` must be a valid non-null `*mut HandoffState` from `twm_shell_handoff`.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_resume(state: *mut HandoffState) -> *mut ShellHandle {
    init_shell_logger();
    let resume_started = std::time::Instant::now();

    if state.is_null() {
        error!("twm_shell_resume called with null state");
        return std::ptr::null_mut();
    }

    let (json_str, data_ptr, request_quit) = unsafe {
        let handoff = &*state;
        let slice = std::slice::from_raw_parts(handoff.data as *const u8, handoff.len);
        let s = std::str::from_utf8(slice).map(String::from);
        (s, handoff.data, handoff.request_quit)
    };

    unsafe {
        if !data_ptr.is_null() {
            libc::free(data_ptr as *mut libc::c_void);
        }
        libc::free(state as *mut libc::c_void);
    }

    let mut shell_state: ShellState = match json_str {
        Ok(ref s) => match serde_json::from_str(s) {
            Ok(st) => st,
            Err(e) => {
                error!("Failed to deserialise handoff state: {e}; starting fresh.");
                ShellState::new()
            }
        },
        Err(e) => {
            error!("Handoff state UTF-8 decode error: {e}; starting fresh.");
            ShellState::new()
        }
    };
    if !check_handoff_abi(&shell_state) {
        error!(
            "Hot-reload ABI version mismatch (handoff={:#x}, current={:#x}); refusing live WaylandServer reattach.",
            shell_state.abi_version,
            shell_abi_version()
        );
        return std::ptr::null_mut();
    }
    shell_state.abi_version = shell_abi_version();
    shell_state.runtime_config = crate::config::RuntimeConfig::load();
    shell_state.reload_count += 1;
    crate::telemetry::init_session(shell_state.backend_mode, &shell_state.layout);
    crate::telemetry::inc("feature.wm.hot_reload");
    shell_state.bar.close_button_rect = [shell_state.output_size[0] - 25, 2, 22, 20];
    info!(
        "Resumed after hot-reload #{} (prev active_tags={:b}, windows={})",
        shell_state.reload_count,
        shell_state.active_tags,
        shell_state.windows.len()
    );

    let socket_path = shell_state
        .socket_path
        .as_ref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::ipc::server::ipc_socket_path);

    let wayland_server_ptr = shell_state.wayland_server_ptr;
    let gpu_active = shell_state.gpu_backend_active;

    let state_arc = Arc::new(Mutex::new(shell_state));
    let observer = Arc::new(ObserverHub::new());

    let mut handle = Box::new(ShellHandle::new(
        Arc::clone(&state_arc),
        Arc::clone(&observer),
    ));
    handle.request_quit = request_quit;

    // Reattach live WaylandServer if preserved across reload
    if wayland_server_ptr != 0 {
        if gpu_active {
            // Re-populate Smithay's per-.so EGL FFI table before touching live
            // EGLContext/EGLDisplay/GlesRenderer objects owned by WaylandServer.
            if let Err(e) = smithay::backend::egl::ffi::make_sure_egl_is_loaded() {
                error!("Failed to load EGL FFI symbols during hot-reload resume: {e:?}");
            }
        }
        let srv_ptr = wayland_server_ptr as *mut WaylandServer;
        unsafe {
            (*srv_ptr).reattach_shell_state(Arc::clone(&state_arc), Arc::clone(&observer));
        }
        handle.wayland_server = Some(srv_ptr);
        info!("WaylandServer successfully reattached after hot-reload.");
    }

    match IpcServer::start_at(socket_path, Arc::clone(&state_arc), Arc::clone(&observer)) {
        Ok(srv) => {
            handle.ipc_server = Some(srv);
        }
        Err(e) => {
            error!("IPC server failed to start after reload: {e}");
        }
    }

    // Notify subscribers
    let clients_preserved = state_arc
        .lock()
        .map(|s| s.windows.len() as u32)
        .unwrap_or(0);
    observer.broadcast(TwmEvent::HotReload {
        status: "success".to_string(),
        duration_ms: 0,
        clients_preserved,
    });
    crate::telemetry::record_latency_us(
        "reload.resume",
        resume_started.elapsed().as_micros().min(u64::MAX as u128) as u64,
    );

    Box::into_raw(handle)
}

/// Process an input event injected from the host.
///
/// # Safety
/// `handle` must be a valid non-null pointer. `code` must be a valid null-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_input_event(
    handle: *mut ShellHandle,
    device: u32, // 0: gamepad, 1: keyboard, 2: pointer
    code: *const libc::c_char,
    value: f64,
) {
    if handle.is_null() || code.is_null() {
        return;
    }

    let handle_ref = unsafe { &*handle };
    let code_str = unsafe { std::ffi::CStr::from_ptr(code) }.to_string_lossy();

    if let Ok(mut state) = handle_ref.state.lock() {
        match device {
            0 => {
                // Gamepad
                if let Err(e) = crate::input::process_gamepad_event(
                    &mut state,
                    &handle_ref.observer,
                    &code_str,
                    value,
                ) {
                    error!("Gamepad event error: {e}");
                }
            }
            1 if value > 0.5 => {
                let parts: Vec<_> = code_str.split('+').collect();
                let has = |modifier: &str| parts.iter().any(|part| part.eq_ignore_ascii_case(modifier));
                let key = parts.last().copied().unwrap_or(code_str.as_ref());
                let modifiers = crate::input::KeyModifiers::new(
                    has("super") || has("logo"),
                    has("ctrl"),
                    has("shift"),
                    has("alt"),
                );
                crate::input::process_key_event(
                    &mut state,
                    &handle_ref.observer,
                    key,
                    modifiers,
                );
            }
            // Pointer event injection requires coordinates and a button state;
            // physical pointer events are routed by the Wayland backend.
            _ => {}
        }
    }
}

/// Free a `HandoffState` that was not consumed by `twm_shell_resume`.
///
/// # Safety
/// `state` must be a valid non-null pointer from `twm_shell_handoff` that has
/// not already been passed to `twm_shell_resume`.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_drop_handoff(state: *mut HandoffState) {
    if state.is_null() {
        return;
    }
    unsafe {
        if !(*state).data.is_null() {
            libc::free((*state).data as *mut libc::c_void);
        }
        libc::free(state as *mut libc::c_void);
    }
}

/// Clean up shell shutdown.
///
/// # Safety
/// `handle` must be a valid non-null pointer returned by `twm_shell_init` or
/// `twm_shell_resume` and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_drop(handle: *mut ShellHandle) {
    if handle.is_null() {
        return;
    }
    let handle = Box::from_raw(handle);
    if !handle.reloading {
        crate::telemetry::inc("feature.wm.session_end");
        crate::telemetry::flush_now();
        if let Some(srv_ptr) = handle.wayland_server {
            if !srv_ptr.is_null() {
                let _ = Box::from_raw(srv_ptr);
            }
        }
    }
    drop(handle);
}

#[cfg(test)]
mod abi_tests {
    use super::*;

    #[test]
    fn handoff_abi_check_rejects_mismatched_live_pointer() {
        let mut state = ShellState::new();
        assert_eq!(state.abi_version, shell_abi_version());
        assert!(check_handoff_abi(&state));

        state.wayland_server_ptr = 0xdead_beef;
        assert!(check_handoff_abi(&state));

        state.abi_version ^= 1;
        assert!(!check_handoff_abi(&state));

        state.wayland_server_ptr = 0;
        assert!(check_handoff_abi(&state));
    }
}
