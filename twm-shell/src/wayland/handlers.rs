//! Smithay Wayland & XWayland protocol handler trait implementations for `WaylandState`.

use super::{ext_image_copy_capture, grabs, screencopy, ClientState, WaylandState};
use crate::ipc::observer::TwmEvent;
use crate::WindowEntry;
use log::debug;
use smithay::{
    backend::{allocator::dmabuf::Dmabuf, renderer::{utils::on_commit_buffer_handler, ImportDma}},
    delegate_compositor, delegate_cursor_shape, delegate_data_control, delegate_dmabuf,
    delegate_idle_inhibit, delegate_idle_notify, delegate_layer_shell, delegate_output,
    delegate_pointer_constraints, delegate_primary_selection, delegate_relative_pointer,
    delegate_seat, delegate_session_lock, delegate_shm, delegate_xdg_decoration,
    delegate_xdg_shell, delegate_xwayland_shell,
    desktop::{find_popup_root_surface, layer_map_for_output, LayerSurface, PopupKeyboardGrab, PopupKind, PopupPointerGrab, WindowSurfaceType},
    input::{
        pointer::{CursorImageStatus, GrabStartData as PointerGrabStartData, PointerHandle},
        Seat, SeatHandler, SeatState,
    },
    output::Output,
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
            shell::server::xdg_toplevel::{self, ResizeEdge},
        },
        wayland_server::{
            protocol::{wl_buffer, wl_output, wl_seat, wl_surface::WlSurface},
            Client, Resource,
        },
    },
    utils::{IsAlive, Logical, Point, Rectangle, Serial, Size, SERIAL_COUNTER},
    wayland::{
        buffer::BufferHandler,
        compositor::{self, get_role, CompositorClientState, CompositorHandler, CompositorState},
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        output::OutputHandler,
        pointer_constraints::{with_pointer_constraint, PointerConstraintsHandler},
        selection::{
            data_device::{
                request_data_device_client_selection, set_data_device_focus, ClientDndGrabHandler,
                DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
            primary_selection::{set_primary_focus, PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{DataControlHandler, DataControlState},
            SelectionHandler, SelectionSource, SelectionTarget,
        },
        session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
        shell::{
            wlr_layer::{Layer as WlrLayer, LayerSurface as WlrLayerSurface, WlrLayerShellHandler, WlrLayerShellState, LAYER_SURFACE_ROLE},
            xdg::{decoration::XdgDecorationHandler, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState},
        },
        shm::{ShmHandler, ShmState},
        tablet_manager::TabletSeatHandler,
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        xwm::{ResizeEdge as X11ResizeEdge, XwmId},
        X11Surface, X11Wm, XWaylandClientData, XwmHandler,
    },
};
use std::time::Instant;

impl CompositorHandler for WaylandState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(cs) = client.get_data::<ClientState>() {
            &cs.compositor_state
        } else if let Some(xwayland_cs) = client.get_data::<XWaylandClientData>() {
            &xwayland_cs.compositor_state
        } else {
            unreachable!("unknown client data type")
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.popup_manager.commit(surface);

        if get_role(surface) == Some(LAYER_SURFACE_ROLE) {
            self.needs_render = true;
            let layer_surface = {
                let map = layer_map_for_output(&self.output);
                map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                    .cloned()
            };
            if let Some(layer) = layer_surface {
                let initial_configure_sent = compositor::with_states(surface, |states| {
                    states
                        .data_map
                        .get::<smithay::wayland::shell::wlr_layer::LayerSurfaceData>()
                        .and_then(|d| d.lock().ok())
                        .is_some_and(|attrs| attrs.initial_configure_sent)
                });
                if !initial_configure_sent {
                    layer.layer_surface().send_configure();
                }
            }
            self.update_layer_work_area();
            self.sync_seat_focus();
            return;
        }

        // S2 Fix: track mapped state on surface commits.
        // A toplevel is mapped when a buffer is attached, and unmapped on null buffer commit.
        if self.known_toplevels.contains_key(surface) {
            let has_buffer =
                smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
                    s.buffer().is_some()
                })
                .unwrap_or(false);

            if has_buffer {
                if let Some(&id) = self.window_map.get(surface) {
                    self.update_window_from_surface(surface);
                    let visible = self
                        .shell_state
                        .lock()
                        .ok()
                        .and_then(|s| s.windows.iter().find(|w| w.id == id).map(|w| w.visible))
                        .unwrap_or(true);
                    if visible {
                        self.needs_render = true;
                    }
                } else {
                    self.register_toplevel_surface(surface);
                    self.needs_render = true;
                }
            } else if self.window_map.contains_key(surface) {
                self.unregister_toplevel(surface);
                self.needs_render = true;
            }
            return;
        }

        // Non-toplevel surfaces (popups, subsurfaces, cursor, dnd, lock, X11 override-redirect).
        self.needs_render = true;
    }
}

