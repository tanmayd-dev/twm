//! Wayland client protocol handling for twm-shell
//!
//! Initializes Smithay compositor globals:
//! - `wl_compositor`
//! - `xdg_shell`
//! - `wl_shm`
//! - `wl_seat`
//! - `wl_output`
//!
//! Tracks connected clients, surfaces, and XDG toplevel windows, exposing
//! window metadata (ID, title, app_id, geometry) in `ShellState`.

use anyhow::{anyhow, Result};
use log::{debug, error, info};
use smithay::{
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_compositor, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell,
    input::{Seat, SeatHandler, SeatState},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::EventLoop,
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_buffer, wl_seat, wl_surface::WlSurface},
            Client, Display, ListeningSocket, Resource,
        },
    },
    utils::{Serial, Size, Transform},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            self, CompositorClientState, CompositorHandler,
            CompositorState,
        },
        output::OutputHandler,
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
    },
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};



use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::{ShellState, WindowEntry};

// ---------------------------------------------------------------------------
// Client State
// ---------------------------------------------------------------------------

pub struct ClientState {
    pub compositor_state: CompositorClientState,
    pub pid: std::sync::atomic::AtomicI32,
    pub shell_state: Option<Arc<Mutex<ShellState>>>,
}

impl Default for ClientState {
    fn default() -> Self {
        Self {
            compositor_state: CompositorClientState::default(),
            pid: std::sync::atomic::AtomicI32::new(0),
            shell_state: None,
        }
    }
}

