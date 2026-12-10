//! twm-host — Wayland compositor entry point & supervisor

use anyhow::{Context, Result};
use clap::Parser;
use log::{info, warn};
use nix::sys::signal::{self, SaFlags, SigAction, SigHandler, SigSet, Signal};
use std::{
    env,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use twm_shell::{ShellConfig, ShellHandle};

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
// Global quit flag — set by SIGTERM signal handler
// ---------------------------------------------------------------------------

static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_sigterm(_: libc::c_int) {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// Supervisor — manages the compositor lifecycle
// ---------------------------------------------------------------------------

struct Supervisor {
    backend_mode: u32,
    wayland_socket: String,
    ipc_socket: PathBuf,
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
        let foot = FootDaemon::new(foot_server, foot_bin, &ipc_sock);

        Ok(Supervisor {
            backend_mode,
            wayland_socket: wayland_sock,
            ipc_socket: PathBuf::from(ipc_sock),
            foot,
            startup_cmd,
            run_autostart: true,
            wayland_display_value: wayland_display_val,
            parent_wayland_display: env::var_os("WAYLAND_DISPLAY"),
            parent_session_type: env::var_os("XDG_SESSION_TYPE"),
        })
    }

    fn initialize_shell(&self, quit_flag: Arc<AtomicBool>) -> Result<ShellHandle> {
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
        let shell = ShellHandle::start(ShellConfig {
            backend_mode: self.backend_mode,
            wayland_socket: Some(self.wayland_socket.clone()),
            ipc_socket: Some(self.ipc_socket.clone()),
            quit_flag: Some(quit_flag),
        })?;
        env::set_var("WAYLAND_DISPLAY", &self.wayland_display_value);
        env::set_var("XDG_SESSION_TYPE", "wayland");
        Ok(shell)
    }

    /// Run the main event loop.
    fn run(&mut self, mut backend: backend::BackendHandle) -> Result<()> {
        let quit_flag = Arc::new(AtomicBool::new(false));
        let mut shell = self.initialize_shell(Arc::clone(&quit_flag))?;
        info!("Shell initialized. Entering event loop.");

        let mut startup_child: Option<std::process::Child> = None;
        let mut clip_watch_child: Option<std::process::Child> = None;
        let startup_cmd = self.startup_cmd.clone();

        if self.run_autostart {
            match Command::new("/bin/sh")
                .arg("-c")
                .arg("command -v wl-paste >/dev/null 2>&1 && command -v cliphist >/dev/null 2>&1 && exec wl-paste --watch cliphist store")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => {
                    info!("Started clipboard watcher (wl-paste --watch cliphist store)");
                    clip_watch_child = Some(child);
                }
                Err(e) => {
                    warn!("Failed to spawn clipboard watcher: {}", e);
                }
            }
        }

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
            if QUIT_REQUESTED.load(Ordering::SeqCst) || quit_flag.load(Ordering::SeqCst) {
                info!("Shutdown requested — exiting.");
                break;
            }

            // Drive backend frame
            let frame_started = Instant::now();
            backend.tick();
            self.foot.record_backend_tick(frame_started.elapsed());

            // Tick the shell (all backends block efficiently inside calloop)
            shell.tick();

            let _ = tick_started;
        }

        if let Some(mut child) = startup_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(mut child) = clip_watch_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }

        drop(shell);
        info!("Shell dropped. Exiting.");
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> Result<()> {
    let args = Args::parse();

    let level = args.log_level.parse().unwrap_or(log::LevelFilter::Info);
    twm_shell::init_logger(level);
    info!("Log level: {}", args.log_level);

    // Install SIGTERM handler
    let sigterm_action = SigAction::new(
        SigHandler::Handler(handle_sigterm),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    // SAFETY: handler only writes to an atomic — async-signal-safe.
    unsafe {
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

    // Initialise backend
    let backend = backend::init(backend_mode).context("backend init failed")?;

    // Run supervisor loop
    let mut supervisor = Supervisor::new(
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
    supervisor.run_autostart = !args.no_autostart
        && matches!(
            backend_mode,
            backend::BackendMode::Drm | backend::BackendMode::Winit
        );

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