impl BufferHandler for WaylandState {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl DmabufHandler for WaylandState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        let imported = if let Some(physical) = self.physical.as_mut() {
            physical.renderer.import_dmabuf(&dmabuf, None).is_ok()
        } else if let Some(backend) = self.nested.as_mut() {
            backend.renderer().import_dmabuf(&dmabuf, None).is_ok()
        } else if let Some(gpu) = self.headless_gpu.as_mut() {
            gpu.renderer.import_dmabuf(&dmabuf, None).is_ok()
        } else {
            false
        };
        if imported {
            let _ = notifier.successful::<WaylandState>();
        } else {
            notifier.failed();
        }
    }
}

impl XdgShellHandler for WaylandState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let predicted = self
            .shell_state
            .lock()
            .ok()
            .map(|s| crate::wm::predict_next_client_size(&s));
        let bounds = self
            .shell_state
            .lock()
            .ok()
            .map(|s| (s.output_size[0].max(1), s.output_size[1].max(1)).into());
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
            if let Some([w, h]) = predicted {
                state.size = Some((w, h).into());
            }
            state.bounds = bounds;
        });
        surface.send_configure();
        // Store as known toplevel; register into window list when the client commits its first buffer.
        self.known_toplevels
            .insert(surface.wl_surface().clone(), surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        // xdg_positioner::get_geometry ignores the client's constraint
        // adjustment hints. Supply the output bounds in root-window
        // coordinates so menus flip/slide back onto the visible desktop.
        let popup_kind = PopupKind::Xdg(surface.clone());
        let geometry = find_popup_root_surface(&popup_kind)
            .ok()
            .and_then(|root| {
                let shell = self.shell_state.lock().ok()?;
                let window = shell.windows.iter().find(|window| {
                    self.window_wl_surface(window.id)
                        .is_some_and(|wl_surface| wl_surface == root)
                })?;
                let [x, y, _, _] = if window.floating {
                    window.floating_geometry.unwrap_or(window.geometry)
                } else {
                    window.geometry
                };
                let target = Rectangle::new(
                    Point::from((-x, -y)),
                    Size::from((shell.output_size[0].max(1), shell.output_size[1].max(1))),
                );
                Some(positioner.get_unconstrained_geometry(target))
            })
            .unwrap_or_else(|| positioner.get_geometry());
        surface.with_pending_state(|state| state.geometry = geometry);
        if let Err(error) = surface.send_configure() {
            debug!("Could not configure popup: {error}");
        }
        if let Err(error) = self.popup_manager.track_popup(PopupKind::Xdg(surface)) {
            debug!("Could not track popup: {error}");
        }
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.popup_manager.cleanup();
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Ok(mut grab) = self
            .popup_manager
            .grab_popup(root, kind, &seat, serial)
        else {
            return;
        };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || grab
                        .previous_serial()
                        .is_some_and(|prev| keyboard.has_grab(prev)))
            {
                grab.ungrab(smithay::desktop::PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || grab
                        .previous_serial()
                        .is_some_and(|prev| pointer.has_grab(prev)))
            {
                grab.ungrab(smithay::desktop::PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, smithay::input::pointer::Focus::Keep);
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let geometry = positioner.get_geometry();
        surface.with_pending_state(|state| state.geometry = geometry);
        surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.known_toplevels.remove(surface.wl_surface());
        self.unregister_toplevel(surface.wl_surface());
        self.popup_manager.cleanup();
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else {
            return;
        };
        if !pointer.has_grab(serial) {
            // Allow interactive move for the window owning `surface`.
            let Some(&window_id) = self.window_map.get(surface.wl_surface()) else {
                return;
            };
            let initial_loc = self
                .shell_state
                .lock()
                .ok()
                .and_then(|shell| {
                    shell
                        .windows
                        .iter()
                        .find(|w| w.id == window_id)
                        .map(|w| (w.geometry[0], w.geometry[1]).into())
                })
                .unwrap_or_default();
            let grab = grabs::MoveSurfaceGrab {
                start_data: PointerGrabStartData {
                    focus: None,
                    button: 0x110,
                    location: self.pointer_location,
                },
                window_id,
                initial_window_loc: initial_loc,
            };
            pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: ResizeEdge,
    ) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else {
            return;
        };
        let Some(&window_id) = self.window_map.get(surface.wl_surface()) else {
            return;
        };
        let initial_geometry = self
            .shell_state
            .lock()
            .ok()
            .and_then(|shell| {
                shell
                    .windows
                    .iter()
                    .find(|w| w.id == window_id)
                    .map(|w| w.geometry)
            })
            .unwrap_or([0, 24, 800, 600]);
        let grab = grabs::ResizeSurfaceGrab {
            start_data: PointerGrabStartData {
                focus: None,
                button: 0x111,
                location: self.pointer_location,
            },
            window_id,
            edges,
            initial_geometry,
        };
        pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<wl_output::WlOutput>,
    ) {
        if let Some(&id) = self.window_map.get(surface.wl_surface()) {
            if let Ok(mut shell) = self.shell_state.lock() {
                if let Some(w) = shell.windows.iter_mut().find(|w| w.id == id) {
                    w.fullscreen = true;
                }
                crate::wm::recompute_current_layout(&mut shell);
            }
            self.reconfigure_windows();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(&id) = self.window_map.get(surface.wl_surface()) {
            if let Ok(mut shell) = self.shell_state.lock() {
                if let Some(w) = shell.windows.iter_mut().find(|w| w.id == id) {
                    w.fullscreen = false;
                }
                crate::wm::recompute_current_layout(&mut shell);
            }
            self.reconfigure_windows();
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        surface.send_configure();
    }

    fn minimize_request(&mut self, _surface: ToplevelSurface) {}
}

impl XdgDecorationHandler for WaylandState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }
}

