//! twm — Wayland compositor entry point & supervisor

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
use twm_shell::{BackendMode, ShellConfig, ShellHandle};

// ---------------------------------------------------------------------------
// CLI arguments
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "twm",
    about = "twm Wayland compositor",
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

    /// Do not run built-in session autostart helpers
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
    backend_mode: BackendMode,
    wayland_socket: String,
    ipc_socket: PathBuf,
    foot: FootDaemon,
    startup_cmd: Option<String>,
    wayland_display_value: String,
    parent_wayland_display: Option<std::ffi::OsString>,
    parent_session_type: Option<std::ffi::OsString>,
    run_autostart: bool,
}

struct FootDaemon {
    enabled: bool,
    binary: PathBuf,
    child: Option<Child>,
    retry_at: Instant,
    next_check_at: Instant,
}

impl FootDaemon {
    fn new(enabled: bool, binary: PathBuf) -> Self {
        let now = Instant::now();
        Self {
            enabled,
            binary,
            child: None,
            retry_at: now,
            next_check_at: now,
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
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[inline]
    fn tick(&mut self) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        if now < self.next_check_at {
            return;
        }
        self.next_check_at = now + Duration::from_secs(1);

        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.child = None;
                }
                Ok(None) => return,
                Err(e) => {
                    warn!("Failed checking foot server process: {e}");
                    self.child = None;
                }
            }
        }
        if self.child.is_none() && now >= self.retry_at {
            // Avoid spawning a duplicate server if a live socket already exists for this session.
            if let (Ok(xdg), Ok(disp)) = (env::var("XDG_RUNTIME_DIR"), env::var("WAYLAND_DISPLAY")) {
                let sock = PathBuf::from(xdg).join(format!("foot-{disp}.sock"));
                if sock.exists() && std::os::unix::net::UnixStream::connect(&sock).is_ok() {
                    return;
                }
            }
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
                }
                Err(e) => {
                    warn!("Could not start foot server {}: {e}", self.binary.display());
                    self.retry_at = now + Duration::from_secs(2);
                }
            }
        }
    }
}

impl Drop for FootDaemon {
    fn drop(&mut self) {
        self.terminate();
    }
}

impl Supervisor {
    fn new(
        backend_mode: BackendMode,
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
        let foot = FootDaemon::new(foot_server, foot_bin);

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
    fn run(&mut self) -> Result<()> {
        let quit_flag = Arc::new(AtomicBool::new(false));
        let mut shell = self.initialize_shell(Arc::clone(&quit_flag))?;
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

        let mut startup_check_at = Instant::now() + Duration::from_secs(1);

        loop {
            self.foot.tick();
            if let Some(ref mut child) = startup_child {
                let now = Instant::now();
                if now >= startup_check_at {
                    startup_check_at = now + Duration::from_secs(1);
                    if let Ok(Some(_)) = child.try_wait() {
                        startup_child = None;
                    }
                }
            }
            // Check quit
            if QUIT_REQUESTED.load(Ordering::Relaxed) || quit_flag.load(Ordering::Relaxed) {
                info!("Shutdown requested — exiting.");
                break;
            }

            // Drive compositor tick
            shell.tick();
        }

        if let Some(mut child) = startup_child.take() {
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
        BackendMode::Drm
    } else if args.headless_gpu {
        BackendMode::HeadlessGpu
    } else if args.headless {
        BackendMode::Headless
    } else if args.winit {
        BackendMode::Winit
    } else {
        BackendMode::Drm
    };
    info!("Starting twm in {:?} mode", backend_mode);
    install_panic_telemetry_hook(backend_mode);

    // Run supervisor loop
    let mut supervisor = Supervisor::new(
        backend_mode,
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
        && matches!(backend_mode, BackendMode::Drm | BackendMode::Winit);

    supervisor.run()
}

fn install_panic_telemetry_hook(backend_mode: BackendMode) {
    let explicit = env::var("TWM_TELEMETRY").ok().map(|v| v.to_ascii_lowercase());
    let enabled = match explicit.as_deref() {
        Some("0" | "false" | "off" | "no") => false,
        Some("1" | "true" | "on" | "yes") => true,
        _ => matches!(backend_mode, BackendMode::Drm | BackendMode::Winit),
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
