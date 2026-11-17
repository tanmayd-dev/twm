// tests/src/test_headless_clients.rs
//
// Autonomous Headless Integration Test Harness for Milestone 2.
//
// Verifies:
// 1. Spawning `twm-host --headless --socket <test-sock-name> --ipc-socket <test-ipc-sock>`
// 2. Synthetic client connects, binds globals, commits buffer, and maps XDG toplevel
// 3. `twmctl get state` shows active output and compositor status
// 4. `twmctl get windows` lists synthetic client with correct title, app_id, geometry
// 5. Zero-downtime hot reload (`twmctl reload` / `SIGUSR1`) keeps synthetic client connected
// 6. Window unmap / client close event updates window list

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

fn find_bin(name: &str) -> PathBuf {
    let env_var = format!("CARGO_BIN_EXE_{name}");
    if let Ok(p) = std::env::var(&env_var) {
        let path = PathBuf::from(p);
        if path.exists() {
            return path;
        }
    }
    if let Ok(mut exe) = std::env::current_exe() {
        exe.pop();
        if exe.ends_with("deps") {
            exe.pop();
        }
        let candidate = exe.join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(format!("target/debug/{name}"))
}

fn find_shell_lib() -> PathBuf {
    if let Ok(p) = std::env::var("TWM_SHELL_LIB") {
        let path = PathBuf::from(p);
        if path.exists() {
            return path;
        }
    }
    if let Ok(mut exe) = std::env::current_exe() {
        exe.pop();
        if exe.ends_with("deps") {
            exe.pop();
        }
        let candidate = exe.join("libtwm_shell.so");
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("target/debug/libtwm_shell.so")
}

// ---------------------------------------------------------------------------
// Host Process Harness
// ---------------------------------------------------------------------------

struct HostProcess {
    child: Child,
    wayland_sock_path: PathBuf,
    ipc_sock_path: PathBuf,
}

impl HostProcess {
    fn spawn() -> Result<Self> {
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

        let child = Command::new(&twm_host_bin)
            .arg("--headless")
            .arg("--socket")
            .arg(&wayland_sock_path)
            .arg("--ipc-socket")
            .arg(&ipc_sock_path)
            .arg("--shell-lib")
            .arg(&shell_lib)
            .arg("--log-level")
            .arg("debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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

    fn wait_for_ready(&self, timeout: Duration) -> Result<()> {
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

    fn twmctl(&self, args: &[&str]) -> Result<serde_json::Value> {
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

    fn reload(&self) -> Result<()> {
        let resp = self.twmctl(&["reload"])?;
        assert_eq!(resp["success"], true, "twmctl reload returned non-success");
        // Give the hot reload a brief moment to cycle
        std::thread::sleep(Duration::from_millis(150));
        Ok(())
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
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
struct ClientState {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    shm: Option<wl_shm::WlShm>,
    base_surface: Option<wl_surface::WlSurface>,
    buffer: Option<wl_buffer::WlBuffer>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    configured: bool,
    closed: bool,
    auto_attach_buffer: bool,
    title: String,
    app_id: String,
}

impl ClientState {
    fn new(title: &str, app_id: &str) -> Self {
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
        if let xdg_toplevel::Event::Close = event {
            state.closed = true;
        }
    }
}

// Ignore events from these protocol objects
delegate_noop!(ClientState: ignore wl_compositor::WlCompositor);
delegate_noop!(ClientState: ignore wl_surface::WlSurface);
delegate_noop!(ClientState: ignore wl_shm::WlShm);
delegate_noop!(ClientState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ClientState: ignore wl_buffer::WlBuffer);

struct SyntheticClient {
    conn: Connection,
    event_queue: wayland_client::EventQueue<ClientState>,
    state: ClientState,
}

impl SyntheticClient {
    fn connect_unmapped(socket_path: &PathBuf, title: &str, app_id: &str) -> Result<Self> {
        let stream = UnixStream::connect(socket_path)
            .with_context(|| format!("failed to connect to wayland socket {}", socket_path.display()))?;
        let conn = Connection::from_socket(stream)
            .map_err(|e| anyhow!("Connection::from_socket failed: {e}"))?;

        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();

        let display = conn.display();
        display.get_registry(&qh, ());

        let mut state = ClientState::new(title, app_id);

        // First roundtrip: get registry globals
        event_queue
            .roundtrip(&mut state)
            .map_err(|e| anyhow!("roundtrip for registry failed: {e}"))?;

        let wm_base = state
            .wm_base
            .clone()
            .ok_or_else(|| anyhow!("XdgWmBase global not bound"))?;
        let shm = state
            .shm
            .clone()
            .ok_or_else(|| anyhow!("WlShm global not bound"))?;
        let base_surface = state
            .base_surface
            .clone()
            .ok_or_else(|| anyhow!("WlSurface not created"))?;

        // Create XDG surface & toplevel
        let xdg_surface = wm_base.get_xdg_surface(&base_surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());

        toplevel.set_title(title.to_string());
        toplevel.set_app_id(app_id.to_string());

        // Create shm buffer (64x64 pixels)
        let (width, height) = (64, 64);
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

        state.buffer = Some(buffer.clone());
        state.xdg_surface = Some(xdg_surface);
        state.toplevel = Some(toplevel);

        // Initial surface commit triggers XDG configure
        base_surface.commit();
        conn.flush()?;

        // Second roundtrip: process configure
        event_queue
            .roundtrip(&mut state)
            .map_err(|e| anyhow!("roundtrip for configure failed: {e}"))?;

        Ok(SyntheticClient {
            conn,
            event_queue,
            state,
        })
    }

    fn attach_buffer(&mut self) -> Result<()> {
        let base_surface = self.state.base_surface.as_ref().unwrap();
        let buffer = self.state.buffer.as_ref().unwrap();
        base_surface.attach(Some(buffer), 0, 0);
        base_surface.commit();
        self.conn.flush()?;
        self.roundtrip()?;
        Ok(())
    }

    fn detach_buffer(&mut self) -> Result<()> {
        let base_surface = self.state.base_surface.as_ref().unwrap();
        base_surface.attach(None, 0, 0);
        base_surface.commit();
        self.conn.flush()?;
        self.roundtrip()?;
        Ok(())
    }

    fn roundtrip(&mut self) -> Result<()> {
        self.event_queue
            .roundtrip(&mut self.state)
            .map_err(|e| anyhow!("client roundtrip failed: {e}"))?;
        Ok(())
    }

    fn unmap_and_close(&mut self) -> Result<()> {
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn test_headless_synthetic_client_lifecycle() -> Result<()> {
    // Step 1: Boot twm-host in headless mode
    let host = HostProcess::spawn()?;

    // Step 2: Verify `twmctl get state` shows active output and compositor status
    let state = host.twmctl(&["get", "state"])?;
    assert_eq!(
        state["output"], "HEADLESS-1",
        "expected output HEADLESS-1, got: {state}"
    );
    assert_eq!(
        state["status"], "running",
        "expected status 'running', got: {state}"
    );
    assert_eq!(
        state["windows"].as_array().map(|a| a.len()),
        Some(0),
        "windows should initially be empty"
    );

    // Step 3: Connect synthetic client with XDG toplevel role, but NO buffer attached yet.
    // Sol S2 finding: verify that a toplevel without an attached buffer is NOT mapped!
    let title = "Synthetic Client Window";
    let app_id = "synthetic-client-app";
    let mut client = SyntheticClient::connect_unmapped(&host.wayland_sock_path, title, app_id)?;

    // Give compositor a tick to process commit
    std::thread::sleep(Duration::from_millis(50));

    let unmapped_windows = host.twmctl(&["get", "windows"])?;
    let unmapped_list = unmapped_windows.as_array().expect("windows must be an array");
    assert_eq!(
        unmapped_list.len(),
        0,
        "toplevel without an attached buffer should not be mapped in window list: {:?}",
        unmapped_list
    );

    // Step 4: Attach buffer and commit -> window is now mapped
    client.attach_buffer()?;
    std::thread::sleep(Duration::from_millis(50));

    let windows = host.twmctl(&["get", "windows"])?;
    let window_list = windows.as_array().expect("windows must be an array");
    assert_eq!(
        window_list.len(),
        1,
        "expected 1 window after buffer commit, got: {:?}",
        window_list
    );

    let win = &window_list[0];
    assert_eq!(win["title"], title, "window title mismatch");
    assert_eq!(win["app_id"], app_id, "window app_id mismatch");
    assert_eq!(win["focused"], true, "first window should be focused");
    assert!(win["geometry"].is_array(), "geometry should be an array");

    // Step 5: Null-buffer commit unmaps the window without destroying role
    client.detach_buffer()?;
    std::thread::sleep(Duration::from_millis(50));

    let null_buf_windows = host.twmctl(&["get", "windows"])?;
    let null_buf_list = null_buf_windows.as_array().expect("windows must be an array");
    assert_eq!(
        null_buf_list.len(),
        0,
        "null-buffer commit should unmap window from window list: {:?}",
        null_buf_list
    );

    // Step 6: Re-attaching buffer re-maps the window
    client.attach_buffer()?;
    std::thread::sleep(Duration::from_millis(50));

    let reattached_windows = host.twmctl(&["get", "windows"])?;
    let reattached_list = reattached_windows.as_array().expect("windows must be an array");
    assert_eq!(
        reattached_list.len(),
        1,
        "re-attaching buffer should re-map window: {:?}",
        reattached_list
    );

    // Step 7: Hot reload via `twmctl reload` / SIGUSR1
    host.reload()?;

    // Assert that the synthetic client is STILL connected without disconnection!
    assert!(
        client.roundtrip().is_ok(),
        "synthetic client connection dropped after hot-reload!"
    );

    // Assert that window state is preserved across hot reload
    let windows_after_reload = host.twmctl(&["get", "windows"])?;
    let reload_list = windows_after_reload.as_array().expect("windows must be an array");
    assert_eq!(
        reload_list.len(),
        1,
        "window disappeared after hot reload: {:?}",
        reload_list
    );
    assert_eq!(reload_list[0]["title"], title);
    assert_eq!(reload_list[0]["app_id"], app_id);

    // Step 8: Window unmap / client close event updates window list
    client.unmap_and_close()?;
    std::thread::sleep(Duration::from_millis(80));

    let windows_after_close = host.twmctl(&["get", "windows"])?;
    let close_list = windows_after_close.as_array().expect("windows must be an array");
    assert_eq!(
        close_list.len(),
        0,
        "window should be removed from window list after unmap/close, got: {:?}",
        close_list
    );

    Ok(())
}