impl TabletSeatHandler for WaylandState {}

impl WlrLayerShellHandler for WaylandState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<wl_output::WlOutput>,
        _layer: WlrLayer,
        namespace: String,
    ) {
        let target_output = output
            .as_ref()
            .and_then(Output::from_resource)
            .unwrap_or_else(|| self.output.clone());
        let layer_surface = LayerSurface::new(surface.clone(), namespace);
        {
            let mut map = layer_map_for_output(&target_output);
            if let Err(error) = map.map_layer(&layer_surface) {
                debug!("Failed to map layer surface: {error:?}");
            }
        }
        surface.send_configure();
        self.update_layer_work_area();
        self.sync_seat_focus();
    }

    fn new_popup(&mut self, parent: WlrLayerSurface, popup: PopupSurface) {
        let geometry = popup.with_pending_state(|state| state.geometry);
        let _ = parent;
        if let Err(error) = popup.send_configure() {
            debug!("Could not configure layer popup ({geometry:?}): {error}");
        }
        if let Err(error) = self.popup_manager.track_popup(PopupKind::Xdg(popup)) {
            debug!("Could not track layer popup: {error}");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let outputs = self.outputs.clone();
        for out in &outputs {
            let existing = {
                let map = layer_map_for_output(out);
                map.layer_for_surface(surface.wl_surface(), WindowSurfaceType::TOPLEVEL)
                    .cloned()
            };
            if let Some(layer) = existing {
                layer_map_for_output(out).unmap_layer(&layer);
            }
        }
        self.update_layer_work_area();
        self.sync_seat_focus();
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

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|s| s.client());
        set_data_device_focus(&self.display_handle, seat, client.clone());
        set_primary_focus(&self.display_handle, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.needs_render = true;
    }
}

impl OutputHandler for WaylandState {}