impl ClientData for ClientState {
    fn initialized(&self, client_id: ClientId) {
        debug!("Wayland client {client_id:?} initialized");
    }

    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        debug!("Wayland client {client_id:?} disconnected: {reason:?}");
        let pid = self.pid.load(std::sync::atomic::Ordering::Relaxed);
        if pid > 0 {
            if let Some(ref state) = self.shell_state {
                if let Ok(mut s) = state.lock() {
                    s.background_pids.retain(|&p| p != pid);
                    s.paused_pids.retain(|&p| p != pid);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Wayland State
// ---------------------------------------------------------------------------

pub struct WaylandState {
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub output: Output,
    pub shell_state: Arc<Mutex<ShellState>>,
    pub observer: Arc<ObserverHub>,
    pub window_counter: u32,
    pub window_map: HashMap<WlSurface, u32>,
    pub known_toplevels: HashMap<WlSurface, ToplevelSurface>,
}

impl WaylandState {
    fn register_toplevel_surface(&mut self, wl_surface: &WlSurface) {
        self.window_counter += 1;
        let id = self.window_counter;
        self.window_map.insert(wl_surface.clone(), id);

        let (title, app_id) = compositor::with_states(wl_surface, |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok())
                .map(|attr| (attr.title.clone(), attr.app_id.clone()))
        })
        .unwrap_or((None, None));

        let title_str = title.unwrap_or_default();
        let app_id_str = app_id.unwrap_or_default();

        let mut entry = WindowEntry {
            id,
            title: title_str.clone(),
            app_id: app_id_str.clone(),
            tag: 1,
            geometry: [0, 24, 1920, 1056],
            floating: false,
            fullscreen: false,
            focused: true,
            visible: true,
            floating_geometry: None,
        };

        if let Ok(mut s) = self.shell_state.lock() {
            entry.tag = if s.active_tags != 0 { s.active_tags } else { 1 };
            s.windows.push(entry.clone());
            crate::wm::update_focus(&mut s, &self.observer, Some(id));
            crate::wm::recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
            if let Some(w) = s.windows.iter().find(|w| w.id == id) {
                entry.geometry = w.geometry;
            }
        }

        info!("Mapped window #{id}: title='{title_str}', app_id='{app_id_str}'");

        let client_pid = wl_surface.client().and_then(|c| {
            c.get_data::<ClientState>()
                .map(|cs| cs.pid.load(std::sync::atomic::Ordering::Relaxed))
        }).filter(|&pid| pid > 0);

        if crate::power::is_game_app(&app_id_str) {
            if let Some(pid) = client_pid {
                if let Ok(mut s) = self.shell_state.lock() {
                    s.background_pids.retain(|&p| p != pid);
                }
            }
            crate::power::start_game_detection(&app_id_str, &self.shell_state, &self.observer);
        }

        self.observer.broadcast(TwmEvent::WindowMapped {
            id,
            title: entry.title,
            app_id: entry.app_id,
            tag: entry.tag,
            geometry: entry.geometry,
        });

        self.reconfigure_windows();
    }

    pub fn reconfigure_windows(&mut self) {
        let (windows_to_configure, focused_id) = if let Ok(s) = self.shell_state.lock() {
            (s.windows.clone(), s.focused_id)
        } else {
            return;
        };

        for w in &windows_to_configure {
            if let Some((surf, _)) = self.window_map.iter().find(|(_, &id)| id == w.id) {
                if let Some(toplevel) = self.known_toplevels.get(surf) {
                    let is_focused = w.id == focused_id;
                    let is_fullscreen = w.fullscreen;
                    let size = (w.geometry[2], w.geometry[3]);
                    toplevel.with_pending_state(|state| {
                        state.size = Some(size.into());
                        if is_fullscreen {
                            state.states.set(xdg_toplevel::State::Fullscreen);
                        } else {
                            state.states.unset(xdg_toplevel::State::Fullscreen);
                        }
                        if is_focused {
                            state.states.set(xdg_toplevel::State::Activated);
                        } else {
                            state.states.unset(xdg_toplevel::State::Activated);
                        }
                    });
                    toplevel.send_configure();
                }
            }
        }
    }

    fn update_window_from_surface(&mut self, surface: &WlSurface) {
        if let Some(&id) = self.window_map.get(surface) {
            let (title, app_id) = compositor::with_states(surface, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|d| d.lock().ok())
                    .map(|attr| (attr.title.clone(), attr.app_id.clone()))
            })
            .unwrap_or((None, None));

            let client_pid = surface.client().and_then(|c| {
                c.get_data::<ClientState>()
                    .map(|cs| cs.pid.load(std::sync::atomic::Ordering::Relaxed))
            }).filter(|&pid| pid > 0);

            let mut detected_game = None;
            if let Ok(mut s) = self.shell_state.lock() {
                if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                    let mut changed = false;
                    if let Some(t) = title {
                        if w.title != t {
                            w.title = t;
                            changed = true;
                        }
                    }
                    if let Some(a) = app_id {
                        if w.app_id != a {
                            w.app_id = a.clone();
                            changed = true;
                            if crate::power::is_game_app(&a) {
                                detected_game = Some(a);
                            }
                        }
                    }
                    if changed {
                        debug!("Updated window #{id}: title='{}', app_id='{}'", w.title, w.app_id);
                    }
                }
                if detected_game.is_some() {
                    if let Some(pid) = client_pid {
                        s.background_pids.retain(|&p| p != pid);
                    }
                }
            }
            if let Some(ref a) = detected_game {
                crate::power::start_game_detection(a, &self.shell_state, &self.observer);
            }
        }
    }

    fn unregister_toplevel(&mut self, surface: &WlSurface) {
        if let Some(id) = self.window_map.remove(surface) {
            info!("Unmapped window #{id}");
            let mut unmapped_game = false;
            if let Ok(mut s) = self.shell_state.lock() {
                if let Some(w) = s.windows.iter().find(|w| w.id == id) {
                    if crate::power::is_game_app(&w.app_id) {
                        unmapped_game = true;
                    }
                }
                s.windows.retain(|w| w.id != id);
                crate::wm::remove_focus(&mut s.focus_stack, id);
                if s.focused_id == id {
                    crate::wm::update_focus(&mut s, &self.observer, None);
                }
                crate::wm::recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
            }
            if unmapped_game {
                let remaining_games = if let Ok(s) = self.shell_state.lock() {
                    s.windows.iter().any(|w| crate::power::is_game_app(&w.app_id))
                } else {
                    false
                };
                if !remaining_games {
                    crate::power::stop_game_mode(&self.shell_state, &self.observer, "game_window_closed");
                }
            }
            self.observer.broadcast(TwmEvent::WindowUnmapped { id });
            self.reconfigure_windows();
        }
    }
}

// ---------------------------------------------------------------------------
// Protocol Handler Implementations
// ---------------------------------------------------------------------------

