//! twm-host — static supervisor binary (~800 LOC target)
//!
//! Responsibilities:
//! - Parse CLI args (--drm, --headless, --winit)
//! - Install signal handler for SIGUSR1 → triggers shell hot-reload
//! - Manage libloading lifecycle: load, tick, handoff, reload, drop
//! - Keep the Wayland display socket alive across reloads

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use libloading::Library;
use log::{error, info, warn};
use nix::sys::signal::{self, SaFlags, SigAction, SigHandler, SigSet, Signal};
use std::{
    env,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

mod backend;

// ---------------------------------------------------------------------------
// CLI arguments
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "twm-host",
    about = "twm Wayland compositor host supervisor",
    version
)]
struct Args {
    /// Run on a physical DRM/KMS output (the default backend)
    #[arg(long, default_value_t = false, conflicts_with_all = ["headless", "winit", "headless_gpu"])]
    drm: bool,

    /// Run in headless mode (no real display, for testing)
    #[arg(long, default_value_t = false, conflicts_with_all = ["winit", "headless_gpu"])]
    headless: bool,

    /// Run in GPU-accelerated offscreen headless mode (60Hz virtual output)
    #[arg(long, default_value_t = false, conflicts_with_all = ["winit", "headless"])]
    headless_gpu: bool,

    /// Run in winit nested mode (render into an existing window)
    #[arg(long, default_value_t = false, conflicts_with_all = ["headless", "headless_gpu"])]
    winit: bool,

    /// Wayland socket name (e.g. wayland-1 or custom test socket name)
    #[arg(long)]
    socket: Option<String>,

    /// Startup command to execute after compositor initialization (similar to dwl -s)
    #[arg(long, short = 's')]
    startup: Option<String>,

    /// Do not run ~/.local/bin/twm-autostart when no startup command is given
    #[arg(long, default_value_t = false)]
    no_autostart: bool,

    /// IPC socket path (overrides $XDG_RUNTIME_DIR/twm-ipc.sock)
    #[arg(long)]
    ipc_socket: Option<PathBuf>,

    /// Path to libtwm_shell.so (overrides $TWM_SHELL_LIB)
    #[arg(long)]
    shell_lib: Option<PathBuf>,

    /// Supervise `foot --server` for this compositor session
    #[arg(long, default_value_t = false)]
    foot_server: bool,

    /// Foot executable to supervise (overrides $TWM_FOOT_BIN)
    #[arg(long, default_value = "foot")]
    foot_bin: PathBuf,

    /// Log level (trace, debug, info, warn, error)
    #[arg(long, default_value = "info")]
    log_level: String,
}

// ---------------------------------------------------------------------------
// Global reload flag — set by SIGUSR1 signal handler
// ---------------------------------------------------------------------------

static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn request_quit() {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
}

extern "C" fn handle_sigusr1(_: libc::c_int) {
    RELOAD_REQUESTED.store(true, Ordering::SeqCst);
}