impl SelectionHandler for WaylandState {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        seat: Seat<Self>,
    ) {
        if ty != SelectionTarget::Clipboard {
            return;
        }
        let Some(source) = source else {
            self.pending_clipboard_read = None;
            return;
        };
        let mimes = source.mime_types();
        let image_mime = ["image/png", "image/jpeg", "image/webp", "image/bmp"]
            .into_iter()
            .find(|cand| mimes.iter().any(|m| m == cand));
        let (mime, is_image) = if let Some(img_m) = image_mime {
            (img_m, true)
        } else if let Some(txt_m) = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]
            .into_iter()
            .find(|cand| mimes.iter().any(|m| m == cand))
        {
            (txt_m, false)
        } else if let Some(txt_m) = mimes.iter().find(|m| m.starts_with("text/")) {
            (txt_m.as_str(), false)
        } else {
            self.pending_clipboard_read = None;
            return;
        };
        // Smithay invokes `new_selection` before updating `SeatData`'s active
        // clipboard source, so defer `request_data_device_client_selection`
        // until after `dispatch_clients` finishes.
        self.pending_clipboard_read = Some(super::PendingClipboardRead {
            seat,
            mime: mime.to_string(),
            is_image,
        });
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: std::os::unix::io::OwnedFd,
        _seat: Seat<Self>,
        _user_data: &Self::SelectionUserData,
    ) {
        if ty != SelectionTarget::Clipboard {
            return;
        }
        let copy = self
            .shell_state
            .lock()
            .ok()
            .and_then(|s| s.clipboard.server_copy.clone());
        let Some(copy) = copy else {
            return;
        };
        let payload: Vec<u8> = match copy {
            crate::ui::clipboard::ClipboardCopy::Text(text) => {
                if !matches!(
                    mime_type.as_str(),
                    "text/plain;charset=utf-8" | "text/plain" | "UTF8_STRING"
                ) {
                    return;
                }
                text.into_bytes()
            }
            crate::ui::clipboard::ClipboardCopy::Image { mime, bytes } => {
                if mime_type != mime {
                    return;
                }
                bytes
            }
        };
        std::thread::spawn(move || {
            use std::io::Write;
            let mut file = std::fs::File::from(fd);
            let _ = file.write_all(&payload);
        });
    }
}

impl WaylandState {
    /// Drain a queued clipboard read after `dispatch_clients` has updated `SeatData`.
    pub(super) fn process_pending_clipboard_read(&mut self) {
        let Some(pending) = self.pending_clipboard_read.take() else {
            return;
        };
        let Ok((read_fd, write_fd)) = nix::unistd::pipe() else {
            return;
        };
        if request_data_device_client_selection(&pending.seat, pending.mime.clone(), write_fd).is_err()
        {
            return;
        }
        let mime_owned = pending.mime;
        let is_image = pending.is_image;
        let shell_state = std::sync::Arc::clone(&self.shell_state);
        std::thread::spawn(move || {
            use std::io::Read;
            let mut file = std::fs::File::from(read_fd);
            let max_bytes = if is_image {
                crate::ui::clipboard::MAX_IMAGE_BYTES
            } else {
                64 * 1024
            };
            let mut buf = Vec::with_capacity(if is_image { 64 * 1024 } else { 4096 });
            let mut chunk = [0u8; 16384];
            while buf.len() < max_bytes {
                let want = chunk.len().min(max_bytes - buf.len());
                match file.read(&mut chunk[..want]) {
                    Ok(0) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if !buf.is_empty() {
                if is_image {
                    if let Ok(mut s) = shell_state.lock() {
                        s.clipboard.push_image(mime_owned, buf);
                        s.wake_compositor();
                    }
                } else if let Ok(text) = String::from_utf8(buf) {
                    if let Ok(mut s) = shell_state.lock() {
                        s.clipboard.push_text(text);
                        s.wake_compositor();
                    }
                }
            }
        });
    }
}

impl DataDeviceHandler for WaylandState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl PrimarySelectionHandler for WaylandState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl DataControlHandler for WaylandState {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}

impl IdleNotifierHandler for WaylandState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl IdleInhibitHandler for WaylandState {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.insert(surface);
        self.idle_notifier_state.set_is_inhibited(true);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.remove(&surface);
        self.idle_inhibitors.retain(|s| s.alive());
        self.idle_notifier_state
            .set_is_inhibited(!self.idle_inhibitors.is_empty());
    }
}

impl SessionLockHandler for WaylandState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        self.session_locked = true;
        self.pending_lock = Some(confirmation);
        self.needs_render = true;
        self.sync_seat_focus();
    }

    fn unlock(&mut self) {
        self.session_locked = false;
        self.pending_lock = None;
        self.lock_surfaces.clear();
        self.needs_render = true;
        self.sync_seat_focus();
    }

    fn new_surface(&mut self, surface: LockSurface, output: wl_output::WlOutput) {
        let target_output = Output::from_resource(&output).unwrap_or_else(|| self.output.clone());
        let size = target_output
            .current_mode()
            .map(|mode| (mode.size.w as u32, mode.size.h as u32))
            .unwrap_or((1920, 1080));
        surface.with_pending_state(|state| {
            state.size = Some(size.into());
        });
        surface.send_configure();
        self.lock_surfaces
            .insert(target_output.name().to_string(), surface);
        self.needs_render = true;
        self.sync_seat_focus();
    }
}

