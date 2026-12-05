use anyhow::{anyhow, Context, Result};
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::tempfile;
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface,
    xdg_toplevel,
    xdg_wm_base,
};

static TEST_CLIENT_COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Binary discovery helpers
// ---------------------------------------------------------------------------

pub fn find_bin(name: &str) -> PathBuf {
    let env_var = format!("CARGO_BIN_EXE_{name}");
    if let Ok(p) = std::env::var(&env_var) {
        let path = PathBuf::from(p);
        if path.exists() {
            return path;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
            if dir.ends_with("target") {
                for profile in ["debug", "release"] {
                    let candidate = dir.join(profile).join(name);
                    if candidate.is_file() {
                        return candidate;
                    }
                }
                break;
            }
        }
    }
    let workspace_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/debug")
        .join(name);
    if workspace_candidate.is_file() {
        return workspace_candidate;
    }
    PathBuf::from(format!("target/debug/{name}"))
}

pub fn find_shell_lib() -> PathBuf {
    if let Ok(p) = std::env::var("TWM_SHELL_LIB") {
        let path = PathBuf::from(p);
        if path.exists() {
            return path;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1) {
            let candidate = dir.join("libtwm_shell.so");
            if candidate.is_file() {
                return candidate;
            }
            if dir.ends_with("target") {
                for profile in ["debug", "release"] {
                    let candidate = dir.join(profile).join("libtwm_shell.so");
                    if candidate.is_file() {
                        return candidate;
                    }
                }
                break;
            }
        }
    }
    let workspace_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/debug/libtwm_shell.so");
    if workspace_candidate.is_file() {
        return workspace_candidate;
    }
    PathBuf::from("target/debug/libtwm_shell.so")
}

// ---------------------------------------------------------------------------
// Host Process Harness
// ---------------------------------------------------------------------------

pub struct HostProcess {
    pub child: Child,
    pub wayland_sock_path: PathBuf,
    pub ipc_sock_path: PathBuf,
}

impl HostProcess {
    pub fn spawn() -> Result<Self> {
        Self::spawn_configured(None)
    }

    pub fn spawn_with_foot(binary: &std::path::Path) -> Result<Self> {
        Self::spawn_configured(Some(binary))
    }

    fn spawn_configured(foot_binary: Option<&std::path::Path>) -> Result<Self> {
        let id = TEST_CLIENT_COUNTER.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let wayland_sock_name = format!("twm-test-wl-{pid}-{id}.sock");
        let ipc_sock_path = PathBuf::from(format!("/tmp/twm-test-ipc-{pid}-{id}.sock"));
        let wayland_sock_path = PathBuf::from(format!("/tmp/{wayland_sock_name}"));

        let twm_host_bin = find_bin("twm-host");
        let shell_lib = find_shell_lib();

        assert!(
            twm_host_bin.exists(),
            "twm-host binary not found at {}",
            twm_host_bin.display()
        );
        assert!(
            shell_lib.exists(),
            "libtwm_shell.so not found at {}",
            shell_lib.display()
        );

        let mut command = Command::new(&twm_host_bin);
        command
            .arg("--headless")
            .arg("--socket")
            .arg(&wayland_sock_path)
            .arg("--ipc-socket")
            .arg(&ipc_sock_path)
            .arg("--shell-lib")
            .arg(&shell_lib)
            .arg("--log-level")
            .arg("debug")
            .arg("--no-autostart");
        if let Some(binary) = foot_binary {
            command.arg("--foot-server").arg("--foot-bin").arg(binary);
        }
        // The harness does not consume host logs while the test is running.
        // Piped debug output can fill the OS pipe and block the compositor in
        // the middle of an IPC request (especially across hot reloads).
        let child = command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn {}", twm_host_bin.display()))?;

        let host = HostProcess {
            child,
            wayland_sock_path: wayland_sock_path.clone(),
            ipc_sock_path: ipc_sock_path.clone(),
        };

        // Wait for sockets to be ready
        host.wait_for_ready(Duration::from_secs(5))?;

        Ok(host)
    }