extern "C" fn handle_sigterm(_: libc::c_int) {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// FFI types — must match twm-shell ABI exactly
// ---------------------------------------------------------------------------

/// Opaque handle to the shell's internal state.
#[repr(C)]
pub struct ShellHandle {
    _private: [u8; 0],
}

/// Serialised state passed across a reload boundary.
#[repr(C)]
pub struct HandoffState {
    _private: [u8; 0],
}

/// Host-side state pointer forwarded into the shell.
#[repr(C)]
pub struct HostState {
    /// Backend mode: 0 = DRM, 1 = headless, 2 = winit
    pub backend_mode: u32,
    /// Wayland display socket path (kept alive across reloads by host)
    pub wayland_socket: *const libc::c_char,
    /// IPC socket path ($XDG_RUNTIME_DIR/twm-ipc.sock)
    pub ipc_socket: *const libc::c_char,
    pub request_quit: Option<extern "C" fn()>,
}

// ---------------------------------------------------------------------------
// FFI function pointer types
// ---------------------------------------------------------------------------

type FnInit = unsafe extern "C" fn(host_state: *mut HostState) -> *mut ShellHandle;
type FnTick = unsafe extern "C" fn(handle: *mut ShellHandle);
type FnHandoff = unsafe extern "C" fn(handle: *mut ShellHandle) -> *mut HandoffState;
type FnResume = unsafe extern "C" fn(state: *mut HandoffState) -> *mut ShellHandle;
type FnDrop = unsafe extern "C" fn(handle: *mut ShellHandle);
type FnDropHandoff = unsafe extern "C" fn(state: *mut HandoffState);
type FnCancelHandoff = unsafe extern "C" fn(handle: *mut ShellHandle);
type FnAbiVersion = unsafe extern "C" fn() -> u64;

// ---------------------------------------------------------------------------
// Shell library wrapper
// ---------------------------------------------------------------------------

struct ShellLib {
    /// SAFETY: `_lib` must outlive all function pointers derived from it.
    _lib: Library,
    init: FnInit,
    tick: FnTick,
    handoff: FnHandoff,
    resume: FnResume,
    drop_shell: FnDrop,
    drop_handoff: FnDropHandoff,
    cancel_handoff: FnCancelHandoff,
    abi_version: Option<FnAbiVersion>,
}

impl ShellLib {
    fn load(path: &PathBuf) -> Result<Self> {
        info!("Loading shell library: {}", path.display());
        // SAFETY: We control the library and its ABI.
        // We open with RTLD_NODELETE so that existing callbacks and heap allocations
        // in previous generations remain safe while reloading.
        let lib = unsafe {
            libloading::os::unix::Library::open(Some(path), libc::RTLD_LAZY | libc::RTLD_NODELETE)
                .map(libloading::Library::from)
                .with_context(|| format!("Failed to open {}", path.display()))?
        };
        // SAFETY: symbols are looked up by exact name and cast to matching fn types.
        let init: FnInit = unsafe {
            *lib.get::<FnInit>(b"twm_shell_init\0")
                .context("symbol twm_shell_init not found")?
        };
        let tick: FnTick = unsafe {
            *lib.get::<FnTick>(b"twm_shell_tick\0")
                .context("symbol twm_shell_tick not found")?
        };
        let handoff: FnHandoff = unsafe {
            *lib.get::<FnHandoff>(b"twm_shell_handoff\0")
                .context("symbol twm_shell_handoff not found")?
        };
        let resume: FnResume = unsafe {
            *lib.get::<FnResume>(b"twm_shell_resume\0")
                .context("symbol twm_shell_resume not found")?
        };
        let drop_shell: FnDrop = unsafe {
            *lib.get::<FnDrop>(b"twm_shell_drop\0")
                .context("symbol twm_shell_drop not found")?
        };
        let drop_handoff: FnDropHandoff = unsafe {
            *lib.get::<FnDropHandoff>(b"twm_shell_drop_handoff\0")
                .context("symbol twm_shell_drop_handoff not found")?
        };
        let cancel_handoff: FnCancelHandoff = unsafe {
            *lib.get::<FnCancelHandoff>(b"twm_shell_cancel_handoff\0")
                .context("symbol twm_shell_cancel_handoff not found")?
        };
        let abi_version: Option<FnAbiVersion> = unsafe {
            lib.get::<FnAbiVersion>(b"twm_shell_abi_version\0")
                .ok()
                .map(|sym| *sym)
        };

        Ok(ShellLib {
            _lib: lib,
            init,
            tick,
            handoff,
            resume,
            drop_shell,
            drop_handoff,
            cancel_handoff,
            abi_version,
        })
    }
}

// ---------------------------------------------------------------------------
// Supervisor — manages the library lifecycle
// ---------------------------------------------------------------------------

struct Supervisor {
    lib_path: PathBuf,
    host_state: Box<HostState>,
    wayland_socket_cstr: std::ffi::CString,
    ipc_socket_cstr: std::ffi::CString,
    stage_dir: PathBuf,
    generation: u64,
    foot: FootDaemon,
    startup_cmd: Option<String>,
    wayland_display_value: String,
    parent_wayland_display: Option<std::ffi::OsString>,
    parent_session_type: Option<std::ffi::OsString>,
    run_autostart: bool,
}

#[derive(serde::Serialize, Clone)]
struct FootStatus {
    status: String,
    pid: Option<u32>,
    restart_count: u64,
    uptime_seconds: u64,
    enabled: bool,
    binary: String,
    memory_rss_kib: Option<u64>,
    backend_tick_latencies_us: LatencySummary,
    frame_drops: u64,
    host_rss_kib: Option<u64>,
}

#[derive(serde::Serialize, Clone)]
struct LatencySummary {
    min: u64,
    avg: u64,
    p99: u64,
    samples: usize,
}

struct FootDaemon {
    enabled: bool,
    binary: PathBuf,
    child: Option<Child>,
    started: Option<Instant>,
    restarts: u64,
    status_path: PathBuf,
    control_path: PathBuf,
    retry_at: Instant,
    status_written_at: Instant,
    frame_latencies_us: std::collections::VecDeque<u64>,
    frame_drops: u64,
}

impl FootDaemon {
    fn new(enabled: bool, binary: PathBuf, ipc_path: &str) -> Self {
        Self {
            enabled,
            binary,
            child: None,
            started: None,
            restarts: 0,
            status_path: PathBuf::from(format!("{ipc_path}.foot.json")),
            control_path: PathBuf::from(format!("{ipc_path}.foot.command")),
            retry_at: Instant::now(),
            status_written_at: Instant::now() - Duration::from_secs(10),
            frame_latencies_us: std::collections::VecDeque::with_capacity(600),
            frame_drops: 0,
        }
    }

    fn command(&mut self, action: &str) {
        match action {
            "start" => {
                self.enabled = true;
                self.retry_at = Instant::now();
                self.status_written_at = Instant::now() - Duration::from_secs(20);
            }
            "stop" => {
                self.enabled = false;
                self.terminate();
                self.status_written_at = Instant::now() - Duration::from_secs(20);
            }
            "restart" => {
                self.enabled = true;
                self.terminate();
                self.retry_at = Instant::now();
                self.status_written_at = Instant::now() - Duration::from_secs(20);
            }
            _ => {}
        }
    }

    fn terminate(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(child.id() as i32),
                Signal::SIGTERM,
            );
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    self.started = None;
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.started = None;
    }

    fn tick(&mut self) {
        if let Ok(action) = std::fs::read_to_string(&self.control_path) {
            let _ = std::fs::remove_file(&self.control_path);
            self.command(action.trim());
        }
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.child = None;
                    self.started = None;
                }
                Ok(None) => {}
                Err(e) => {
                    warn!("Failed checking foot server process: {e}");
                    self.child = None;
                    self.started = None;
                }
            }
        }
        if self.enabled && self.child.is_none() && Instant::now() >= self.retry_at {
            match Command::new(&self.binary)
                .arg("--server")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => {
                    info!("Started foot server (pid {})", child.id());
                    self.child = Some(child);
                    self.started = Some(Instant::now());
                    self.restarts += 1;
                }
                Err(e) => {
                    warn!("Could not start foot server {}: {e}", self.binary.display());
                    self.retry_at = Instant::now() + Duration::from_secs(2);
                }
            }
        }
        // Status is consumed by control clients; write immediately on first tick or
        // when enabled/commanded, otherwise avoid waking disk I/O every second.
        let min_interval = if self.enabled {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(10)
        };
        if self.status_written_at.elapsed() < min_interval {
            return;
        }
        self.status_written_at = Instant::now();
        let status = self.snapshot();
        if let Ok(data) = serde_json::to_vec(&status) {
            let temp = self.status_path.with_extension("tmp");
            if std::fs::write(&temp, data).is_ok() {
                let _ = std::fs::rename(temp, &self.status_path);
            }
        }
    }

    fn record_backend_tick(&mut self, latency: Duration) {
        let latency_us = latency.as_micros().min(u64::MAX as u128) as u64;
        if self.frame_latencies_us.len() >= 600 {
            self.frame_latencies_us.pop_front();
        }
        self.frame_latencies_us.push_back(latency_us);
    }

    #[allow(dead_code)]
    fn record_frame_deadline_miss(&mut self) {
        self.frame_drops = self.frame_drops.saturating_add(1);
    }

    fn snapshot(&self) -> FootStatus {
        let pid = self.child.as_ref().map(Child::id);
        let mut samples: Vec<u64> = self.frame_latencies_us.iter().copied().collect();
        samples.sort_unstable();
        let backend_tick_latencies_us = LatencySummary {
            min: samples.first().copied().unwrap_or(0),
            avg: if samples.is_empty() {
                0
            } else {
                samples.iter().sum::<u64>() / samples.len() as u64
            },
            p99: samples
                .get(samples.len().saturating_sub(1).saturating_mul(99) / 100)
                .copied()
                .unwrap_or(0),
            samples: samples.len(),
        };
        FootStatus {
            status: if pid.is_some() { "running" } else { "stopped" }.into(),
            pid,
            restart_count: self.restarts,
            uptime_seconds: self.started.map(|at| at.elapsed().as_secs()).unwrap_or(0),
            enabled: self.enabled,
            binary: self.binary.display().to_string(),
            memory_rss_kib: pid.and_then(process_rss_kib),
            backend_tick_latencies_us,
            frame_drops: self.frame_drops,
            host_rss_kib: process_rss_kib(std::process::id()),
        }
    }
}