impl PointerConstraintsHandler for WaylandState {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if let Some(current_focus) = pointer.current_focus() {
            if &current_focus == surface {
                with_pointer_constraint(surface, pointer, |constraint| {
                    if let Some(constraint) = constraint {
                        constraint.activate();
                    }
                });
            }
        }
    }

    fn cursor_position_hint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        _location: Point<f64, Logical>,
    ) {
    }
}

impl screencopy::ScreencopyHandler for WaylandState {
    fn output_size(&self, output: Option<&Output>) -> Size<i32, Logical> {
        output
            .unwrap_or(&self.output)
            .current_mode()
            .map(|mode| (mode.size.w, mode.size.h).into())
            .unwrap_or((1920, 1080).into())
    }

    fn queue_screencopy(&mut self, request: screencopy::PendingScreencopy) {
        self.pending_screencopies.push(request);
        self.needs_render = true;
    }
}

impl ext_image_copy_capture::ExtImageCopyCaptureHandler for WaylandState {
    fn output_size(&self, output: Option<&Output>) -> Size<i32, Logical> {
        screencopy::ScreencopyHandler::output_size(self, output)
    }

    fn queue_ext_capture(&mut self, request: ext_image_copy_capture::PendingExtCapture) {
        self.pending_ext_captures.push(request);
        self.needs_render = true;
    }
}

impl XWaylandShellHandler for WaylandState {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }
}