    pub fn wait_for_ready(&self, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.ipc_sock_path.exists() && self.wayland_sock_path.exists() {
                if let Ok(mut stream) = UnixStream::connect(&self.ipc_sock_path) {
                    let req = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "ping",
                        "params": {}
                    });
                    use std::io::{BufRead, BufReader};
                    let line = format!("{}\n", serde_json::to_string(&req)?);
                    let _ = stream.write_all(line.as_bytes());
                    let _ = stream.flush();
                    let mut reader = BufReader::new(stream);
                    let mut resp = String::new();
                    if reader.read_line(&mut resp).is_ok() && !resp.is_empty() {
                        return Ok(());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(anyhow!(
            "twm-host failed to become ready within {:?} (ipc={}, wl={})",
            timeout,
            self.ipc_sock_path.display(),
            self.wayland_sock_path.display()
        ))
    }

    pub fn twmctl(&self, args: &[&str]) -> Result<serde_json::Value> {
        let twmctl_bin = find_bin("twmctl");
        let output = Command::new(&twmctl_bin)
            .arg("--socket")
            .arg(&self.ipc_sock_path)
            .args(args)
            .output()
            .with_context(|| format!("failed to execute twmctl at {}", twmctl_bin.display()))?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if !output.status.success() {
            return Err(anyhow!("twmctl {:?} failed: stderr={}", args, stderr));
        }

        let mut val: serde_json::Value = serde_json::from_str(&stdout)
            .with_context(|| format!("Failed to parse twmctl json output: '{stdout}'"))?;
        if let Some(res) = val.get_mut("result") {
            return Ok(res.take());
        }
        Ok(val)
    }

    pub fn reload(&self) -> Result<()> {
        let before = self.twmctl(&["get", "state"])?["reload_count"]
            .as_u64()
            .unwrap_or(0);
        let resp = self.twmctl(&["reload"])?;
        assert_eq!(resp["success"], true, "twmctl reload returned non-success");
        // The IPC socket is rebound during reload. Wait for the new shell
        // generation to answer instead of racing that short disconnect window.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(state) = self.twmctl(&["get", "state"]) {
                if state["reload_count"].as_u64().unwrap_or(0) > before {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(anyhow!("twm-host did not resume IPC after hot-reload"))
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.twmctl(&["quit"]);
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
            }
        }
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.ipc_sock_path);
        let _ = std::fs::remove_file(&self.wayland_sock_path);
        let lock_path = self.wayland_sock_path.with_extension("lock");
        let _ = std::fs::remove_file(&lock_path);
    }
}

// ---------------------------------------------------------------------------
// Synthetic Wayland Client
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub struct ClientState {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub wm_base: Option<xdg_wm_base::XdgWmBase>,
    pub shm: Option<wl_shm::WlShm>,
    pub base_surface: Option<wl_surface::WlSurface>,
    pub buffer: Option<wl_buffer::WlBuffer>,
    pub xdg_surface: Option<xdg_surface::XdgSurface>,
    pub toplevel: Option<xdg_toplevel::XdgToplevel>,
    pub configured: bool,
    pub closed: bool,
    pub auto_attach_buffer: bool,
    pub title: String,
    pub app_id: String,
    pub last_configure: Option<(i32, i32)>,
}