impl Drop for FootDaemon {
    fn drop(&mut self) {
        self.terminate();
        let _ = std::fs::remove_file(&self.status_path);
        let _ = std::fs::remove_file(&self.control_path);
    }
}

fn process_rss_kib(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages = stat.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(pages.saturating_mul(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0) as u64) / 1024)
}

impl Supervisor {
    fn new(
        lib_path: PathBuf,
        backend_mode: u32,
        socket: Option<String>,
        ipc_socket: Option<PathBuf>,
        foot_server: bool,
        foot_bin: PathBuf,
        startup_cmd: Option<String>,
    ) -> Result<Self> {
        let xdg = env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
            let fallback = format!("/tmp/twm-{}", unsafe { libc::getuid() });
            let _ = std::fs::create_dir_all(&fallback);
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&fallback, std::fs::Permissions::from_mode(0o700));
            fallback
        });
        let stage_dir = {
            let dir = PathBuf::from(format!("/tmp/twm-stage-{}", unsafe { libc::getuid() }));
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                        .with_context(|| {
                            format!("failed to set permissions on {}", dir.display())
                        })?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = std::fs::symlink_metadata(&dir).with_context(|| {
                        format!("failed to inspect staging directory {}", dir.display())
                    })?;
                    if !meta.file_type().is_dir() {
                        return Err(anyhow!(
                            "staging path exists and is not a directory: {}",
                            dir.display()
                        ));
                    }
                    if meta.uid() != unsafe { libc::getuid() } {
                        return Err(anyhow!(
                            "staging directory {} is not owned by current user",
                            dir.display()
                        ));
                    }
                    if (meta.permissions().mode() & 0o077) != 0 {
                        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                            .with_context(|| {
                                format!(
                                    "failed to secure staging directory permissions on {}",
                                    dir.display()
                                )
                            })?;
                    }
                }
                Err(e) => {
                    return Err(anyhow!(
                        "failed to create staging directory {}: {e}",
                        dir.display()
                    ))
                }
            }
            // Clean up stale files from dead processes to prevent disk quota exhaustion
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                        if let Some(rest) = n
                            .strip_prefix("libtwm_shell_")
                            .and_then(|s| s.strip_suffix(".so"))
                        {
                            if let Some(pid_str) = rest.split('_').next() {
                                if let Ok(pid) = pid_str.parse::<u32>() {
                                    // Check if process is still running via /proc
                                    let proc_path =
                                        std::path::PathBuf::from(format!("/proc/{pid}"));
                                    if !proc_path.exists() {
                                        let _ = std::fs::remove_file(p);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            dir
        };
        let wayland_sock = if let Some(ref s) = socket {
            if s.contains('/') {
                s.clone()
            } else {
                format!("{}/{}", xdg, s)
            }
        } else {
            // S1 Fix: Never steal/unlink inherited WAYLAND_DISPLAY.
            // When --socket is omitted, choose a dedicated socket name (or TWM_WAYLAND_DISPLAY)
            // to avoid unlinking an existing parent compositor's socket.
            if let Ok(s) = env::var("TWM_WAYLAND_DISPLAY") {
                if s.contains('/') {
                    s
                } else {
                    format!("{}/{}", xdg, s)
                }
            } else {
                format!("{}/wayland-twm", xdg)
            }
        };
        let ipc_sock = if let Some(ref p) = ipc_socket {
            p.to_string_lossy().to_string()
        } else {
            env::var("TWM_IPC_SOCKET").unwrap_or_else(|_| format!("{}/twm-ipc.sock", xdg))
        };

        // Export WAYLAND_DISPLAY and TWM_IPC_SOCKET so child processes can connect.
        // S3 Fix: export the full path if the socket resides outside XDG_RUNTIME_DIR,
        // or just the socket name if it resides inside XDG_RUNTIME_DIR.
        let xdg_prefix = format!("{}/", xdg);
        let wayland_display_val = if let Some(rel) = wayland_sock.strip_prefix(&xdg_prefix) {
            rel.to_string()
        } else {
            wayland_sock.clone()
        };
        env::set_var("TWM_IPC_SOCKET", &ipc_sock);

        let wayland_socket_cstr = std::ffi::CString::new(wayland_sock)
            .context("wayland socket path contains null byte")?;
        let ipc_socket_cstr =
            std::ffi::CString::new(ipc_sock).context("ipc socket path contains null byte")?;

        let mut host_state = Box::new(HostState {
            backend_mode,
            wayland_socket: std::ptr::null(),
            ipc_socket: std::ptr::null(),
            request_quit: Some(request_quit),
        });
        host_state.wayland_socket = wayland_socket_cstr.as_ptr();
        host_state.ipc_socket = ipc_socket_cstr.as_ptr();
        let foot = FootDaemon::new(foot_server, foot_bin, &ipc_socket_cstr.to_string_lossy());

        Ok(Supervisor {
            lib_path,
            host_state,
            wayland_socket_cstr,
            ipc_socket_cstr,
            stage_dir,
            generation: 0,
            foot,
            startup_cmd,
            run_autostart: true,
            wayland_display_value: wayland_display_val,
            parent_wayland_display: env::var_os("WAYLAND_DISPLAY"),
            parent_session_type: env::var_os("XDG_SESSION_TYPE"),
        })
    }

    fn initialize_shell(&mut self, library: &ShellLib) -> *mut ShellHandle {
        // Initialize nested Winit while the parent display variables are still
        // visible. Export our own socket only after Winit has connected to it.
        match self.parent_wayland_display.as_ref() {
            Some(value) => env::set_var("WAYLAND_DISPLAY", value),
            None => env::remove_var("WAYLAND_DISPLAY"),
        }
        match self.parent_session_type.as_ref() {
            Some(value) => env::set_var("XDG_SESSION_TYPE", value),
            None => env::remove_var("XDG_SESSION_TYPE"),
        }
        let handle = unsafe { (library.init)(self.host_state.as_mut() as *mut HostState) };
        env::set_var("WAYLAND_DISPLAY", &self.wayland_display_value);
        env::set_var("XDG_SESSION_TYPE", "wayland");
        handle
    }

    /// Load a new shell library generation.
    ///
    /// Copies the .so to a unique path per generation so glibc dlopen does
    /// not deduplicate and return the already-loaded shared object.
    fn load_shell(&mut self) -> Result<ShellLib> {
        self.generation += 1;
        let tmp_path = self.stage_dir.join(format!(
            "libtwm_shell_{}_{}.so",
            std::process::id(),
            self.generation
        ));
        let _ = std::fs::remove_file(&tmp_path);
        std::fs::copy(&self.lib_path, &tmp_path).with_context(|| {
            format!(
                "failed to copy {} to {}",
                self.lib_path.display(),
                tmp_path.display()
            )
        })?;
        ShellLib::load(&tmp_path)
    }

    /// Run the main event loop.
    fn run(&mut self, mut backend: backend::BackendHandle) -> Result<()> {
        // Keep socket pointer stable
        self.host_state.wayland_socket = self.wayland_socket_cstr.as_ptr();
        self.host_state.ipc_socket = self.ipc_socket_cstr.as_ptr();

        let mut shell_lib = Some(self.load_shell()?);
        let mut handle: *mut ShellHandle = self.initialize_shell(shell_lib.as_ref().unwrap());
        if handle.is_null() {
            return Err(anyhow!("twm_shell_init returned null"));
        }
        info!("Shell initialized. Entering event loop.");

        let mut startup_child: Option<std::process::Child> = None;
        let startup_cmd = self.startup_cmd.clone();

        if let Some(ref cmd) = startup_cmd {
            info!("Running startup command: {}", cmd);
            match std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(cmd)
                .stdin(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => {
                    startup_child = Some(child);
                }
                Err(e) => {
                    warn!("Failed to spawn startup command {}: {}", cmd, e);
                }
            }
        }

        let mut foot_check_at = Instant::now() - Duration::from_secs(1);

        loop {
            let tick_started = Instant::now();
            if foot_check_at.elapsed() >= Duration::from_millis(50) {
                foot_check_at = Instant::now();
                self.foot.tick();
                if let Some(ref mut child) = startup_child {
                    if let Ok(Some(_)) = child.try_wait() {
                        startup_child = None;
                    }
                }
            }
            // Check quit
            if QUIT_REQUESTED.load(Ordering::SeqCst) {
                info!("SIGTERM received — shutting down.");
                break;
            }

            // Hot-reload?
            if RELOAD_REQUESTED.swap(false, Ordering::SeqCst) {
                info!("SIGUSR1 received — beginning hot-reload.");
                let old_lib = shell_lib.take().unwrap();
                match self.hot_reload(old_lib, handle) {
                    Ok((new_lib, new_handle)) => {
                        shell_lib = Some(new_lib);
                        handle = new_handle;
                    }
                    Err(e) => {
                        error!("Hot-reload failed: {e}; re-initialising fresh shell.");
                        let fresh_lib = self.load_shell()?;
                        let fresh_handle = self.initialize_shell(&fresh_lib);
                        if fresh_handle.is_null() {
                            return Err(anyhow!(
                                "Failed to initialize fresh shell after reload failure"
                            ));
                        }
                        handle = fresh_handle;
                        shell_lib = Some(fresh_lib);
                    }
                }
            }

            // Drive backend frame
            let frame_started = Instant::now();
            backend.tick();
            self.foot.record_backend_tick(frame_started.elapsed());

            // Tick the shell (all backends block efficiently inside calloop)
            unsafe { (shell_lib.as_ref().unwrap().tick)(handle) };

            let _ = tick_started;
        }

        if let Some(mut child) = startup_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }

        // Cleanup
        let lib = shell_lib.take().unwrap();
        unsafe { (lib.drop_shell)(handle) };
        info!("Shell dropped. Exiting.");
        Ok(())
    }

    /// Perform a zero-downtime hot-reload.
    ///
    /// Takes ownership of the old library and handle. On success returns
    /// (new_lib, new_handle). On failure, restores a live handle using the
    /// old library (which is also returned) so the caller can keep running.
    fn hot_reload(
        &mut self,
        old_lib: ShellLib,
        old_handle: *mut ShellHandle,
    ) -> Result<(ShellLib, *mut ShellHandle)> {
        // Step 1: serialise state from the old shell
        let handoff: *mut HandoffState = unsafe { (old_lib.handoff)(old_handle) };
        if handoff.is_null() {
            warn!("twm_shell_handoff returned null; keeping old shell.");
            return Ok((old_lib, old_handle));
        }
        info!("State handed off; loading new shell library.");

        // Step 2: load new library (old lib still alive until we drop it)
        let new_lib = match self.load_shell() {
            Ok(l) => l,
            Err(e) => {
                error!("Failed to load new shell library: {e}; keeping old shell.");
                // S2: Drop handoff and restore old handle's normal shutdown state
                unsafe { (old_lib.drop_handoff)(handoff) };
                unsafe { (old_lib.cancel_handoff)(old_handle) };
                return Ok((old_lib, old_handle));
            }
        };

        // Step 2b: verify hot-reload ABI compatibility BEFORE tearing down old_handle.
        let old_abi = old_lib.abi_version.map(|f| unsafe { f() });
        let new_abi = new_lib.abi_version.map(|f| unsafe { f() });
        if old_abi != new_abi || old_abi.is_none() {
            error!(
                "Hot-reload aborted due to shell ABI mismatch (old={old_abi:?}, new={new_abi:?}); keeping old shell."
            );
            unsafe { (old_lib.drop_handoff)(handoff) };
            unsafe { (old_lib.cancel_handoff)(old_handle) };
            drop(new_lib);
            return Ok((old_lib, old_handle));
        }

        // Step 3: drop old handle then old library (unloads old .so & stops old IPC server)
        // This ensures the old socket is cleaned up BEFORE the new shell resumes and binds!
        unsafe { (old_lib.drop_shell)(old_handle) };
        drop(old_lib);

        // Step 4: resume in new library (consumes handoff pointer and starts new IPC server)
        let new_handle: *mut ShellHandle = unsafe { (new_lib.resume)(handoff) };
        if new_handle.is_null() {
            error!("twm_shell_resume returned null; aborting reload.");
            return Err(anyhow!("hot-reload resume failed"));
        }

        info!("Hot-reload complete.");
        Ok((new_lib, new_handle))
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        for gen in 1..=self.generation {
            let tmp_path =
                self.stage_dir
                    .join(format!("libtwm_shell_{}_{}.so", std::process::id(), gen));
            let _ = std::fs::remove_file(tmp_path);
        }
    }
}