impl XwmHandler for WaylandState {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.x11_wm
            .as_mut()
            .expect("x11_wm requested before initialization")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_override_redirect.push(window);
        self.needs_render = true;
    }

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if window.is_override_redirect() {
            let _ = window.set_mapped(true);
            return;
        }
        self.window_counter += 1;
        let id = self.window_counter;
        let title_str = window.title();
        let app_id_str = window.class();
        let geom = window.geometry();
        let is_floating = window.is_popup() || window.is_transient_for().is_some();

        let mut entry = WindowEntry {
            id,
            title: title_str.clone(),
            app_id: app_id_str.clone(),
            tag: 1,
            geometry: [geom.loc.x, geom.loc.y, geom.size.w.max(1), geom.size.h.max(1)],
            floating: is_floating,
            fullscreen: window.is_fullscreen(),
            focused: true,
            visible: true,
            floating_geometry: is_floating.then_some([
                geom.loc.x,
                geom.loc.y,
                geom.size.w.max(100),
                geom.size.h.max(80),
            ]),
            output_name: String::new(),
            scratchpad: false,
            pid: window.pid().map(|p| p as i32),
            swallowed_by: None,
        };

        if let Ok(mut s) = self.shell_state.lock() {
            entry.tag = if s.active_tags != 0 { s.active_tags } else { 1 };
            entry.output_name = s.output.clone();
            if !crate::wm::swallow::try_swallow_on_map(&mut s, &mut entry) {
                s.windows.push(entry.clone());
            }
            let scale = s.anim_scale();
            s.ui_anim.notify_window_mapped(id, Instant::now(), scale);
            crate::wm::update_focus(&mut s, &self.observer, Some(id));
            crate::wm::recompute_current_layout(&mut s);
            if let Some(w) = s.windows.iter().find(|w| w.id == id) {
                entry.geometry = w.geometry;
            }
        }

        let client_rect = crate::wm::client_geometry(entry.geometry, entry.fullscreen);
        let _ = window.configure(Rectangle::new(
            (client_rect[0], client_rect[1]).into(),
            (client_rect[2], client_rect[3]).into(),
        ));
        let _ = window.set_mapped(true);
        self.x11_surfaces.insert(id, window);

        if crate::power::is_game_app(&app_id_str) {
            if let Some(pid) = entry.pid {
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
        self.sync_seat_focus();
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        if !self
            .x11_override_redirect
            .iter()
            .any(|w| w.window_id() == window.window_id())
        {
            self.x11_override_redirect.push(window);
        }
        self.needs_render = true;
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_override_redirect
            .retain(|w| w.window_id() != window.window_id());
        if let Some(id) = self
            .x11_surfaces
            .iter()
            .find(|(_, w)| w.window_id() == window.window_id())
            .map(|(&id, _)| id)
        {
            self.x11_surfaces.remove(&id);
            let mut unmapped_game = false;
            if let Ok(mut s) = self.shell_state.lock() {
                if let Some(w) = s.windows.iter().find(|w| w.id == id) {
                    if crate::power::is_game_app(&w.app_id) || s.game_window_id == Some(id) {
                        unmapped_game = true;
                    }
                }
                s.windows.retain(|w| w.id != id);
                let unswallowed = crate::wm::swallow::unswallow_on_close(&mut s, id);
                crate::wm::remove_focus(&mut s.focus_stack, id);
                if s.focused_id == id || unswallowed.is_some() {
                    crate::wm::update_focus(&mut s, &self.observer, unswallowed);
                }
                crate::wm::recompute_current_layout(&mut s);
            }
            if unmapped_game {
                let remaining_games = self
                    .shell_state
                    .lock()
                    .map(|s| s.windows.iter().any(|w| crate::power::is_game_app(&w.app_id)))
                    .unwrap_or(false);
                if !remaining_games {
                    crate::power::stop_game_mode(
                        &self.shell_state,
                        &self.observer,
                        "game_window_closed",
                    );
                }
            }
            self.observer.broadcast(TwmEvent::WindowUnmapped { id });
            self.sync_seat_focus();
        }
        self.needs_render = true;
    }

    fn destroyed_window(&mut self, xwm: XwmId, window: X11Surface) {
        self.unmapped_window(xwm, window);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<smithay::xwayland::xwm::Reorder>,
    ) {
        let mut geom = window.geometry();
        if window.is_override_redirect() {
            if let Some(x) = x {
                geom.loc.x = x;
            }
            if let Some(y) = y {
                geom.loc.y = y;
            }
            if let Some(w) = w {
                geom.size.w = w as i32;
            }
            if let Some(h) = h {
                geom.size.h = h as i32;
            }
            let _ = window.configure(geom);
            self.needs_render = true;
            return;
        }
        if let Some(id) = self
            .x11_surfaces
            .iter()
            .find(|(_, w)| w.window_id() == window.window_id())
            .map(|(&id, _)| id)
        {
            if let Ok(shell) = self.shell_state.lock() {
                if let Some(entry) = shell.windows.iter().find(|entry| entry.id == id) {
                    let client_rect = crate::wm::client_geometry(entry.geometry, entry.fullscreen);
                    let _ = window.configure(Rectangle::new(
                        (client_rect[0], client_rect[1]).into(),
                        (client_rect[2], client_rect[3]).into(),
                    ));
                    return;
                }
            }
        }
        let _ = window.configure(geom);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        _window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        self.needs_render = true;
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        button: u32,
        resize_edge: X11ResizeEdge,
    ) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(window_id) = self
            .x11_surfaces
            .iter()
            .find(|(_, w)| w.window_id() == window.window_id())
            .map(|(&id, _)| id)
        else {
            return;
        };
        let initial_geometry = self
            .shell_state
            .lock()
            .ok()
            .and_then(|shell| {
                shell
                    .windows
                    .iter()
                    .find(|w| w.id == window_id)
                    .map(|w| w.geometry)
            })
            .unwrap_or([0, 24, 800, 600]);
        let edges = match resize_edge {
            X11ResizeEdge::Top => ResizeEdge::Top,
            X11ResizeEdge::Bottom => ResizeEdge::Bottom,
            X11ResizeEdge::Left => ResizeEdge::Left,
            X11ResizeEdge::TopLeft => ResizeEdge::TopLeft,
            X11ResizeEdge::BottomLeft => ResizeEdge::BottomLeft,
            X11ResizeEdge::Right => ResizeEdge::Right,
            X11ResizeEdge::TopRight => ResizeEdge::TopRight,
            X11ResizeEdge::BottomRight => ResizeEdge::BottomRight,
        };
        let grab = grabs::ResizeSurfaceGrab {
            start_data: PointerGrabStartData {
                focus: None,
                button,
                location: self.pointer_location,
            },
            window_id,
            edges,
            initial_geometry,
        };
        pointer.set_grab(
            self,
            grab,
            SERIAL_COUNTER.next_serial(),
            smithay::input::pointer::Focus::Clear,
        );
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, button: u32) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(window_id) = self
            .x11_surfaces
            .iter()
            .find(|(_, w)| w.window_id() == window.window_id())
            .map(|(&id, _)| id)
        else {
            return;
        };
        let initial_loc = self
            .shell_state
            .lock()
            .ok()
            .and_then(|shell| {
                shell
                    .windows
                    .iter()
                    .find(|w| w.id == window_id)
                    .map(|w| (w.geometry[0], w.geometry[1]).into())
            })
            .unwrap_or_default();
        let grab = grabs::MoveSurfaceGrab {
            start_data: PointerGrabStartData {
                focus: None,
                button,
                location: self.pointer_location,
            },
            window_id,
            initial_window_loc: initial_loc,
        };
        pointer.set_grab(
            self,
            grab,
            SERIAL_COUNTER.next_serial(),
            smithay::input::pointer::Focus::Clear,
        );
    }
}