impl CompositorHandler for WaylandState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);

        // S2 Fix: track mapped state on surface commits.
        // A toplevel is mapped when a buffer is attached, and unmapped on null buffer commit.
        if self.known_toplevels.contains_key(surface) {
            let has_buffer = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
                s.buffer().is_some()
            }).unwrap_or(false);

            if has_buffer {
                if !self.window_map.contains_key(surface) {
                    self.register_toplevel_surface(surface);
                } else {
                    self.update_window_from_surface(surface);
                }
            } else if self.window_map.contains_key(surface) {
                self.unregister_toplevel(surface);
            }
        }
    }
}

impl BufferHandler for WaylandState {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl XdgShellHandler for WaylandState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
        });
        surface.send_configure();
        // S2 Fix: store as known toplevel, but do not register into window list
        // until the client commits its first buffer.
        self.known_toplevels.insert(surface.wl_surface().clone(), surface);
    }

    fn new_popup(&mut self, _surface: PopupSurface, _positioner: PositionerState) {}

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        _surface: PopupSurface,
        _positioner: PositionerState,
        _token: u32,
    ) {
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.known_toplevels.remove(surface.wl_surface());
        self.unregister_toplevel(surface.wl_surface());
    }
}

impl ShmHandler for WaylandState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for WaylandState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        _image: smithay::input::pointer::CursorImageStatus,
    ) {
    }
}

impl OutputHandler for WaylandState {}

delegate_compositor!(WaylandState);
delegate_xdg_shell!(WaylandState);
delegate_shm!(WaylandState);
delegate_seat!(WaylandState);
delegate_output!(WaylandState);

// ---------------------------------------------------------------------------
// Wayland Server Wrapper
// ---------------------------------------------------------------------------

pub struct WaylandServer {
    pub display: Display<WaylandState>,
    pub listening_socket: Option<ListeningSocket>,
    pub event_loop: EventLoop<'static, WaylandState>,
    pub state: WaylandState,
    pub socket_path: PathBuf,
}

impl WaylandServer {
    pub fn new(
        socket_name_or_path: &str,
        shell_state: Arc<Mutex<ShellState>>,
        observer: Arc<ObserverHub>,
    ) -> Result<Self> {
        info!("Creating WaylandServer with socket target: '{socket_name_or_path}'");

        let event_loop = EventLoop::try_new()
            .map_err(|e| anyhow!("Failed to create calloop event loop: {e}"))?;
        let display = Display::new()
            .map_err(|e| anyhow!("Failed to create wayland Display: {e}"))?;
        let dh = display.handle();

        // Initialize Smithay compositor globals
        let compositor_state = CompositorState::new::<WaylandState>(&dh);
        let xdg_shell_state = XdgShellState::new::<WaylandState>(&dh);
        let shm_state = ShmState::new::<WaylandState>(&dh, vec![]);
        let mut seat_state = SeatState::new();
        let seat = seat_state.new_wl_seat(&dh, "seat0");

        // Output global
        let output = Output::new(
            "HEADLESS-1".to_string(),
            PhysicalProperties {
                size: Size::from((1920, 1080)),
                subpixel: Subpixel::HorizontalRgb,
                make: "twm".to_string(),
                model: "Headless".to_string(),
            },
        );
        let _output_global = output.create_global::<WaylandState>(&dh);
        output.change_current_state(
            Some(Mode {
                size: Size::from((1920, 1080)),
                refresh: 60000,
            }),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        output.set_preferred(Mode {
            size: Size::from((1920, 1080)),
            refresh: 60000,
        });

        // Bind Wayland listening socket
        let (listening_socket, socket_path) = if socket_name_or_path.contains('/') {
            let path = PathBuf::from(socket_name_or_path);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if path.exists() {
                use std::os::unix::fs::FileTypeExt;
                let meta = std::fs::symlink_metadata(&path)
                    .map_err(|e| anyhow!("Failed to query metadata for {}: {e}", path.display()))?;
                if !meta.file_type().is_socket() {
                    return Err(anyhow!(
                        "Refusing to remove existing non-socket file at Wayland socket path: {}",
                        path.display()
                    ));
                }
                // S1 Fix: only remove stale socket; do not destroy an active compositor socket
                if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                    return Err(anyhow!(
                        "Wayland socket already in use by an active compositor: {}",
                        path.display()
                    ));
                }
                let _ = std::fs::remove_file(&path);
            }
            let sock = ListeningSocket::bind_absolute(path.clone())
                .map_err(|e| anyhow!("Failed to bind Wayland socket at {}: {e}", path.display()))?;
            (sock, path)
        } else {
            let sock = ListeningSocket::bind(socket_name_or_path)
                .map_err(|e| anyhow!("Failed to bind Wayland socket '{socket_name_or_path}': {e}"))?;
            let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
            let path = PathBuf::from(xdg).join(socket_name_or_path);
            (sock, path)
        };

        info!("Wayland listening socket bound at: {}", socket_path.display());

        let wayland_state = WaylandState {
            compositor_state,
            xdg_shell_state,
            shm_state,
            seat_state,
            seat,
            output,
            shell_state: Arc::clone(&shell_state),
            observer,
            window_counter: 0,
            window_map: HashMap::new(),
            known_toplevels: HashMap::new(),
        };

        // Update initial shell state
        if let Ok(mut s) = shell_state.lock() {
            s.output = "HEADLESS-1".to_string();
            s.status = "running".to_string();
            s.wayland_socket = Some(socket_path.to_string_lossy().to_string());
        }

        Ok(WaylandServer {
            display,
            listening_socket: Some(listening_socket),
            event_loop,
            state: wayland_state,
            socket_path,
        })
    }