impl ClientState {
    pub fn new(title: &str, app_id: &str) -> Self {
        ClientState {
            compositor: None,
            wm_base: None,
            shm: None,
            base_surface: None,
            buffer: None,
            xdg_surface: None,
            toplevel: None,
            configured: false,
            closed: false,
            auto_attach_buffer: false,
            title: title.to_string(),
            app_id: app_id.to_string(),
            last_configure: None,
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event {
            match interface.as_str() {
                "wl_compositor" => {
                    let comp =
                        registry.bind::<wl_compositor::WlCompositor, _, _>(name, 1, qh, ());
                    let surf = comp.create_surface(qh, ());
                    state.base_surface = Some(surf);
                    state.compositor = Some(comp);
                }
                "xdg_wm_base" => {
                    let wm = registry.bind::<xdg_wm_base::XdgWmBase, _, _>(name, 1, qh, ());
                    state.wm_base = Some(wm);
                }
                "wl_shm" => {
                    let shm = registry.bind::<wl_shm::WlShm, _, _>(name, 1, qh, ());
                    state.shm = Some(shm);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for ClientState {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;

            if state.auto_attach_buffer {
                if let Some(ref buffer) = state.buffer {
                    if let Some(ref surf) = state.base_surface {
                        surf.attach(Some(buffer), 0, 0);
                        surf.commit();
                    }
                }
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                state.last_configure = Some((width, height));
            }
            xdg_toplevel::Event::Close => {
                state.closed = true;
            }
            _ => {}
        }
    }
}

// Ignore events from these protocol objects
delegate_noop!(ClientState: ignore wl_compositor::WlCompositor);
delegate_noop!(ClientState: ignore wl_surface::WlSurface);
delegate_noop!(ClientState: ignore wl_shm::WlShm);
delegate_noop!(ClientState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ClientState: ignore wl_buffer::WlBuffer);

pub struct SyntheticClient {
    pub conn: Connection,
    pub event_queue: wayland_client::EventQueue<ClientState>,
    pub state: ClientState,
}

impl SyntheticClient {
    pub fn connect_unmapped(socket_path: &PathBuf, title: &str, app_id: &str) -> Result<Self> {
        let stream = UnixStream::connect(socket_path)
            .with_context(|| format!("failed to connect to wayland socket {}", socket_path.display()))?;
        let conn = Connection::from_socket(stream)
            .context("failed to establish wayland Connection")?;

        let (state, event_queue) = {
            let state = ClientState::new(title, app_id);
            let event_queue = conn.new_event_queue();
            (state, event_queue)
        };

        let qh = event_queue.handle();
        let _display = conn.display();
        let _registry = conn.display().get_registry(&qh, ());

        conn.flush()?;

        let mut client = SyntheticClient {
            conn,
            event_queue,
            state,
        };

        // First roundtrip: receive globals
        client.roundtrip()?;

        let comp = client.state.compositor.as_ref().context("missing wl_compositor")?;
        let wm = client.state.wm_base.as_ref().context("missing xdg_wm_base")?;
        let shm = client.state.shm.as_ref().context("missing wl_shm")?;

        let base_surface = comp.create_surface(&qh, ());
        let xdg_surface = wm.get_xdg_surface(&base_surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());

        toplevel.set_title(title.to_string());
        toplevel.set_app_id(app_id.to_string());

        client.state.base_surface = Some(base_surface.clone());

        // Allocate a minimal shared memory buffer (64x64 ARGB8888)
        let width = 64i32;
        let height = 64i32;
        let stride = width * 4;
        let size = stride * height;

        let mut tmp_file = tempfile().context("failed to create tempfile for shm")?;
        let pixel_bytes = vec![0xFFu8; size as usize];
        tmp_file.write_all(&pixel_bytes)?;
        tmp_file.flush()?;

        let pool = shm.create_pool(tmp_file.as_fd(), size, &qh, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        );

        client.state.buffer = Some(buffer.clone());
        client.state.xdg_surface = Some(xdg_surface);
        client.state.toplevel = Some(toplevel);

        // Initial surface commit triggers XDG configure
        base_surface.commit();
        client.conn.flush()?;

        // Second roundtrip: process configure
        client.roundtrip()?;

        Ok(client)
    }

    pub fn connect_and_map(socket_path: &PathBuf, title: &str, app_id: &str) -> Result<Self> {
        let mut client = Self::connect_unmapped(socket_path, title, app_id)?;
        client.attach_buffer()?;
        Ok(client)
    }

    pub fn attach_buffer(&mut self) -> Result<()> {
        let base_surface = self.state.base_surface.as_ref().unwrap();
        let buffer = self.state.buffer.as_ref().unwrap();
        base_surface.attach(Some(buffer), 0, 0);
        base_surface.commit();
        self.conn.flush()?;
        self.roundtrip()?;
        Ok(())
    }

    pub fn detach_buffer(&mut self) -> Result<()> {
        let base_surface = self.state.base_surface.as_ref().unwrap();
        base_surface.attach(None, 0, 0);
        base_surface.commit();
        self.conn.flush()?;
        self.roundtrip()?;
        Ok(())
    }

    pub fn roundtrip(&mut self) -> Result<()> {
        self.event_queue
            .roundtrip(&mut self.state)
            .map_err(|e| anyhow!("client roundtrip failed: {e}"))?;
        Ok(())
    }

    pub fn unmap_and_close(&mut self) -> Result<()> {
        if let Some(toplevel) = self.state.toplevel.take() {
            toplevel.destroy();
        }
        if let Some(xdg_surface) = self.state.xdg_surface.take() {
            xdg_surface.destroy();
        }
        if let Some(surface) = self.state.base_surface.take() {
            surface.destroy();
        }
        self.conn.flush()?;
        let _ = self.event_queue.roundtrip(&mut self.state);
        Ok(())
    }
}