impl ClientDndGrabHandler for WaylandState {
    fn started(
        &mut self,
        _source: Option<smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource>,
        icon: Option<WlSurface>,
        _seat: Seat<Self>,
    ) {
        self.dnd_icon = icon;
        self.needs_render = true;
    }

    fn dropped(
        &mut self,
        _target: Option<WlSurface>,
        _validated: bool,
        _seat: Seat<Self>,
    ) {
        self.dnd_icon = None;
        self.needs_render = true;
    }
}

impl ServerDndGrabHandler for WaylandState {
    fn send(&mut self, _mime_type: String, _fd: std::os::fd::OwnedFd, _seat: Seat<Self>) {}
}

delegate_compositor!(WaylandState);
delegate_xdg_shell!(WaylandState);
delegate_xdg_decoration!(WaylandState);
delegate_layer_shell!(WaylandState);
delegate_shm!(WaylandState);
delegate_dmabuf!(WaylandState);
delegate_seat!(WaylandState);
delegate_output!(WaylandState);
delegate_cursor_shape!(WaylandState);
delegate_primary_selection!(WaylandState);
delegate_data_control!(WaylandState);
delegate_idle_notify!(WaylandState);
delegate_idle_inhibit!(WaylandState);
delegate_session_lock!(WaylandState);
delegate_pointer_constraints!(WaylandState);
delegate_relative_pointer!(WaylandState);
delegate_xwayland_shell!(WaylandState);
smithay::delegate_data_device!(WaylandState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1: ()
] => screencopy::ScreencopyManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1: screencopy::ScreencopyFrameData
] => screencopy::ScreencopyManagerState);
smithay::reexports::wayland_server::delegate_global_dispatch!(WaylandState: [
    wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1: ()
] => screencopy::ScreencopyManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols::ext::image_capture_source::v1::server::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1: ()
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_global_dispatch!(WaylandState: [
    wayland_protocols::ext::image_capture_source::v1::server::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1: ()
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols::ext::image_capture_source::v1::server::ext_image_capture_source_v1::ExtImageCaptureSourceV1: ext_image_copy_capture::ExtCaptureSourceData
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1: ()
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_global_dispatch!(WaylandState: [
    wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1: ()
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1: ext_image_copy_capture::ExtCaptureSessionData
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_cursor_session_v1::ExtImageCopyCaptureCursorSessionV1: ext_image_copy_capture::ExtCaptureCursorSessionData
] => ext_image_copy_capture::ExtImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(WaylandState: [
    wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1: ext_image_copy_capture::ExtCaptureFrameData
] => ext_image_copy_capture::ExtImageCopyCaptureState);

// ---------------------------------------------------------------------------
// Wayland Server Wrapper
// ---------------------------------------------------------------------------

