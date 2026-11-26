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
    backend::{
        input::{
            AbsolutePositionEvent, Axis, AxisSource, Event, InputBackend, InputEvent,
            KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
        },
        libinput::LibinputInputBackend,
        renderer::{
            element::{surface::render_elements_from_surface_tree, Kind},
            gles::GlesRenderer,
            utils::{draw_render_elements, on_commit_buffer_handler},
            Color32F, Frame, Renderer,
        },
        winit::{self, WinitEvent},
    },
    delegate_compositor, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell,
    input::{
        keyboard::{keysyms, FilterResult},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
        Seat, SeatHandler, SeatState,
    },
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
    utils::{Logical, Physical, Point, Rectangle, Serial, Size, Transform, SERIAL_COUNTER},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            self, with_surface_tree_downward, CompositorClientState, CompositorHandler,
            CompositorState, SurfaceAttributes, TraversalAction,
        },
        output::OutputHandler,
        selection::{
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
            SelectionHandler,
        },
        shell::xdg::{
            PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
            XdgShellState, XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
    },
};
use std::time::Instant;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::{ShellState, WindowEntry};

pub mod drm;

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
    pub data_device_state: DataDeviceState,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub output: Output,
    pub shell_state: Arc<Mutex<ShellState>>,
    pub observer: Arc<ObserverHub>,
    pub window_counter: u32,
    pub window_map: HashMap<WlSurface, u32>,
    pub known_toplevels: HashMap<WlSurface, ToplevelSurface>,
    pub popup_locations: Vec<(PopupSurface, Rectangle<i32, Logical>)>,
    physical: Option<drm::PhysicalBackend>,
    pointer_location: Point<f64, Logical>,
}