    /// Dispatch pending Wayland requests and event loop timers.
    pub fn dispatch(&mut self) -> Result<()> {
        // Accept incoming client connections
        if let Some(ref socket) = self.listening_socket {
            while let Ok(Some(stream)) = socket.accept() {
                debug!("Accepted new Wayland client stream");
                let client_state = Arc::new(ClientState {
                    compositor_state: CompositorClientState::default(),
                    pid: std::sync::atomic::AtomicI32::new(0),
                    shell_state: Some(Arc::clone(&self.state.shell_state)),
                });
                match self.display.handle().insert_client(stream, client_state.clone()) {
                    Ok(client) => {
                        if let Ok(cred) = client.get_credentials(&self.display.handle()) {
                            let pid = cred.pid;
                            client_state.pid.store(pid, std::sync::atomic::Ordering::Relaxed);
                            if pid > 1 && pid != std::process::id() as i32 {
                                if let Ok(mut s) = self.state.shell_state.lock() {
                                    if !s.background_pids.contains(&pid) {
                                        s.background_pids.push(pid);
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        error!("Failed to insert client into Wayland display: {e}");
                    }
                }
            }
        }

        // Process pending window actions queued by IPC/WM
        let (pending_closes, needs_configure) = if let Ok(mut s) = self.state.shell_state.lock() {
            let closes: Vec<u32> = std::mem::take(&mut s.pending_closes);
            let conf = s.pending_configures;
            s.pending_configures = false;
            (closes, conf)
        } else {
            (Vec::new(), false)
        };

        for close_id in pending_closes {
            if let Some((surf, _)) = self.state.window_map.iter().find(|(_, &id)| id == close_id) {
                if let Some(toplevel) = self.state.known_toplevels.get(surf) {
                    info!("Sending close request to window #{close_id}");
                    toplevel.send_close();
                }
            }
        }

        if needs_configure {
            self.state.reconfigure_windows();
        }

        // Dispatch requests from connected clients
        let _ = self.display.dispatch_clients(&mut self.state);

        // Flush buffered events to clients
        let _ = self.display.flush_clients();

        // Dispatch event loop with non-blocking 0 timeout
        let _ = self
            .event_loop
            .dispatch(Some(std::time::Duration::from_millis(0)), &mut self.state);

        Ok(())
    }
}

impl Drop for WaylandServer {
    fn drop(&mut self) {
        info!("Dropping WaylandServer (cleaning up {})", self.socket_path.display());
        if let Ok(mut s) = self.state.shell_state.lock() {
            if !s.paused_pids.is_empty() {
                crate::power::resume_clients(&s.paused_pids);
                s.paused_pids.clear();
            }
        }
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
        let lock_path = self.socket_path.with_extension("lock");
        if lock_path.exists() {
            let _ = std::fs::remove_file(&lock_path);
        }
    }
}
