use anyhow::{anyhow, Context, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::{tempfile, TempDir};
use wayland_client::{
    delegate_noop,
    protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface},
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

// ---------------------------------------------------------------------------
// Polling helper
// ---------------------------------------------------------------------------

pub fn wait_until<F>(timeout: Duration, mut pred: F) -> bool
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if pred() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn wait_until_ok<T, F>(timeout: Duration, desc: &str, mut pred: F) -> Result<T>
where
    F: FnMut() -> Result<Option<T>>,
{
    let deadline = Instant::now() + timeout;
    let mut last_err = None;
    loop {
        match pred() {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {}
            Err(e) => last_err = Some(e),
        }
        if Instant::now() >= deadline {
            return match last_err {
                Some(e) => Err(anyhow!("timed out waiting for {desc} after {timeout:?}: {e}")),
                None => Err(anyhow!("timed out waiting for {desc} after {timeout:?}")),
            };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// Binary discovery
// ---------------------------------------------------------------------------

pub fn find_bin(name: &str) -> PathBuf {
    let env_var = format!("CARGO_BIN_EXE_{name}");
    if let Ok(p) = std::env::var(&env_var) {
        let path = PathBuf::from(p);
        if path.is_file() {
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/debug")
        .join(name)
}

// ---------------------------------------------------------------------------
// Host Process Harness
// ---------------------------------------------------------------------------

pub struct HostProcess {
    pub child: Child,
    pub temp_dir: TempDir,
    pub wayland_sock_path: PathBuf,
    pub ipc_sock_path: PathBuf,
    stderr_path: PathBuf,
}

impl HostProcess {
    pub fn spawn() -> Result<Self> {
        Self::spawn_with_env(&[])
    }

    pub fn spawn_with_env(envs: &[(&str, &str)]) -> Result<Self> {
        let temp_dir = tempfile::tempdir().context("failed to create test tempdir")?;
        let wayland_sock_path = temp_dir.path().join("wl.sock");
        let ipc_sock_path = temp_dir.path().join("ipc.sock");
        let stderr_path = temp_dir.path().join("twm.stderr.log");

        let twm_bin = find_bin("twm");
        if !twm_bin.is_file() {
            return Err(anyhow!(
                "twm binary not found at {} (build workspace binaries first)",
                twm_bin.display()
            ));
        }

        let stderr_file = File::create(&stderr_path)
            .with_context(|| format!("failed to create stderr log at {}", stderr_path.display()))?;

        let mut command = Command::new(&twm_bin);
        command
            .arg("--headless")
            .arg("--socket")
            .arg(&wayland_sock_path)
            .arg("--ipc-socket")
            .arg(&ipc_sock_path)
            .arg("--log-level")
            .arg("info")
            .arg("--no-autostart")
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file));

        for (k, v) in envs {
            command.env(k, v);
        }

        let child = command
            .spawn()
            .with_context(|| format!("failed to spawn {}", twm_bin.display()))?;

        let mut host = HostProcess {
            child,
            temp_dir,
            wayland_sock_path,
            ipc_sock_path,
            stderr_path,
        };

        if let Err(e) = host.wait_for_ready(Duration::from_secs(5)) {
            let stderr = host.dump_stderr();
            return Err(anyhow!("{e}\n--- twm stderr ---\n{stderr}"));
        }

        Ok(host)
    }

    pub fn dump_stderr(&self) -> String {
        std::fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    pub fn temp_path(&self, name: &str) -> PathBuf {
        self.temp_dir.path().join(name)
    }

    pub fn wait_for_ready(&mut self, timeout: Duration) -> Result<()> {
        let ready = wait_until(timeout, || {
            if let Ok(Some(_)) = self.child.try_wait() {
                return true;
            }
            if !self.ipc_sock_path.exists() || !self.wayland_sock_path.exists() {
                return false;
            }
            self.rpc("ping", serde_json::json!({})).is_ok()
        });
        if let Ok(Some(status)) = self.child.try_wait() {
            return Err(anyhow!("twm exited prematurely with status {status}"));
        }
        if !ready {
            return Err(anyhow!(
                "twm failed to become ready within {timeout:?} (ipc={}, wl={})",
                self.ipc_sock_path.display(),
                self.wayland_sock_path.display()
            ));
        }
        Ok(())
    }

    pub fn connect_ipc(&self) -> Result<UnixStream> {
        let stream = UnixStream::connect(&self.ipc_sock_path).with_context(|| {
            format!(
                "failed to connect to ipc socket {}",
                self.ipc_sock_path.display()
            )
        })?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        Ok(stream)
    }

    /// Send a JSON-RPC request directly over UnixStream and return the full response object.
    pub fn rpc_raw(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        let mut stream = self.connect_ipc()?;
        send_recv(&mut stream, method, params)
    }

    /// Send a JSON-RPC request directly over UnixStream and unwrap `result`.
    pub fn rpc(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        let mut val = self.rpc_raw(method, params)?;
        if let Some(err) = val.get("error") {
            return Err(anyhow!("IPC {method} returned error: {err}"));
        }
        if let Some(res) = val.get_mut("result") {
            return Ok(res.take());
        }
        Ok(val)
    }

    /// Convenience helper to execute the `twmctl` CLI binary (for CLI smoke tests).
    pub fn twmctl_cli(&self, args: &[&str]) -> Result<serde_json::Value> {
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
            return Err(anyhow!("twmctl {args:?} failed: stderr={stderr}"));
        }

        let mut val: serde_json::Value = serde_json::from_str(&stdout)
            .with_context(|| format!("failed to parse twmctl json output: '{stdout}'"))?;
        if let Some(res) = val.get_mut("result") {
            return Ok(res.take());
        }
        Ok(val)
    }
}

pub fn send_recv(
    stream: &mut UnixStream,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    let mut line = serde_json::to_string(&request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut resp_line = String::new();
    let n = reader.read_line(&mut resp_line)?;
    if n == 0 {
        return Err(anyhow!("unexpected EOF waiting for response to {method}"));
    }
    let val: serde_json::Value = serde_json::from_str(&resp_line)
        .with_context(|| format!("invalid JSON response for {method}: '{resp_line}'"))?;
    Ok(val)
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.rpc("quit", serde_json::json!({}));
            let exited = wait_until(Duration::from_secs(2), || {
                matches!(self.child.try_wait(), Ok(Some(_)))
            });
            if !exited {
                let _ = self.child.kill();
            }
        }
        let _ = self.child.wait();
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
                if let (Some(buffer), Some(surf)) =
                    (state.buffer.as_ref(), state.base_surface.as_ref())
                {
                    surf.attach(Some(buffer), 0, 0);
                    surf.commit();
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
    pub fn connect_unmapped(socket_path: &Path, title: &str, app_id: &str) -> Result<Self> {
        let stream = UnixStream::connect(socket_path).with_context(|| {
            format!(
                "failed to connect to wayland socket {}",
                socket_path.display()
            )
        })?;
        let conn =
            Connection::from_socket(stream).context("failed to establish wayland Connection")?;

        let state = ClientState::new(title, app_id);
        let event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        conn.flush()?;

        let mut client = SyntheticClient {
            conn,
            event_queue,
            state,
        };

        client.roundtrip()?;

        let comp = client
            .state
            .compositor
            .as_ref()
            .context("missing wl_compositor")?;
        let wm = client.state.wm_base.as_ref().context("missing xdg_wm_base")?;
        let shm = client.state.shm.as_ref().context("missing wl_shm")?;

        let base_surface = comp.create_surface(&qh, ());
        let xdg_surface = wm.get_xdg_surface(&base_surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());

        toplevel.set_title(title.to_string());
        toplevel.set_app_id(app_id.to_string());

        client.state.base_surface = Some(base_surface.clone());

        let width = 64i32;
        let height = 64i32;
        let stride = width * 4;
        let size = stride * height;

        let mut tmp_file = tempfile().context("failed to create tempfile for shm")?;
        tmp_file.write_all(&vec![0xFFu8; size as usize])?;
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

        client.state.buffer = Some(buffer);
        client.state.xdg_surface = Some(xdg_surface);
        client.state.toplevel = Some(toplevel);

        base_surface.commit();
        client.conn.flush()?;
        client.roundtrip()?;

        Ok(client)
    }

    pub fn connect_and_map(socket_path: &Path, title: &str, app_id: &str) -> Result<Self> {
        let mut client = Self::connect_unmapped(socket_path, title, app_id)?;
        client.attach_buffer()?;
        Ok(client)
    }

    pub fn attach_buffer(&mut self) -> Result<()> {
        let base_surface = self
            .state
            .base_surface
            .as_ref()
            .context("missing base_surface")?;
        let buffer = self.state.buffer.as_ref().context("missing buffer")?;
        base_surface.attach(Some(buffer), 0, 0);
        base_surface.commit();
        self.conn.flush()?;
        self.roundtrip()?;
        Ok(())
    }

    pub fn detach_buffer(&mut self) -> Result<()> {
        let base_surface = self
            .state
            .base_surface
            .as_ref()
            .context("missing base_surface")?;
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
