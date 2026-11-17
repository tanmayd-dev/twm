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
pub mod ipc;

use crate::ipc::observer::{TwmEvent, ObserverHub};
use crate::ipc::server::IpcServer;
use log::{error, info};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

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
    /// Window list (stub in M1 — no real Wayland display)
    pub windows: Vec<WindowEntry>,
    /// Focused window id (0 = none)
    pub focused_id: u32,
    /// Current layout name
    pub layout: String,
    /// Current power mode
    pub power_mode: String,
    /// Total number of hot-reloads performed
    pub reload_count: u32,
}

impl ShellState {
    pub fn new() -> Self {
        ShellState {
            active_tags: 1, // tag 1 active by default
            windows: Vec::new(),
            focused_id: 0,
            layout: "tile".to_string(),
            power_mode: "desktop".to_string(),
            reload_count: 0,
        }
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
}

// ---------------------------------------------------------------------------
// ShellHandle — boxed on the heap, passed as opaque *mut to host
// ---------------------------------------------------------------------------

pub struct ShellHandle {
    pub state: Arc<Mutex<ShellState>>,
    pub observer: Arc<ObserverHub>,
    pub ipc_server: Option<IpcServer>,
}

impl ShellHandle {
    pub fn new(state: Arc<Mutex<ShellState>>, observer: Arc<ObserverHub>) -> Self {
        ShellHandle {
            state,
            observer,
            ipc_server: None,
        }
    }
}

// ---------------------------------------------------------------------------
// HandoffState — serialised across a reload boundary
// ---------------------------------------------------------------------------

pub struct HandoffState {
    /// JSON snapshot of ShellState
    pub json: String,
}

// ---------------------------------------------------------------------------
// Host-side state pointer forwarded from twm-host (must match host ABI)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct HostState {
    pub backend_mode: u32,
    pub socket_path: *const std::os::raw::c_char,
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
    // Initialise logger (best-effort; ignore if already set)
    let _ = env_logger::try_init();

    info!("twm_shell_init called");

    let _backend_mode = if host_ptr.is_null() {
        0u32
    } else {
        unsafe { (*host_ptr).backend_mode }
    };

    let state = Arc::new(Mutex::new(ShellState::new()));
    let observer = Arc::new(ObserverHub::new());

    let mut handle = Box::new(ShellHandle::new(Arc::clone(&state), Arc::clone(&observer)));

    // Start IPC server
    match IpcServer::start(Arc::clone(&state), Arc::clone(&observer)) {
        Ok(srv) => {
            handle.ipc_server = Some(srv);
            info!("IPC server started successfully.");
        }
        Err(e) => {
            error!("Failed to start IPC server: {e}");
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
    // M1 stub: nothing to tick (IPC runs on its own thread).
    // Real event dispatch goes here in M2.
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
    let handle_ref = unsafe { &*handle };

    let state_snapshot = match handle_ref.state.lock() {
        Ok(s) => s.clone(),
        Err(e) => {
            error!("Failed to lock state for handoff: {e}");
            return std::ptr::null_mut();
        }
    };

    let json = match serde_json::to_string(&state_snapshot) {
        Ok(j) => j,
        Err(e) => {
            error!("Failed to serialise state for handoff: {e}");
            return std::ptr::null_mut();
        }
    };

    info!("State serialised for handoff ({} bytes).", json.len());
    Box::into_raw(Box::new(HandoffState { json }))
}

/// Deserialise handoff state and return a live handle.
///
/// Consumes `state` — do not call `twm_shell_drop_handoff` after this.
///
/// # Safety
/// `state` must be a valid non-null `*mut HandoffState` from `twm_shell_handoff`.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_resume(state: *mut HandoffState) -> *mut ShellHandle {
    // Initialise logger (best-effort)
    let _ = env_logger::try_init();

    if state.is_null() {
        error!("twm_shell_resume called with null state");
        return std::ptr::null_mut();
    }

    // Take ownership and free the box
    let handoff = unsafe { Box::from_raw(state) };

    let mut shell_state: ShellState = match serde_json::from_str(&handoff.json) {
        Ok(s) => s,
        Err(e) => {
            error!("Failed to deserialise handoff state: {e}; starting fresh.");
            ShellState::new()
        }
    };
    shell_state.reload_count += 1;
    info!(
        "Resumed after hot-reload #{} (prev active_tags={:b})",
        shell_state.reload_count, shell_state.active_tags
    );

    let state_arc = Arc::new(Mutex::new(shell_state));
    let observer = Arc::new(ObserverHub::new());

    let mut handle = Box::new(ShellHandle::new(Arc::clone(&state_arc), Arc::clone(&observer)));

    match IpcServer::start(Arc::clone(&state_arc), Arc::clone(&observer)) {
        Ok(srv) => {
            handle.ipc_server = Some(srv);
        }
        Err(e) => {
            error!("IPC server failed to start after reload: {e}");
        }
    }

    // Notify subscribers
    observer.broadcast(TwmEvent::HotReload {
        status: "success".to_string(),
        duration_ms: 0, // host could fill this in via a separate API in M2
        clients_preserved: 0,
    });

    Box::into_raw(handle)
}

/// Cleanly shut down the shell and free `handle`.
///
/// # Safety
/// `handle` must be a valid non-null pointer. After this call it is invalid.
#[no_mangle]
pub unsafe extern "C" fn twm_shell_drop(handle: *mut ShellHandle) {
    if handle.is_null() {
        return;
    }
    info!("twm_shell_drop called — shutting down shell.");
    let handle_box = unsafe { Box::from_raw(handle) };
    // IpcServer::stop is called implicitly via Drop
    drop(handle_box);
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
    let _ = unsafe { Box::from_raw(state) };
}