impl WaylandState {
    fn handle_libinput_event(&mut self, event: InputEvent<LibinputInputBackend>) {
        match event {
            InputEvent::DeviceAdded { mut device } => {
                if device.config_scroll_has_natural_scroll() {
                    if let Err(error) = device.config_scroll_set_natural_scroll_enabled(true) {
                        log::warn!(
                            "Could not enable natural scrolling for {}: {error:?}",
                            device.name()
                        );
                    } else {
                        info!("Enabled natural scrolling for {}", device.name());
                    }
                }
                if device.config_tap_finger_count() > 0 {
                    // Match ~/.local/src/dwl/config.h: tapping enabled, with
                    // one/two/three fingers mapped to left/right/middle.
                    if let Err(error) =
                        device.config_tap_set_button_map(input::TapButtonMap::LeftRightMiddle)
                    {
                        log::debug!(
                            "Could not set tap button map for {}: {error:?}",
                            device.name()
                        );
                    }
                    if let Err(error) = device.config_tap_set_drag_enabled(true) {
                        log::warn!(
                            "Could not enable tap-and-drag for {}: {error:?}",
                            device.name()
                        );
                    } else {
                        info!("Enabled tap-and-drag for {}", device.name());
                    }
                    if let Err(error) = device.config_tap_set_drag_lock_enabled(true) {
                        log::warn!(
                            "Could not enable tap drag lock for {}: {error:?}",
                            device.name()
                        );
                    }
                    if let Err(error) = device.config_tap_set_enabled(true) {
                        log::warn!(
                            "Could not enable tap-to-click for {}: {error:?}",
                            device.name()
                        );
                    } else {
                        info!("Enabled tap-to-click for {}", device.name());
                    }
                }
            }
            InputEvent::Keyboard { event } => {
                process_keyboard_key(self, event.key_code(), event.state(), event.time() as u32);
            }
            InputEvent::PointerMotion { event } => {
                let delta = event.delta();
                self.pointer_location.x += delta.x;
                self.pointer_location.y += delta.y;
                self.route_pointer(event.time() as u32);
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let mode = self.output.current_mode();
                let size: Size<i32, Logical> = mode
                    .map(|mode| (mode.size.w, mode.size.h).into())
                    .unwrap_or_default();
                self.pointer_location = event.position_transformed(size);
                self.route_pointer(event.time() as u32);
            }
            InputEvent::PointerButton { event } => {
                if event.state() == smithay::backend::input::ButtonState::Pressed {
                    // Tap-to-click may generate a button event without a new
                    // motion event. Refresh the Wayland pointer focus first so
                    // the click reaches the surface under the current cursor.
                    self.route_pointer(event.time() as u32);
                    let target = surface_under_pointer(self, self.pointer_location)
                        .and_then(|(surface, _)| self.window_map.get(&surface).copied());
                    let handled =
                        self.handle_ui_click(self.pointer_location.x, self.pointer_location.y);
                    info!(
                        "Pointer press at ({:.1}, {:.1}) target_window={target:?} ui_handled={handled}",
                        self.pointer_location.x, self.pointer_location.y
                    );
                    if handled {
                        return;
                    }
                }
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.button(
                        self,
                        &ButtonEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time() as u32,
                            button: event.button_code(),
                            state: event.state(),
                        },
                    );
                    pointer.frame(self);
                }
            }
            InputEvent::PointerAxis { event } => {
                forward_pointer_axis::<LibinputInputBackend>(self, event);
            }
            _ => {}
        }
    }

    fn route_pointer(&mut self, time: u32) {
        let size: Size<i32, Logical> = self
            .output
            .current_mode()
            .map(|mode| (mode.size.w, mode.size.h).into())
            .unwrap_or((1920, 1080).into());
        self.pointer_location.x = self
            .pointer_location
            .x
            .clamp(0.0, size.w.saturating_sub(1) as f64);
        self.pointer_location.y = self
            .pointer_location
            .y
            .clamp(0.0, size.h.saturating_sub(1) as f64);
        let focused = surface_under_pointer(self, self.pointer_location);
        let target_id = focused
            .as_ref()
            .and_then(|(surface, _)| self.window_map.get(surface).copied());
        let old_focus = self
            .shell_state
            .lock()
            .ok()
            .map(|shell| shell.focused_id)
            .unwrap_or(0);
        if let Some(id) = target_id {
            if id != old_focus {
                if let Ok(mut shell) = self.shell_state.lock() {
                    crate::wm::update_focus(&mut shell, &self.observer, Some(id));
                }
                self.reconfigure_windows();
            }
        }
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.motion(
                self,
                focused
                    .as_ref()
                    .map(|(surface, local)| (surface.clone(), *local)),
                &MotionEvent {
                    location: self.pointer_location,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            pointer.frame(self);
        }
        if let (Some((surface, _)), Some(keyboard)) = (focused, self.seat.get_keyboard()) {
            keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
        }
    }

    fn handle_ui_click(&mut self, x: f64, y: f64) -> bool {
        let (output_width, output_height) = self
            .output
            .current_mode()
            .map(|mode| (mode.size.w, mode.size.h))
            .unwrap_or((1920, 1080));
        let mut launch = None;
        let mut handled = false;
        if let Ok(mut shell) = self.shell_state.lock() {
            shell.output_size = [output_width, output_height];
            if shell.bar.visible && y >= 0.0 && y < crate::config::BAR_HEIGHT as f64 {
                if shell.bar.is_close_button_hit(x, y) && shell.focused_id != 0 {
                    let focused_id = shell.focused_id;
                    shell.pending_closes.push(focused_id);
                    handled = true;
                } else if (6.0..222.0).contains(&x) {
                    let tag_index = ((x - 6.0) / 24.0).floor() as u32;
                    if tag_index < crate::config::NUM_TAGS as u32 {
                        let previous = shell.active_tags;
                        let next = 1 << tag_index;
                        if previous != next {
                            shell.active_tags = next;
                            self.observer.broadcast(TwmEvent::TagChanged {
                                previous,
                                current: next,
                            });
                            crate::wm::update_focus(&mut shell, &self.observer, None);
                            crate::wm::recompute_layout(
                                &mut shell,
                                [0, 0, output_width, output_height],
                                crate::config::BAR_HEIGHT,
                            );
                        }
                        handled = true;
                    }
                } else if (224.0..280.0).contains(&x) {
                    crate::input::process_key_event(
                        &mut shell,
                        &self.observer,
                        "space",
                        crate::input::KeyModifiers::LOGO,
                    );
                    handled = true;
                } else {
                    let mut widget_x =
                        crate::ui::bar::widgets_start_x(output_width, &shell.bar.widgets);
                    for widget in &shell.bar.widgets {
                        let label_len = crate::ui::bar::widget_label(widget).chars().count();
                        let widget_width = (label_len as i32 * 6 + 12).max(30);
                        if x >= widget_x as f64 && x < (widget_x + widget_width) as f64 {
                            launch = widget.click.clone();
                            handled = true;
                            break;
                        }
                        widget_x += widget_width;
                        if widget_x > output_width - 190 {
                            break;
                        }
                    }
                }
            } else {
                let visible_count = shell
                    .windows
                    .iter()
                    .filter(|window| crate::wm::is_window_visible(window.tag, shell.active_tags))
                    .count();
                let [dx, dy, dw, dh] = shell.dock.geometry;
                if shell.dock.is_visible(visible_count)
                    && x >= dx as f64
                    && x < (dx + dw) as f64
                    && y >= dy as f64
                    && y < (dy + dh) as f64
                {
                    if let Some(item) = shell.dock.item_at(x, y) {
                        info!("Dock click: launching {} ({})", item.name, item.exec);
                        launch = Some(item.exec.clone());
                        handled = true;
                    }
                }
            }
        }
        if let Some(command) = launch {
            if let Err(error) = std::process::Command::new("sh")
                .arg("-c")
                .arg(command)
                .spawn()
            {
                log::warn!("Could not launch dock application: {error}");
            }
        }
        handled
    }

    fn popup_rect(
        &self,
        parent: Option<&WlSurface>,
        geometry: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let parent_geometry_offset = parent
            .map(|parent| {
                compositor::with_states(parent, |states| {
                    states
                        .cached_state
                        .get::<SurfaceCachedState>()
                        .current()
                        .geometry
                        .map(|geometry| geometry.loc)
                        .unwrap_or_default()
                })
            })
            .unwrap_or_default();
        let parent_location = parent
            .and_then(|parent| {
                self.popup_locations
                    .iter()
                    .find(|(popup, _)| popup.wl_surface() == parent)
                    .map(|(_, rect)| rect.loc)
            })
            .or_else(|| {
                parent.and_then(|parent| {
                    self.window_map.get(parent).and_then(|id| {
                        self.shell_state.lock().ok().and_then(|shell| {
                            shell
                                .windows
                                .iter()
                                .find(|window| window.id == *id)
                                .map(|window| Point::from((window.geometry[0], window.geometry[1])))
                        })
                    })
                })
            })
            .unwrap_or_default();

        Rectangle::new(
            (
                parent_location.x + parent_geometry_offset.x + geometry.loc.x,
                parent_location.y + parent_geometry_offset.y + geometry.loc.y,
            )
                .into(),
            geometry.size,
        )
    }

    fn resize_output(&mut self, size: Size<i32, Physical>) {
        let mode = Mode {
            size,
            refresh: 60_000,
        };
        self.output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        self.output.set_preferred(mode);
        if let Ok(mut shell) = self.shell_state.lock() {
            shell.output_size = [size.w, size.h];
            shell.bar.geometry = [0, 0, size.w, crate::config::BAR_HEIGHT as i32];
            shell.bar.close_button_rect = [size.w - 25, 2, 22, 20];
            let dock_width = 560.min(size.w.max(1));
            let dock_height = 80.min(size.h.max(1));
            shell.dock.geometry = [
                (size.w - dock_width) / 2,
                size.h - dock_height - 48,
                dock_width,
                dock_height,
            ];
            let spotlight_width = 600.min(size.w.max(1));
            let spotlight_height = 320.min(size.h.max(1));
            shell.spotlight.geometry = [
                (size.w - spotlight_width) / 2,
                (size.h - spotlight_height) / 2,
                spotlight_width,
                spotlight_height,
            ];
            crate::wm::recompute_layout(
                &mut shell,
                [0, 0, size.w, size.h],
                crate::config::BAR_HEIGHT,
            );
        }
        self.reconfigure_windows();
    }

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

        let client_pid = wl_surface
            .client()
            .and_then(|c| {
                c.get_data::<ClientState>()
                    .map(|cs| cs.pid.load(std::sync::atomic::Ordering::Relaxed))
            })
            .filter(|&pid| pid > 0);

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
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, Some(wl_surface.clone()), 0.into());
        }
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

            let client_pid = surface
                .client()
                .and_then(|c| {
                    c.get_data::<ClientState>()
                        .map(|cs| cs.pid.load(std::sync::atomic::Ordering::Relaxed))
                })
                .filter(|&pid| pid > 0);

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
                        debug!(
                            "Updated window #{id}: title='{}', app_id='{}'",
                            w.title, w.app_id
                        );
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
                    s.windows
                        .iter()
                        .any(|w| crate::power::is_game_app(&w.app_id))
                } else {
                    false
                };
                if !remaining_games {
                    crate::power::stop_game_mode(
                        &self.shell_state,
                        &self.observer,
                        "game_window_closed",
                    );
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
            let has_buffer =
                smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
                    s.buffer().is_some()
                })
                .unwrap_or(false);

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
        self.known_toplevels
            .insert(surface.wl_surface().clone(), surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        let geometry = positioner.get_geometry();
        surface.with_pending_state(|state| state.geometry = geometry);
        if let Err(error) = surface.send_configure() {
            debug!("Could not configure popup: {error}");
        }
        let rect = self.popup_rect(surface.get_parent_surface().as_ref(), geometry);
        self.popup_locations.push((surface, rect));
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.popup_locations
            .retain(|(popup, _)| popup.wl_surface() != surface.wl_surface());
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let geometry = positioner.get_geometry();
        surface.with_pending_state(|state| state.geometry = geometry);
        surface.send_repositioned(token);
        let rect = self.popup_rect(surface.get_parent_surface().as_ref(), geometry);
        if let Some((_, current)) = self
            .popup_locations
            .iter_mut()
            .find(|(popup, _)| popup.wl_surface() == surface.wl_surface())
        {
            *current = rect;
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.known_toplevels.remove(surface.wl_surface());
        self.unregister_toplevel(surface.wl_surface());
        self.popup_locations
            .retain(|(popup, _)| popup.get_parent_surface().as_ref() != Some(surface.wl_surface()));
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

impl SelectionHandler for WaylandState {
    type SelectionUserData = ();
}

impl DataDeviceHandler for WaylandState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for WaylandState {}

impl ServerDndGrabHandler for WaylandState {
    fn send(&mut self, _mime_type: String, _fd: std::os::fd::OwnedFd, _seat: Seat<Self>) {}
}

delegate_compositor!(WaylandState);
delegate_xdg_shell!(WaylandState);
delegate_shm!(WaylandState);
delegate_seat!(WaylandState);
delegate_output!(WaylandState);
smithay::delegate_data_device!(WaylandState);

// ---------------------------------------------------------------------------
// Wayland Server Wrapper
// ---------------------------------------------------------------------------

pub struct WaylandServer {
    pub display: Display<WaylandState>,
    pub listening_socket: Option<ListeningSocket>,
    pub state: WaylandState,
    // Drop the DRM state before the event loop: calloop's session notifier keeps
    // libseat alive until the DRM output's KMS cleanup has run.
    pub event_loop: EventLoop<'static, WaylandState>,
    pub socket_path: PathBuf,
    nested: Option<(
        winit::WinitGraphicsBackend<GlesRenderer>,
        winit::WinitEventLoop,
    )>,
    started_at: Instant,
    status_refresh_at: Instant,
}

impl WaylandServer {
    pub fn new(
        socket_name_or_path: &str,
        shell_state: Arc<Mutex<ShellState>>,
        observer: Arc<ObserverHub>,
        backend_mode: u32,
    ) -> Result<Self> {
        info!("Creating WaylandServer with socket target: '{socket_name_or_path}'");

        let nested = backend_mode == 2;
        let physical = if backend_mode == 0 {
            Some(drm::PhysicalBackend::new()?)
        } else {
            None
        };

        let event_loop = EventLoop::try_new()
            .map_err(|e| anyhow!("Failed to create calloop event loop: {e}"))?;
        let display =
            Display::new().map_err(|e| anyhow!("Failed to create wayland Display: {e}"))?;
        let dh = display.handle();

        // Initialize Smithay compositor globals
        let compositor_state = CompositorState::new::<WaylandState>(&dh);
        let xdg_shell_state = XdgShellState::new::<WaylandState>(&dh);
        let shm_state = ShmState::new::<WaylandState>(&dh, vec![]);
        let data_device_state = DataDeviceState::new::<WaylandState>(&dh);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, "seat0");
        seat.add_keyboard(Default::default(), 200, 25)
            .map_err(|e| anyhow!("Failed to initialize nested keyboard: {e}"))?;
        seat.add_pointer();

        // Output global
        let output_name;
        let output = if let Some(physical) = physical.as_ref() {
            output_name = physical.output().name().to_string();
            physical.output().clone()
        } else {
            output_name = if nested { "twm-nested-1" } else { "HEADLESS-1" }.to_string();
            Output::new(
                output_name.clone(),
                PhysicalProperties {
                    size: Size::from((1920, 1080)),
                    subpixel: Subpixel::HorizontalRgb,
                    make: "twm".to_string(),
                    model: if nested { "Nested" } else { "Headless" }.to_string(),
                },
            )
        };
        let _output_global = output.create_global::<WaylandState>(&dh);
        if physical.is_none() {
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
        }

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
            let sock = ListeningSocket::bind(socket_name_or_path).map_err(|e| {
                anyhow!("Failed to bind Wayland socket '{socket_name_or_path}': {e}")
            })?;
            let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
            let path = PathBuf::from(xdg).join(socket_name_or_path);
            (sock, path)
        };

        info!(
            "Wayland listening socket bound at: {}",
            socket_path.display()
        );

        let mut wayland_state = WaylandState {
            compositor_state,
            xdg_shell_state,
            shm_state,
            data_device_state,
            seat_state,
            seat,
            output,
            shell_state: Arc::clone(&shell_state),
            observer,
            window_counter: 0,
            window_map: HashMap::new(),
            known_toplevels: HashMap::new(),
            popup_locations: Vec::new(),
            physical,
            pointer_location: (0.0, 0.0).into(),
        };

        if let Some(physical) = wayland_state.physical.as_mut() {
            let drm_notifier = physical
                .take_drm_notifier()
                .ok_or_else(|| anyhow!("DRM notifier was already registered"))?;
            event_loop
                .handle()
                .insert_source(drm_notifier, |event, _, state: &mut WaylandState| {
                    if let Some(physical) = state.physical.as_mut() {
                        if let Err(error) = physical.handle_drm_event(event) {
                            error!("DRM event handling failed: {error:#}");
                        }
                    }
                })
                .map_err(|error| anyhow!("failed to register DRM event source: {error}"))?;

            let session_notifier = physical
                .take_session_notifier()
                .ok_or_else(|| anyhow!("session notifier was already registered"))?;
            event_loop
                .handle()
                .insert_source(session_notifier, |event, _, state| {
                    use smithay::backend::session::Event as SessionEvent;
                    if let Some(physical) = state.physical.as_mut() {
                        match event {
                            SessionEvent::PauseSession => physical.pause(),
                            SessionEvent::ActivateSession => {
                                if let Err(error) = physical.resume() {
                                    error!("failed to resume DRM output: {error:#}");
                                }
                            }
                        }
                    }
                })
                .map_err(|error| anyhow!("failed to register session event source: {error}"))?;

            let input_backend = physical.input_backend();
            event_loop
                .handle()
                .insert_source(input_backend, |event, _, state: &mut WaylandState| {
                    state.handle_libinput_event(event);
                })
                .map_err(|error| anyhow!("failed to register libinput event source: {error}"))?;
        }

        // Update initial shell state
        if let Ok(mut s) = shell_state.lock() {
            s.output = output_name.to_string();
            s.status = "running".to_string();
            s.wayland_socket = Some(socket_path.to_string_lossy().to_string());
        }

        let nested_backend = if nested {
            Some(
                winit::init::<GlesRenderer>()
                    .map_err(|e| anyhow!("Failed to initialize nested graphics backend: {e}"))?,
            )
        } else {
            None
        };
        if let Some((backend, _)) = nested_backend.as_ref() {
            wayland_state.resize_output(backend.window_size());
        } else if let Some(physical) = wayland_state.physical.as_ref() {
            let size = physical.size();
            wayland_state.resize_output(size.into());
        }

        Ok(WaylandServer {
            display,
            listening_socket: Some(listening_socket),
            event_loop,
            state: wayland_state,
            socket_path,
            nested: nested_backend,
            started_at: Instant::now(),
            status_refresh_at: Instant::now() - std::time::Duration::from_secs(2),
        })
    }

    /// Dispatch pending Wayland requests and event loop timers.
    pub fn dispatch(&mut self) -> Result<()> {
        if self.status_refresh_at.elapsed() >= std::time::Duration::from_secs(1) {
            refresh_status_widgets(&self.state.shell_state);
            self.status_refresh_at = Instant::now();
        }
        let nested_size = self
            .nested
            .as_ref()
            .map(|(backend, _)| backend.window_size());
        if let Some((_, event_loop)) = self.nested.as_mut() {
            let state = &mut self.state;
            let mut close_requested = false;
            event_loop.dispatch_new_events(|event| match event {
                WinitEvent::CloseRequested => close_requested = true,
                WinitEvent::Resized { size, .. } => state.resize_output(size),
                WinitEvent::Input(InputEvent::Keyboard { event }) => {
                    process_keyboard_key(
                        state,
                        event.key_code(),
                        event.state(),
                        event.time() as u32,
                    );
                }
                WinitEvent::Input(InputEvent::PointerMotionAbsolute { event }) => {
                    let physical_size = nested_size.unwrap_or_default();
                    let size: Size<i32, Logical> = (physical_size.w, physical_size.h).into();
                    state.pointer_location = event.position_transformed(size);
                    state.route_pointer(event.time() as u32);
                }
                WinitEvent::Input(InputEvent::PointerButton { event }) => {
                    let handled = if event.state() == smithay::backend::input::ButtonState::Pressed
                    {
                        state.route_pointer(event.time() as u32);
                        state.handle_ui_click(state.pointer_location.x, state.pointer_location.y)
                    } else {
                        false
                    };
                    if !handled {
                        if let Some(pointer) = state.seat.get_pointer() {
                            pointer.button(
                                state,
                                &ButtonEvent {
                                    serial: SERIAL_COUNTER.next_serial(),
                                    time: event.time() as u32,
                                    button: event.button_code(),
                                    state: event.state(),
                                },
                            );
                            pointer.frame(state);
                        }
                    }
                }
                WinitEvent::Input(InputEvent::PointerAxis { event }) => {
                    let time = event.time_msec();
                    state.route_pointer(time);
                    let source = event.source();
                    let mut frame = AxisFrame::new(time).source(source);
                    for axis in [Axis::Horizontal, Axis::Vertical] {
                        if let Some(amount) = event.amount(axis) {
                            frame = frame.relative_direction(axis, event.relative_direction(axis));
                            if source == AxisSource::Finger && amount == 0.0 {
                                frame = frame.stop(axis);
                            } else {
                                frame = frame.value(axis, amount);
                            }
                        }
                        if let Some(v120) = event.amount_v120(axis) {
                            frame = frame.v120(axis, v120.round() as i32);
                        }
                    }
                    if let Some(pointer) = state.seat.get_pointer() {
                        pointer.axis(state, frame);
                        pointer.frame(state);
                    }
                }
                _ => {}
            });
            if close_requested {
                return Err(anyhow!("Nested compositor window was closed"));
            }
        }

        // Accept incoming client connections
        if let Some(ref socket) = self.listening_socket {
            while let Ok(Some(stream)) = socket.accept() {
                debug!("Accepted new Wayland client stream");
                let client_state = Arc::new(ClientState {
                    compositor_state: CompositorClientState::default(),
                    pid: std::sync::atomic::AtomicI32::new(0),
                    shell_state: Some(Arc::clone(&self.state.shell_state)),
                });
                match self
                    .display
                    .handle()
                    .insert_client(stream, client_state.clone())
                {
                    Ok(client) => {
                        if let Ok(cred) = client.get_credentials(&self.display.handle()) {
                            let pid = cred.pid;
                            client_state
                                .pid
                                .store(pid, std::sync::atomic::Ordering::Relaxed);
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
        if let Err(error) = self.display.dispatch_clients(&mut self.state) {
            error!("Wayland client dispatch failed: {error}");
        }

        // Flush buffered events to clients
        let _ = self.display.flush_clients();

        // Dispatch event loop with non-blocking 0 timeout
        let _ = self
            .event_loop
            .dispatch(Some(std::time::Duration::from_millis(0)), &mut self.state);

        if self.nested.is_some() {
            self.render_nested()?;
        } else {
            self.render_physical()?;
        }

        Ok(())
    }

    fn render_nested(&mut self) -> Result<()> {
        let Some((backend, _)) = self.nested.as_mut() else {
            return Ok(());
        };

        let size = backend.window_size();
        let damage = Rectangle::from_size(size);
        let (renderer, mut framebuffer) = backend
            .bind()
            .map_err(|e| anyhow!("Failed to bind nested framebuffer: {e}"))?;
        // Smithay's draw_render_elements takes elements front-to-back, while
        // the UI builder emits them in paint order (background to foreground).
        // Reverse UI before adding surfaces so labels and controls aren't
        // culled behind their opaque panel backgrounds.
        let mut elements: Vec<drm::SurfaceElement> = self
            .state
            .shell_state
            .lock()
            .ok()
            .map(|shell| {
                let mut ui = crate::ui::render::render_ui_elements(
                    &shell,
                    size.w,
                    size.h,
                    [self.state.pointer_location.x, self.state.pointer_location.y],
                );
                ui.reverse();
                ui
            })
            .unwrap_or_default();
        let toplevels = self.state.xdg_shell_state.toplevel_surfaces();
        for surface in toplevels {
            let location = self
                .state
                .window_map
                .get(surface.wl_surface())
                .and_then(|id| {
                    self.state.shell_state.lock().ok().and_then(|shell| {
                        shell
                            .windows
                            .iter()
                            .find(|w| w.id == *id && w.visible)
                            .map(|w| {
                                let geometry = shell.animated_geometry(w, Instant::now());
                                let offset = surface_geometry_offset(surface.wl_surface());
                                (geometry[0] - offset.x, geometry[1] - offset.y)
                            })
                    })
                });
            let Some(location) = location else {
                continue;
            };
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                surface.wl_surface(),
                location,
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        for (surface, geometry) in self.state.popup_locations.iter() {
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                surface.wl_surface(),
                (geometry.loc.x, geometry.loc.y),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        let mut frame = renderer
            .render(&mut framebuffer, size, Transform::Flipped180)
            .map_err(|e| anyhow!("Failed to start nested render frame: {e}"))?;
        frame
            .clear(Color32F::new(0.08, 0.10, 0.14, 1.0), &[damage])
            .map_err(|e| anyhow!("Failed to clear nested frame: {e}"))?;
        draw_render_elements(&mut frame, 1.0, &elements, &[damage])
            .map_err(|e| anyhow!("Failed to draw nested surfaces: {e}"))?;
        let _ = frame
            .finish()
            .map_err(|e| anyhow!("Failed to finish nested frame: {e}"))?;

        let frame_time = self.started_at.elapsed().as_millis() as u32;
        for surface in self.state.xdg_shell_state.toplevel_surfaces() {
            send_frames_surface_tree(surface.wl_surface(), frame_time);
        }
        for (surface, _) in self.state.popup_locations.iter() {
            send_frames_surface_tree(surface.wl_surface(), frame_time);
        }

        drop(framebuffer);
        backend
            .submit(Some(&[damage]))
            .map_err(|e| anyhow!("Failed to present nested frame: {e}"))
    }

    fn render_physical(&mut self) -> Result<()> {
        let WaylandState {
            physical,
            xdg_shell_state,
            window_map,
            shell_state,
            popup_locations,
            pointer_location,
            ..
        } = &mut self.state;
        let Some(physical) = physical.as_mut() else {
            return Ok(());
        };
        if !physical.frame_ready() {
            return Ok(());
        }
        let (output_width, output_height) = physical.size();
        let mut elements: Vec<drm::SurfaceElement> = shell_state
            .lock()
            .ok()
            .map(|shell| {
                let mut ui = crate::ui::render::render_ui_elements(
                    &shell,
                    output_width,
                    output_height,
                    [pointer_location.x, pointer_location.y],
                );
                ui.reverse();
                ui
            })
            .unwrap_or_default();
        for surface in xdg_shell_state.toplevel_surfaces() {
            let location = window_map.get(surface.wl_surface()).and_then(|id| {
                shell_state.lock().ok().and_then(|shell| {
                    shell
                        .windows
                        .iter()
                        .find(|window| window.id == *id && window.visible)
                        .map(|window| {
                            let geometry = shell.animated_geometry(window, Instant::now());
                            let offset = surface_geometry_offset(surface.wl_surface());
                            (geometry[0] - offset.x, geometry[1] - offset.y)
                        })
                })
            });
            let Some(location) = location else {
                continue;
            };
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                &mut physical.renderer,
                surface.wl_surface(),
                location,
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        for (surface, geometry) in popup_locations.iter() {
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                &mut physical.renderer,
                surface.wl_surface(),
                (geometry.loc.x, geometry.loc.y),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        if physical.present(&elements)? {
            let frame_time = self.started_at.elapsed().as_millis() as u32;
            for surface in xdg_shell_state.toplevel_surfaces() {
                send_frames_surface_tree(surface.wl_surface(), frame_time);
            }
            for (surface, _) in popup_locations.iter() {
                send_frames_surface_tree(surface.wl_surface(), frame_time);
            }
        }
        Ok(())
    }
}

fn refresh_status_widgets(shell_state: &Arc<Mutex<ShellState>>) {
    let volume = std::process::Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|output| {
            if output.contains("[MUTED]") {
                "MUTE".to_string()
            } else {
                output
                    .split_whitespace()
                    .find_map(|part| part.parse::<f32>().ok())
                    .map(|value| format!("VOL {:>3}%", (value * 100.0).round() as u32))
                    .unwrap_or_else(|| "VOL --".to_string())
            }
        })
        .unwrap_or_else(|| "VOL --".to_string());
    let brightness = std::process::Command::new("brightnessctl")
        .arg("-m")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|output| output.trim().split(',').nth(4).map(str::to_owned))
        .map(|percent| format!("BRT {percent}"))
        .unwrap_or_else(|| "BRT --".to_string());
    let battery = std::fs::read_dir("/sys/class/power_supply")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|entry| {
            let path = entry.path();
            (std::fs::read_to_string(path.join("type")).ok()?.trim() == "Battery")
                .then(|| {
                    let capacity = std::fs::read_to_string(path.join("capacity")).ok()?;
                    let status = std::fs::read_to_string(path.join("status")).ok()?;
                    Some(format!(
                        "BAT {}%{}",
                        capacity.trim(),
                        if status.trim() == "Charging" { "+" } else { "" }
                    ))
                })
                .flatten()
        })
        .unwrap_or_else(|| "BAT --".to_string());
    let clock = std::process::Command::new("date")
        .args(["+%H:%M %a %d %b"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|output| output.trim().to_ascii_uppercase())
        .unwrap_or_else(|| "--:--".to_string());

    if let Ok(mut shell) = shell_state.lock() {
        for (id, text, click) in [
            ("waybar-volume", volume, Some("pavucontrol")),
            ("waybar-backlight", brightness, None),
            ("waybar-battery", battery, None),
            ("waybar-clock", clock, None),
        ] {
            shell.bar.push_widget(crate::ui::bar::BarWidget {
                id: id.to_string(),
                icon: None,
                text,
                click: click.map(str::to_string),
            });
        }
    }
}

fn process_keyboard_key(
    state: &mut WaylandState,
    keycode: smithay::backend::input::Keycode,
    key_state: smithay::backend::input::KeyState,
    time: u32,
) {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    let pressed = key_state == smithay::backend::input::KeyState::Pressed;
    keyboard.input::<(), _>(
        state,
        keycode,
        key_state,
        0.into(),
        time,
        |state, modifiers, key| {
            if !pressed {
                return FilterResult::Forward;
            }
            let symbol = key.modified_sym();
            let name = match symbol.raw() {
                keysyms::KEY_Return | keysyms::KEY_KP_Enter => "return".to_string(),
                keysyms::KEY_Tab => "tab".to_string(),
                keysyms::KEY_space => "space".to_string(),
                keysyms::KEY_Escape => "escape".to_string(),
                keysyms::KEY_BackSpace => "backspace".to_string(),
                keysyms::KEY_Left => "left".to_string(),
                keysyms::KEY_Right => "right".to_string(),
                keysyms::KEY_Up => "up".to_string(),
                keysyms::KEY_Down => "down".to_string(),
                _ => key
                    .raw_latin_sym_or_raw_current_sym()
                    .and_then(|symbol| symbol.key_char())
                    .filter(|ch| ch.is_ascii())
                    .map(|ch| ch.to_string())
                    .unwrap_or_default(),
            };
            let modifiers = crate::input::KeyModifiers::new(
                modifiers.logo,
                modifiers.ctrl,
                modifiers.shift,
                modifiers.alt,
            );
            let consumed = state.shell_state.lock().ok().is_some_and(|mut shell| {
                crate::input::process_key_event(&mut shell, &state.observer, &name, modifiers)
            });
            info!(
                "TTY keyboard event: keycode={:?} keysym={:?} name={:?} modifiers={:?} consumed={}",
                key,
                symbol.raw(),
                name,
                modifiers,
                consumed
            );
            if consumed {
                FilterResult::Intercept(())
            } else {
                FilterResult::Forward
            }
        },
    );
}

fn surface_under_pointer(
    state: &WaylandState,
    location: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    for (surface, popup_geometry) in state.popup_locations.iter().rev() {
        if location.x >= popup_geometry.loc.x as f64
            && location.y >= popup_geometry.loc.y as f64
            && location.x < (popup_geometry.loc.x + popup_geometry.size.w) as f64
            && location.y < (popup_geometry.loc.y + popup_geometry.size.h) as f64
        {
            return Some((
                surface.wl_surface().clone(),
                (popup_geometry.loc.x as f64, popup_geometry.loc.y as f64).into(),
            ));
        }
    }
    let shell = state.shell_state.lock().ok()?;
    shell.windows.iter().rev().find_map(|window| {
        let [x, y, width, height] = window.geometry;
        if !window.visible
            || location.x < x as f64
            || location.y < y as f64
            || location.x >= (x + width) as f64
            || location.y >= (y + height) as f64
        {
            return None;
        }
        let surface = state
            .window_map
            .iter()
            .find(|(_, id)| **id == window.id)
            .map(|(surface, _)| surface.clone())?;
        let offset = surface_geometry_offset(&surface);
        Some((
            surface,
            ((x - offset.x) as f64, (y - offset.y) as f64).into(),
        ))
    })
}

fn forward_pointer_axis<B: InputBackend>(state: &mut WaylandState, event: B::PointerAxisEvent)
where
    B::PointerAxisEvent: PointerAxisEvent<B>,
{
    let time = event.time_msec();
    state.route_pointer(time);
    let source = event.source();
    let mut frame = AxisFrame::new(time).source(source);
    for axis in [Axis::Horizontal, Axis::Vertical] {
        if let Some(amount) = event.amount(axis) {
            frame = frame.relative_direction(axis, event.relative_direction(axis));
            if source == AxisSource::Finger && amount == 0.0 {
                frame = frame.stop(axis);
            } else {
                frame = frame.value(axis, amount);
            }
        }
        if let Some(v120) = event.amount_v120(axis) {
            frame = frame.v120(axis, v120.round() as i32);
        }
    }
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.axis(state, frame);
        pointer.frame(state);
    }
}

fn surface_geometry_offset(surface: &WlSurface) -> Point<i32, Logical> {
    compositor::with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
            .map(|geometry| geometry.loc)
            .unwrap_or_default()
    })
}

impl Drop for WaylandServer {
    fn drop(&mut self) {
        info!(
            "Dropping WaylandServer (cleaning up {})",
            self.socket_path.display()
        );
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

fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surface, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}