fn find_default_shell_lib() -> PathBuf {
    if let Ok(mut exe) = env::current_exe() {
        exe.pop();
        let candidate = exe.join("libtwm_shell.so");
        if candidate.exists() {
            return candidate;
        }
        let lib_candidate = exe.join("../lib/libtwm_shell.so");
        if lib_candidate.exists() {
            return lib_candidate;
        }
    }
    if let Ok(home) = env::var("HOME") {
        let p = PathBuf::from(home).join(".local/lib/libtwm_shell.so");
        if p.exists() {
            return p;
        }
    }
    for candidate in [
        "libtwm_shell.so",
        "target/release/libtwm_shell.so",
        "target/debug/libtwm_shell.so",
    ] {
        let p = PathBuf::from(candidate);
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("libtwm_shell.so")
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> Result<()> {
    let args = Args::parse();

    // The shell is loaded as a separate cdylib and owns a separate `log`
    // logger instance. Pass the selected level through the process environment
    // so Smithay logs emitted from the shell use the same verbosity.
    env::set_var("TWM_LOG_LEVEL", &args.log_level);

    // Set up logging
    env_logger::Builder::new()
        .filter_level(args.log_level.parse().unwrap_or(log::LevelFilter::Info))
        .init();
    info!("Log level: {}", args.log_level);

    // Install signal handlers
    let sigusr1_action = SigAction::new(
        SigHandler::Handler(handle_sigusr1),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    let sigterm_action = SigAction::new(
        SigHandler::Handler(handle_sigterm),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    // SAFETY: handlers only write to atomics — async-signal-safe.
    unsafe {
        signal::sigaction(Signal::SIGUSR1, &sigusr1_action)
            .context("failed to install SIGUSR1 handler")?;
        signal::sigaction(Signal::SIGTERM, &sigterm_action)
            .context("failed to install SIGTERM handler")?;
    }

    // Determine backend mode
    let backend_mode = if args.drm {
        backend::BackendMode::Drm
    } else if args.headless_gpu {
        backend::BackendMode::HeadlessGpu
    } else if args.headless {
        backend::BackendMode::Headless
    } else if args.winit {
        backend::BackendMode::Winit
    } else {
        backend::BackendMode::Drm
    };
    info!("Starting twm-host in {:?} mode", backend_mode);
    install_panic_telemetry_hook(backend_mode);

    // Determine shell library path
    let lib_path = args
        .shell_lib
        .or_else(|| env::var("TWM_SHELL_LIB").ok().map(PathBuf::from))
        .unwrap_or_else(find_default_shell_lib);

    info!("Shell library path: {}", lib_path.display());

    // Initialise backend
    let backend = backend::init(backend_mode).context("backend init failed")?;

    // Run supervisor loop
    let mut supervisor = Supervisor::new(
        lib_path,
        backend_mode as u32,
        args.socket,
        args.ipc_socket,
        args.foot_server
            || env::var("TWM_FOOT_SERVER")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
        env::var_os("TWM_FOOT_BIN")
            .map(PathBuf::from)
            .unwrap_or(args.foot_bin),
        args.startup.or_else(|| env::var("TWM_STARTUP_CMD").ok()),
    )?;
    supervisor.run_autostart = false;
    let _ = args.no_autostart;

    supervisor.run(backend)
}

fn install_panic_telemetry_hook(backend_mode: backend::BackendMode) {
    let explicit = env::var("TWM_TELEMETRY").ok().map(|v| v.to_ascii_lowercase());
    let enabled = match explicit.as_deref() {
        Some("0" | "false" | "off" | "no") => false,
        Some("1" | "true" | "on" | "yes") => true,
        _ => matches!(backend_mode, backend::BackendMode::Drm | backend::BackendMode::Winit),
    };
    if !enabled {
        return;
    }
    let dir = env::var("TWM_TELEMETRY_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var("XDG_DATA_HOME")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|p| PathBuf::from(p).join("twm").join("telemetry"))
        })
        .or_else(|| {
            env::var("HOME")
                .ok()
                .map(|p| PathBuf::from(p).join(".local/share/twm/telemetry"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp/twm-telemetry"));

    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_string()
        };
        let chunk = serde_json::json!({
            "ts": ts,
            "session_id": format!("{ts}-{}", std::process::id()),
            "counts": { "feature.wm.panic": 1 },
            "layout_seconds": {},
            "latencies": {},
            "errors": [{
                "category": "panic",
                "message": format!("{loc}: {msg}"),
                "count": 1,
                "first_ts": ts,
                "last_ts": ts,
            }]
        });
        if std::fs::create_dir_all(&dir).is_ok() {
            let days = (ts / 86_400) as i64;
            let z = days + 719_468;
            let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
            let doe = (z - era * 146_097) as u64;
            let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
            let y = (yoe as i64) + era * 400;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = doy - (153 * mp + 2) / 5 + 1;
            let m = if mp < 10 { mp + 3 } else { mp - 9 };
            let year = if m <= 2 { y + 1 } else { y };
            let path = dir.join(format!("{year:04}-{m:02}-{d:02}.ndjson"));
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                use std::io::Write;
                let _ = writeln!(f, "{chunk}");
            }
        }
        prev(info);
    }));
}
