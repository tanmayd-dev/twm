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
        allocator::dmabuf::Dmabuf,
        input::{
            AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
            KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
        },
        libinput::LibinputInputBackend,
        renderer::{
            damage::OutputDamageTracker,
            element::{surface::render_elements_from_surface_tree, Kind},
            gles::GlesRenderer,
            utils::on_commit_buffer_handler,
            Color32F, ImportDma,
        },
        winit::{self, WinitEvent},
    },
    delegate_compositor, delegate_cursor_shape, delegate_data_control, delegate_dmabuf,
    delegate_idle_inhibit, delegate_idle_notify, delegate_layer_shell, delegate_output,
    delegate_pointer_constraints, delegate_primary_selection, delegate_relative_pointer,
    delegate_seat, delegate_session_lock, delegate_shm, delegate_xdg_decoration,
    delegate_xdg_shell, delegate_xwayland_shell,
    desktop::{
        find_popup_root_surface, layer_map_for_output, utils::under_from_surface_tree,
        LayerSurface, PopupKeyboardGrab, PopupKind, PopupManager, PopupPointerGrab,
        WindowSurfaceType,
    },
    input::{
        keyboard::{keysyms, FilterResult, XkbConfig},
        pointer::{
            AxisFrame, ButtonEvent, CursorImageStatus, GrabStartData as PointerGrabStartData,
            MotionEvent, PointerHandle, RelativeMotionEvent,
        },
        Seat, SeatHandler, SeatState,
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            generic::Generic, ping, EventLoop, Interest, Mode as CalloopMode, PostAction,
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
            shell::server::xdg_toplevel::{self, ResizeEdge},
        },
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_buffer, wl_output, wl_seat, wl_surface::WlSurface},
            Client, Display, ListeningSocket, Resource,
        },
    },
    utils::{
        IsAlive, Logical, Physical, Point, Rectangle, Serial, Size, Transform, SERIAL_COUNTER,
    },
    wayland::{
        alpha_modifier::AlphaModifierState,
        buffer::BufferHandler,
        compositor::{
            self, get_role, CompositorClientState, CompositorHandler, CompositorState,
        },
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState},
        fifo::FifoManagerState,
        foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState},
        fractional_scale::FractionalScaleManagerState,
        idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState},
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
        output::{OutputHandler, OutputManagerState},
        pointer_constraints::{
            with_pointer_constraint, PointerConstraintsHandler, PointerConstraintsState,
        },
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        selection::{
            data_device::{
                set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
                ServerDndGrabHandler,
            },
            primary_selection::{set_primary_focus, PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{DataControlHandler, DataControlState},
            SelectionHandler,
        },
        session_lock::{
            LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
        },
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer as WlrLayer, LayerSurface as WlrLayerSurface,
                WlrLayerShellHandler, WlrLayerShellState, LAYER_SURFACE_ROLE,
            },
            xdg::{
                decoration::{XdgDecorationHandler, XdgDecorationState},
                PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
                XdgShellState, XdgToplevelSurfaceData,
            },
        },
        shm::{ShmHandler, ShmState},
        single_pixel_buffer::SinglePixelBufferState,
        tablet_manager::TabletSeatHandler,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        xwm::{ResizeEdge as X11ResizeEdge, XwmId},
        X11Surface, X11Wm, XWayland, XWaylandClientData, XWaylandEvent, XwmHandler,
    },
};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, OnceLock},
};

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::{ShellState, WindowEntry};

pub mod cursor;
pub mod drm;
pub mod grabs;
pub mod headless_gpu;
pub mod protocols;
pub mod screencopy;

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
    pub xdg_decoration_state: XdgDecorationState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub output_manager_state: OutputManagerState,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: DataControlState,
    pub cursor_shape_state: CursorShapeManagerState,
    pub idle_notifier_state: IdleNotifierState<Self>,
    pub idle_inhibit_state: IdleInhibitManagerState,
    pub idle_inhibitors: HashSet<WlSurface>,
    pub session_lock_state: SessionLockManagerState,
    pub session_locked: bool,
    pub pending_lock: Option<SessionLocker>,
    pub lock_surfaces: HashMap<String, LockSurface>,
    pub pointer_constraints_state: PointerConstraintsState,
    pub relative_pointer_state: RelativePointerManagerState,
    pub screencopy_state: screencopy::ScreencopyManagerState,
    pub pending_screencopies: Vec<screencopy::PendingScreencopy>,
    pub viewporter_state: ViewporterState,
    pub presentation_state: PresentationState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub single_pixel_buffer_state: SinglePixelBufferState,
    pub xdg_activation_state: XdgActivationState,
    pub content_type_state: ContentTypeState,
    pub alpha_modifier_state: AlphaModifierState,
    pub pointer_gestures_state: PointerGesturesState,
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub fifo_manager_state: FifoManagerState,
    pub drm_syncobj_state: Option<DrmSyncobjState>,
    pub xwayland_shell_state: XWaylandShellState,
    pub x11_wm: Option<X11Wm>,
    pub x11_surfaces: HashMap<u32, X11Surface>,
    pub x11_override_redirect: Vec<X11Surface>,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub output: Output,
    pub outputs: Vec<Output>,
    pub display_handle: smithay::reexports::wayland_server::DisplayHandle,
    pub shell_state: Arc<Mutex<ShellState>>,
    pub observer: Arc<ObserverHub>,
    pub window_counter: u32,
    pub window_map: HashMap<WlSurface, u32>,
    pub window_id_to_surface: HashMap<u32, WlSurface>,
    pub known_toplevels: HashMap<WlSurface, ToplevelSurface>,
    pub foreign_handles: HashMap<u32, ForeignToplevelHandle>,
    pub popup_manager: PopupManager,
    pub cursor_status: CursorImageStatus,
    pub(crate) cursor_cache: cursor::CursorCache,
    pub last_seat_focused_id: u32,
    pub last_spotlight_visible: bool,
    pub intercepted_keycodes: HashSet<u32>,
    pub needs_render: bool,
    pub nested_close_requested: bool,
    pub frame_seq: u64,
    pub started_at: Instant,
    physical: Option<drm::PhysicalBackend>,
    nested: Option<winit::WinitGraphicsBackend<GlesRenderer>>,
    nested_damage: Option<OutputDamageTracker>,
    nested_has_presented: bool,
    headless_gpu: Option<headless_gpu::HeadlessGpuState>,
    pointer_location: Point<f64, Logical>,
    pub(super) frame_scratch_roots: Vec<WlSurface>,
    pub(super) frame_scratch_clients: Vec<Client>,
    window_slots_scratch: Vec<(WindowSlot, [i32; 4])>,
    finger_scroll_filter: [FingerAxisFilter; 2],
    pub(crate) key_dispatch:
        fn(&mut ShellState, &Arc<ObserverHub>, &str, crate::input::KeyModifiers) -> bool,
    pub(crate) ui_click_dispatch: fn(&mut WaylandState, f64, f64) -> bool,
    pub(crate) ui_hover_dispatch: fn(&mut WaylandState, f64, f64),
}

#[derive(Debug, Clone, Copy, Default)]
struct FingerAxisFilter {
    active: bool,
    last_time_ms: u32,
    ema_abs: f64,
    last_amount: f64,
    samples: u32,
}

impl FingerAxisFilter {
    /// Smooth out spurious hardware finger-lift spikes and post-pause release jumps
    /// while leaving normal scrolling and smooth fast flicks untouched.
    fn filter(&mut self, time_ms: u32, amount: f64) -> Option<f64> {
        if amount == 0.0 {
            *self = Self::default();
            return Some(0.0);
        }
        let dt = time_ms.saturating_sub(self.last_time_ms);
        if !self.active || dt > 120 {
            let clamped = amount.clamp(-28.0, 28.0);
            self.active = true;
            self.last_time_ms = time_ms;
            self.ema_abs = clamped.abs();
            self.last_amount = clamped;
            self.samples = 1;
            return Some(clamped);
        }

        self.samples += 1;
        let mut filtered = amount;
        if self.samples >= 2 {
            if self.last_amount != 0.0
                && filtered.signum() != self.last_amount.signum()
                && filtered.abs() > 10.0
            {
                // Ignore sudden opposite-direction rebound when lifting fingers.
                self.last_time_ms = time_ms;
                return None;
            }
            if dt >= 35 && filtered.abs() > 12.0 {
                // Lifting fingers after a brief pause shouldn't launch a large jump.
                filtered = filtered.signum() * 8.0;
            } else {
                let spike_limit = (self.ema_abs * 3.0).max(24.0);
                if filtered.abs() > spike_limit {
                    let cap = (self.ema_abs * 1.35).clamp(10.0, 24.0);
                    filtered = filtered.signum() * cap;
                }
            }
        }

        self.ema_abs = self.ema_abs * 0.7 + filtered.abs() * 0.3;
        self.last_amount = filtered;
        self.last_time_ms = time_ms;
        Some(filtered)
    }
}

impl WaylandState {
    fn handle_libinput_event(&mut self, event: InputEvent<LibinputInputBackend>) {
        let (natural_scroll, tap_to_click, accel_profile, pointer_speed) = self
            .shell_state
            .lock()
            .map(|s| {
                (
                    s.runtime_config.natural_scroll,
                    s.runtime_config.tap_to_click,
                    s.runtime_config.accel_profile.clone(),
                    s.runtime_config.pointer_speed,
                )
            })
            .unwrap_or((true, true, "adaptive".to_string(), 0.0));

        match event {
            InputEvent::DeviceAdded { mut device } => {
                if device.config_scroll_has_natural_scroll() {
                    let _ = device.config_scroll_set_natural_scroll_enabled(natural_scroll);
                }
                if device.config_tap_finger_count() > 0 {
                    let _ = device.config_tap_set_button_map(input::TapButtonMap::LeftRightMiddle);
                    let _ = device.config_tap_set_drag_enabled(true);
                    let _ = device.config_tap_set_drag_lock_enabled(true);
                    let _ = device.config_tap_set_enabled(tap_to_click);
                }
                if device.config_dwt_is_available() {
                    let _ = device.config_dwt_set_enabled(true);
                }
                if device.config_accel_is_available() {
                    let profile = if accel_profile == "flat" {
                        input::AccelProfile::Flat
                    } else {
                        input::AccelProfile::Adaptive
                    };
                    let _ = device.config_accel_set_profile(profile);
                    let _ = device.config_accel_set_speed(pointer_speed);
                }
            }
            InputEvent::Keyboard { event } => {
                self.idle_notifier_state.notify_activity(&self.seat);
                process_keyboard_key(self, event.key_code(), event.state(), event.time_msec());
            }
            InputEvent::PointerMotion { event } => {
                self.idle_notifier_state.notify_activity(&self.seat);
                let delta = event.delta();
                self.pointer_location.x += delta.x;
                self.pointer_location.y += delta.y;
                let hit = self.route_pointer(event.time_msec());
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.relative_motion(
                        self,
                        hit,
                        &RelativeMotionEvent {
                            delta,
                            delta_unaccel: event.delta_unaccel(),
                            utime: event.time(),
                        },
                    );
                }
            }
            InputEvent::PointerMotionAbsolute { event } => {
                self.idle_notifier_state.notify_activity(&self.seat);
                let size = self.total_output_bounds();
                self.pointer_location = event.position_transformed(size);
                self.route_pointer(event.time_msec());
            }
            InputEvent::PointerButton { event } => {
                self.idle_notifier_state.notify_activity(&self.seat);
                self.handle_pointer_button(
                    event.button_code(),
                    event.state(),
                    event.time_msec(),
                );
            }
            InputEvent::PointerAxis { event } => {
                self.idle_notifier_state.notify_activity(&self.seat);
                forward_pointer_axis::<LibinputInputBackend>(self, event);
            }
            _ => {}
        }
    }

    fn handle_pointer_button(&mut self, button_code: u32, button_state: ButtonState, time: u32) {
        if button_state == ButtonState::Pressed {
            // Tap-to-click may generate a button event without a new motion event.
            // Refresh pointer focus first so clicks target the surface under the cursor.
            self.route_pointer(time);
            let (super_held, shift_held) = self
                .seat
                .get_keyboard()
                .map(|kbd| {
                    let mods = kbd.modifier_state();
                    (mods.logo, mods.shift)
                })
                .unwrap_or((false, false));
            if super_held
                && (button_code == 0x110 || button_code == 0x111)
                && self.start_pointer_wm_grab(button_code, shift_held, time)
            {
                return;
            }
            let handled = (self.ui_click_dispatch)(self, self.pointer_location.x, self.pointer_location.y);
            if handled {
                self.sync_seat_focus();
                return;
            }
        }
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.button(
                self,
                &ButtonEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                    button: button_code,
                    state: button_state,
                },
            );
            pointer.frame(self);
        }
    }

    fn start_pointer_wm_grab(&mut self, button_code: u32, shift_held: bool, _time: u32) -> bool {
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let target_window = self.shell_state.lock().ok().and_then(|shell| {
            ordered_visible_windows(&shell)
                .into_iter()
                .find(|w| point_in_rect(self.pointer_location, w.geometry))
        });
        let Some(window) = target_window else {
            return false;
        };
        if let Ok(mut shell) = self.shell_state.lock() {
            crate::wm::update_focus(&mut shell, &self.observer, Some(window.id));
        }
        self.sync_seat_focus();
        let serial = SERIAL_COUNTER.next_serial();
        let start_data = PointerGrabStartData {
            focus: None,
            button: button_code,
            location: self.pointer_location,
        };
        if button_code == 0x110 && !shift_held {
            let grab = grabs::MoveSurfaceGrab {
                start_data,
                window_id: window.id,
                initial_window_loc: (window.geometry[0], window.geometry[1]).into(),
            };
            pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
            true
        } else if button_code == 0x111 || (button_code == 0x110 && shift_held) {
            let [x, y, w, h] = window.geometry;
            let right = self.pointer_location.x >= (x + w / 2) as f64;
            let bottom = self.pointer_location.y >= (y + h / 2) as f64;
            let edges = match (right, bottom) {
                (true, true) => ResizeEdge::BottomRight,
                (false, true) => ResizeEdge::BottomLeft,
                (true, false) => ResizeEdge::TopRight,
                (false, false) => ResizeEdge::TopLeft,
            };
            let grab = grabs::ResizeSurfaceGrab {
                start_data,
                window_id: window.id,
                edges,
                initial_geometry: window.geometry,
            };
            pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
            true
        } else {
            false
        }
    }

    fn window_wl_surface(&self, id: u32) -> Option<WlSurface> {
        self.window_id_to_surface
            .get(&id)
            .cloned()
            .or_else(|| self.x11_surfaces.get(&id).and_then(|x11| x11.wl_surface()))
    }

    fn sync_seat_focus(&mut self) {
        if self.session_locked {
            let lock_surface = self
                .lock_surfaces
                .get(self.output.name().as_str())
                .map(|s| s.wl_surface().clone());
            if let Some(keyboard) = self.seat.get_keyboard() {
                if !keyboard.is_grabbed() {
                    keyboard.set_focus(self, lock_surface, SERIAL_COUNTER.next_serial());
                }
            }
            self.needs_render = true;
            return;
        }

        // Check exclusive-keyboard layer surfaces (e.g. fuzzel, wofi, bemenu, lock overlays).
        let layer_focus = {
            let map = layer_map_for_output(&self.output);
            [WlrLayer::Overlay, WlrLayer::Top]
                .into_iter()
                .find_map(|layer| {
                    map.layers_on(layer).rev().find_map(|ls| {
                        (ls.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive)
                            .then(|| ls.wl_surface().clone())
                    })
                })
        };

        let (focused_id, overlay_visible) = self
            .shell_state
            .lock()
            .ok()
            .map(|shell| (shell.focused_id, shell.spotlight.visible || shell.sysmenu.visible))
            .unwrap_or((0, false));

        if let Some(layer_surface) = layer_focus {
            if let Some(keyboard) = self.seat.get_keyboard() {
                if !keyboard.is_grabbed() {
                    keyboard.set_focus(self, Some(layer_surface), SERIAL_COUNTER.next_serial());
                }
            }
            self.last_seat_focused_id = 0;
            self.needs_render = true;
            return;
        }

        if focused_id == self.last_seat_focused_id && overlay_visible == self.last_spotlight_visible
        {
            return;
        }
        self.last_seat_focused_id = focused_id;
        self.last_spotlight_visible = overlay_visible;

        let target_surface = if overlay_visible || focused_id == 0 {
            None
        } else {
            self.window_wl_surface(focused_id)
        };
        self.needs_render = true;
        if let Some(keyboard) = self.seat.get_keyboard() {
            if !keyboard.is_grabbed() && keyboard.current_focus().as_ref() != target_surface.as_ref()
            {
                keyboard.set_focus(self, target_surface, SERIAL_COUNTER.next_serial());
            }
        }
        self.reconfigure_windows();
    }

    fn total_output_bounds(&self) -> Size<i32, Logical> {
        let mut max_w = 1i32;
        let mut max_h = 1i32;
        for out in &self.outputs {
            let loc = out.current_location();
            let sz = out
                .current_mode()
                .map(|m| m.size)
                .unwrap_or((1920, 1080).into());
            max_w = max_w.max(loc.x + sz.w);
            max_h = max_h.max(loc.y + sz.h);
        }
        (max_w, max_h).into()
    }

    fn output_rect(out: &Output) -> [i32; 4] {
        let loc = out.current_location();
        let sz = out
            .current_mode()
            .map(|m| m.size)
            .unwrap_or((1920, 1080).into());
        [loc.x, loc.y, sz.w.max(1), sz.h.max(1)]
    }

    fn output_at_point(&self, pt: Point<f64, Logical>) -> &Output {
        self.outputs
            .iter()
            .find(|out| point_in_rect(pt, Self::output_rect(out)))
            .unwrap_or(&self.output)
    }

    fn clamp_pointer(&mut self) {
        if self
            .outputs
            .iter()
            .any(|out| point_in_rect(self.pointer_location, Self::output_rect(out)))
        {
            return;
        }
        let mut best: Option<(f64, Point<f64, Logical>)> = None;
        for out in &self.outputs {
            let [ox, oy, ow, oh] = Self::output_rect(out);
            let cx = self.pointer_location.x.clamp(ox as f64, (ox + ow - 1) as f64);
            let cy = self.pointer_location.y.clamp(oy as f64, (oy + oh - 1) as f64);
            let dx = self.pointer_location.x - cx;
            let dy = self.pointer_location.y - cy;
            let dist = dx * dx + dy * dy;
            if best.is_none_or(|(best_dist, _)| dist < best_dist) {
                best = Some((dist, (cx, cy).into()));
            }
        }
        if let Some((_, clamped)) = best {
            self.pointer_location = clamped;
        }
    }

    fn update_ui_hover(&mut self, x: f64, y: f64) {
        let output_width = self
            .output
            .current_mode()
            .map(|mode| mode.size.w)
            .unwrap_or(1920);
        if let Ok(mut shell) = self.shell_state.lock() {
            let now = Instant::now();
            let scale = shell.anim_scale();
            let next = if shell.sysmenu.visible {
                shell
                    .sysmenu
                    .item_at(x, y)
                    .map(crate::ui::HoverTarget::SysMenuItem)
                    .unwrap_or(crate::ui::HoverTarget::None)
            } else if shell.spotlight.visible {
                shell
                    .spotlight
                    .item_at(x, y)
                    .map(crate::ui::HoverTarget::SpotlightItem)
                    .unwrap_or(crate::ui::HoverTarget::None)
            } else if shell.bar.visible
                && y >= 0.0
                && y < shell.runtime_config.bar_height as f64
            {
                let bh = shell.runtime_config.bar_height as i32;
                if shell.bar.is_close_button_hit(x, y) {
                    crate::ui::HoverTarget::BarClose
                } else if let Some(tag_idx) = (0..crate::config::NUM_TAGS).find(|&idx| {
                    let [tx, ty, tw, th] = crate::ui::bar::tag_pill_rect(bh, idx);
                    x >= tx as f64
                        && x < (tx + tw) as f64
                        && y >= ty as f64
                        && y < (ty + th) as f64
                }) {
                    crate::ui::HoverTarget::BarTag(tag_idx as u32)
                } else {
                    let [lx, ly, lw, lh] = crate::ui::bar::layout_pill_rect(bh);
                    if x >= lx as f64
                        && x < (lx + lw) as f64
                        && y >= ly as f64
                        && y < (ly + lh) as f64
                    {
                        crate::ui::HoverTarget::BarLayout
                    } else if let Some((idx, _)) =
                        crate::ui::bar::widget_rects(output_width, bh, &shell.bar.widgets)
                            .into_iter()
                            .find(|(_, [wx, wy, ww, wh])| {
                                x >= *wx as f64
                                    && x < (*wx + *ww) as f64
                                    && y >= *wy as f64
                                    && y < (*wy + *wh) as f64
                            })
                    {
                        crate::ui::HoverTarget::BarWidget(idx)
                    } else {
                        crate::ui::HoverTarget::None
                    }
                }
            } else {
                let visible_count = shell
                    .windows
                    .iter()
                    .filter(|window| crate::wm::is_entry_visible(window, shell.active_tags))
                    .count();
                let [dx, dy, dw, dh] = shell.dock.geometry;
                if shell.dock.is_visible(visible_count)
                    && x >= dx as f64
                    && x < (dx + dw) as f64
                    && y >= dy as f64
                    && y < (dy + dh) as f64
                {
                    if shell.dock.is_menu_button_hit(x, y) {
                        crate::ui::HoverTarget::DockMenu
                    } else if let Some(idx) = shell.dock.item_index_at(x, y) {
                        crate::ui::HoverTarget::DockItem(idx)
                    } else {
                        crate::ui::HoverTarget::None
                    }
                } else {
                    crate::ui::HoverTarget::None
                }
            };

            if shell.ui_anim.set_hover(next, now, scale) {
                self.needs_render = true;
            }
        }
    }

    fn route_pointer(&mut self, time: u32) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.route_pointer_inner(time, true)
    }

    fn route_pointer_focus_only(&mut self) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.route_pointer_inner(0, false)
    }

    fn route_pointer_inner(
        &mut self,
        time: u32,
        emit_motion: bool,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let prev_pointer = self.pointer_location;
        self.clamp_pointer();
        if self.pointer_location != prev_pointer || (emit_motion && time != 0) {
            self.needs_render = true;
        }
        if emit_motion {
            (self.ui_hover_dispatch)(self, self.pointer_location.x, self.pointer_location.y);
        }
        let hit = surface_under_pointer(self, self.pointer_location);
        let target_id = hit.as_ref().and_then(|(_, _, id)| *id);
        let focused = hit.map(|(surface, local, _)| (surface, local));
        let (old_focus, ffm) = self
            .shell_state
            .lock()
            .ok()
            .map(|shell| (shell.focused_id, shell.runtime_config.focus_follows_mouse))
            .unwrap_or((0, true));
        if ffm {
            if let Some(id) = target_id {
                if id != old_focus {
                    if let Ok(mut shell) = self.shell_state.lock() {
                        crate::wm::update_focus(&mut shell, &self.observer, Some(id));
                    }
                    self.sync_seat_focus();
                }
            }
        }
        if emit_motion {
            if let Some(pointer) = self.seat.get_pointer() {
                pointer.motion(
                    self,
                    focused.clone(),
                    &MotionEvent {
                        location: self.pointer_location,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                pointer.frame(self);
            }
        }
        focused
    }

    fn handle_ui_click(&mut self, x: f64, y: f64) -> bool {
        let (output_width, output_height) = self
            .output
            .current_mode()
            .map(|mode| (mode.size.w, mode.size.h))
            .unwrap_or((1920, 1080));
        let mut launch = None;
        let mut handled = false;
        let mut sysmenu_action: Option<String> = None;
        let now = Instant::now();
        if let Ok(mut shell) = self.shell_state.lock() {
            shell.output_size = [output_width, output_height];
            let scale = shell.anim_scale();
            if shell.sysmenu.visible {
                if let Some(idx) = shell.sysmenu.item_at(x, y) {
                    shell.sysmenu.selected_index = idx;
                    if let Some(id) = shell.sysmenu.selected_id().map(str::to_string) {
                        shell.sysmenu.hide();
                        sysmenu_action = Some(id);
                    }
                } else {
                    shell.sysmenu.hide();
                }
                if let Some(ref action_id) = sysmenu_action {
                    if crate::input::keyboard::execute_sysmenu_action(
                        &mut shell,
                        &self.observer,
                        action_id,
                    ) {
                        crate::wm::recompute_current_layout(&mut shell);
                    }
                }
                self.needs_render = true;
                return true;
            }
            if shell.spotlight.visible {
                if let Some(idx) = shell.spotlight.item_at(x, y) {
                    shell.spotlight.selected_index = idx;
                    let candidate = shell.spotlight.selected_candidate().cloned();
                    shell.spotlight.hide();
                    if let Some(candidate) = candidate {
                        match candidate.kind.as_str() {
                            "window" => {
                                if let Some(id) = candidate.id {
                                    let active = shell.active_tags;
                                    let mut switch_to = None;
                                    if let Some(w) = shell.windows.iter_mut().find(|w| w.id == id) {
                                        w.scratchpad = false;
                                        if (w.tag & active) == 0 {
                                            switch_to = Some(w.tag.max(1));
                                        }
                                    }
                                    if let Some(next_tag) = switch_to {
                                        shell.active_tags = next_tag;
                                    }
                                    crate::wm::update_focus(&mut shell, &self.observer, Some(id));
                                    crate::wm::recompute_current_layout(&mut shell);
                                }
                            }
                            "application" => {
                                launch = candidate.exec;
                            }
                            _ => {}
                        }
                    }
                } else {
                    shell.spotlight.hide();
                }
                handled = true;
            } else if shell.bar.visible
                && y >= 0.0
                && y < shell.runtime_config.bar_height as f64
            {
                let bh = shell.runtime_config.bar_height as i32;
                if shell.bar.is_close_button_hit(x, y) {
                    shell
                        .ui_anim
                        .trigger_press(crate::ui::HoverTarget::BarClose, now, scale);
                    if shell.focused_id != 0 {
                        let focused_id = shell.focused_id;
                        shell.pending_closes.push(focused_id);
                    }
                    handled = true;
                } else if (6.0..222.0).contains(&x) {
                    let tag_index = ((x - 6.0) / 24.0).floor() as u32;
                    if tag_index < crate::config::NUM_TAGS as u32 {
                        shell
                            .ui_anim
                            .trigger_press(crate::ui::HoverTarget::BarTag(tag_index), now, scale);
                        let previous = shell.active_tags;
                        let next = 1 << tag_index;
                        if previous != next {
                            shell.active_tags = next;
                            self.observer.broadcast(TwmEvent::TagChanged {
                                previous,
                                current: next,
                            });
                            crate::wm::update_focus(&mut shell, &self.observer, None);
                            crate::wm::recompute_current_layout(&mut shell);
                        }
                        handled = true;
                    }
                } else if (224.0..264.0).contains(&x) {
                    shell
                        .ui_anim
                        .trigger_press(crate::ui::HoverTarget::BarLayout, now, scale);
                    crate::input::process_key_event(
                        &mut shell,
                        &self.observer,
                        "space",
                        crate::input::KeyModifiers::LOGO_CTRL,
                    );
                    handled = true;
                } else {
                    for (idx, [wx, wy, ww, wh]) in
                        crate::ui::bar::widget_rects(output_width, bh, &shell.bar.widgets)
                    {
                        if x >= wx as f64
                            && x < (wx + ww) as f64
                            && y >= wy as f64
                            && y < (wy + wh) as f64
                        {
                            shell
                                .ui_anim
                                .trigger_press(crate::ui::HoverTarget::BarWidget(idx), now, scale);
                            launch = shell.bar.widgets[idx].click.clone();
                            handled = true;
                            break;
                        }
                    }
                }
            } else {
                let visible_count = shell
                    .windows
                    .iter()
                    .filter(|window| crate::wm::is_entry_visible(window, shell.active_tags))
                    .count();
                let [dx, dy, dw, dh] = shell.dock.geometry;
                if shell.dock.is_visible(visible_count)
                    && x >= dx as f64
                    && x < (dx + dw) as f64
                    && y >= dy as f64
                    && y < (dy + dh) as f64
                {
                    if shell.dock.is_menu_button_hit(x, y) {
                        shell
                            .ui_anim
                            .trigger_press(crate::ui::HoverTarget::DockMenu, now, scale);
                        if shell.spotlight.visible {
                            shell.spotlight.hide();
                        }
                        shell.sysmenu.reposition(output_width, output_height);
                        shell.sysmenu.toggle();
                        handled = true;
                    } else if let Some(idx) = shell.dock.item_index_at(x, y) {
                        shell
                            .ui_anim
                            .trigger_press(crate::ui::HoverTarget::DockItem(idx), now, scale);
                        if let Some(item) = shell.dock.items.get(idx) {
                            info!("Dock click: launching {} ({})", item.name, item.exec);
                            launch = Some(item.exec.clone());
                        }
                        handled = true;
                    }
                }
            }
        }
        if handled {
            self.needs_render = true;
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

    fn sync_shell_outputs(&mut self) {
        let infos: Vec<crate::OutputLayoutInfo> = self
            .outputs
            .iter()
            .map(|out| {
                let rect = Self::output_rect(out);
                let zone = {
                    let mut map = layer_map_for_output(out);
                    map.arrange();
                    map.non_exclusive_zone()
                };
                let work_area = Some([
                    rect[0] + zone.loc.x,
                    rect[1] + zone.loc.y,
                    zone.size.w.max(1),
                    zone.size.h.max(1),
                ]);
                crate::OutputLayoutInfo {
                    name: out.name().to_string(),
                    rect,
                    work_area,
                }
            })
            .collect();

        if let Ok(mut shell) = self.shell_state.lock() {
            shell.outputs = infos.clone();
            if let Some(active) = infos
                .iter()
                .find(|info| info.name == shell.output)
                .or_else(|| infos.first())
            {
                shell.output = active.name.clone();
                shell.output_size = [active.rect[2], active.rect[3]];
            }
            shell.work_area = infos.first().and_then(|info| info.work_area);
            crate::wm::recompute_current_layout(&mut shell);
        }
        self.clamp_pointer();
        self.reconfigure_windows();
        self.needs_render = true;
    }

    fn update_layer_work_area(&mut self) {
        self.sync_shell_outputs();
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
        if let Some(first) = self.outputs.first_mut() {
            *first = self.output.clone();
        }
        if let Ok(mut shell) = self.shell_state.lock() {
            shell.output_size = [size.w, size.h];
            shell.bar.geometry = [0, 0, size.w, crate::config::BAR_HEIGHT as i32];
            shell.bar.close_button_rect = [size.w - 25, 2, 22, 20];
            shell.dock.reposition(size.w, size.h);
            let spotlight_width = 600.min(size.w.max(1));
            let spotlight_height = 320.min(size.h.max(1));
            shell.spotlight.geometry = [
                (size.w - spotlight_width) / 2,
                (size.h - spotlight_height) / 2,
                spotlight_width,
                spotlight_height,
            ];
            shell.sysmenu.reposition(size.w, size.h);
        }
        for lock in self.lock_surfaces.values() {
            lock.with_pending_state(|s| {
                s.size = Some((size.w as u32, size.h as u32).into());
            });
            lock.send_configure();
        }
        self.sync_shell_outputs();
    }

    fn register_toplevel_surface(&mut self, wl_surface: &WlSurface) {
        self.window_counter += 1;
        let id = self.window_counter;
        self.window_map.insert(wl_surface.clone(), id);
        self.window_id_to_surface.insert(id, wl_surface.clone());

        let (title, app_id, has_parent, fixed_size) = compositor::with_states(wl_surface, |states| {
            let (t, a) = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok())
                .map(|attr| (attr.title.clone(), attr.app_id.clone()))
                .unwrap_or((None, None));
            let has_parent = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok())
                .is_some_and(|attr| attr.parent.is_some());
            let mut cached_guard = states.cached_state.get::<SurfaceCachedState>();
            let cached = cached_guard.current();
            let fixed = (cached.min_size.w > 0
                && cached.min_size == cached.max_size)
                .then_some([cached.min_size.w, cached.min_size.h]);
            (t, a, has_parent, fixed)
        });

        let title_str = title.unwrap_or_default();
        let app_id_str = app_id.unwrap_or_default();

        let fh = self
            .foreign_toplevel_list_state
            .new_toplevel::<WaylandState>(&title_str, &app_id_str);
        self.foreign_handles.insert(id, fh);

        let mut is_floating = has_parent || fixed_size.is_some();
        let mut is_fullscreen = false;
        let mut override_tag: Option<u32> = None;

        if let Ok(s) = self.shell_state.lock() {
            let app_lower = app_id_str.to_ascii_lowercase();
            let title_lower = title_str.to_ascii_lowercase();
            for rule in &s.runtime_config.window_rules {
                let m = rule.matcher.to_ascii_lowercase();
                if app_lower.contains(&m) || title_lower.contains(&m) {
                    if let Some(f) = rule.floating {
                        is_floating = f;
                    }
                    if let Some(fs) = rule.fullscreen {
                        is_fullscreen = fs;
                    }
                    if let Some(t) = rule.tag {
                        override_tag = Some(crate::wm::tag_to_mask(t));
                    }
                }
            }
        }

        let mut entry = WindowEntry {
            id,
            title: title_str.clone(),
            app_id: app_id_str.clone(),
            tag: 1,
            geometry: [0, 24, 1920, 1056],
            floating: is_floating,
            fullscreen: is_fullscreen,
            focused: true,
            visible: true,
            floating_geometry: fixed_size.map(|[fw, fh]| [100, 100, fw, fh]),
            output_name: String::new(),
            scratchpad: false,
        };

        if let Ok(mut s) = self.shell_state.lock() {
            entry.tag = override_tag.unwrap_or(if s.active_tags != 0 { s.active_tags } else { 1 });
            entry.output_name = s.output.clone();
            if is_floating && entry.floating_geometry.is_none() {
                let out_rect = s.output_geometry();
                let fw = (out_rect[2] * 3 / 5).max(400).min(out_rect[2]);
                let fh = (out_rect[3] * 3 / 5).max(300).min(out_rect[3]);
                entry.floating_geometry = Some([
                    out_rect[0] + (out_rect[2] - fw) / 2,
                    out_rect[1] + (out_rect[3] - fh) / 2,
                    fw,
                    fh,
                ]);
            }
            s.windows.push(entry.clone());
            let scale = s.anim_scale();
            s.ui_anim.notify_window_mapped(id, Instant::now(), scale);
            crate::wm::update_focus(&mut s, &self.observer, Some(id));
            crate::wm::recompute_current_layout(&mut s);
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

        self.sync_seat_focus();
    }

    pub fn reconfigure_windows(&mut self) {
        let (windows_to_configure, focused_id, bw) = if let Ok(s) = self.shell_state.lock() {
            let layout_kind: crate::wm::LayoutKind =
                s.layout.parse().unwrap_or(crate::wm::LayoutKind::Tile);
            let visible_count = s.windows.iter().filter(|w| w.visible && !w.floating).count();
            let bw = crate::wm::effective_border_width(&s, visible_count, layout_kind);
            let slots: Vec<(u32, [i32; 4], bool)> = s
                .windows
                .iter()
                .map(|w| (w.id, w.geometry, w.fullscreen))
                .collect();
            (slots, s.focused_id, bw)
        } else {
            return;
        };

        for (wid, geom, is_fullscreen) in windows_to_configure {
            let is_focused = wid == focused_id;
            let client_rect = crate::wm::client_geometry_with_border(geom, is_fullscreen, bw);
            if let Some(surf) = self.window_id_to_surface.get(&wid) {
                if let Some(toplevel) = self.known_toplevels.get(surf) {
                    let size = (client_rect[2], client_rect[3]);
                    let changed = toplevel.with_pending_state(|state| {
                        let mut dirty = false;
                        if state.size != Some(size.into()) {
                            state.size = Some(size.into());
                            dirty = true;
                        }
                        if is_fullscreen != state.states.contains(xdg_toplevel::State::Fullscreen) {
                            if is_fullscreen {
                                state.states.set(xdg_toplevel::State::Fullscreen);
                            } else {
                                state.states.unset(xdg_toplevel::State::Fullscreen);
                            }
                            dirty = true;
                        }
                        if is_focused != state.states.contains(xdg_toplevel::State::Activated) {
                            if is_focused {
                                state.states.set(xdg_toplevel::State::Activated);
                            } else {
                                state.states.unset(xdg_toplevel::State::Activated);
                            }
                            dirty = true;
                        }
                        dirty
                    });
                    if changed {
                        toplevel.send_configure();
                    }
                }
            } else if let Some(x11) = self.x11_surfaces.get(&wid) {
                let _ = x11.set_fullscreen(is_fullscreen);
                let _ = x11.set_activated(is_focused);
                let _ = x11.configure(Rectangle::new(
                    (client_rect[0], client_rect[1]).into(),
                    (client_rect[2], client_rect[3]).into(),
                ));
            }
        }
    }

    fn update_window_from_surface(&mut self, surface: &WlSurface) {
        let Some(&id) = self.window_map.get(surface) else {
            return;
        };
        let mut detected_game = None;
        if let Ok(mut s) = self.shell_state.lock() {
            let client_pid = surface
                .client()
                .and_then(|c| {
                    c.get_data::<ClientState>()
                        .map(|cs| cs.pid.load(std::sync::atomic::Ordering::Relaxed))
                })
                .filter(|&pid| pid > 0);
            if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                let mut changed = false;
                compositor::with_states(surface, |states| {
                    if let Some(attr) = states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok())
                    {
                        if let Some(ref t) = attr.title {
                            if w.title != *t {
                                w.title = t.clone();
                                changed = true;
                            }
                        }
                        if let Some(ref a) = attr.app_id {
                            if w.app_id != *a {
                                w.app_id = a.clone();
                                changed = true;
                                if crate::power::is_game_app(a) {
                                    detected_game = Some(a.clone());
                                }
                            }
                        }
                    }
                });
                if changed {
                    if let Some(fh) = self.foreign_handles.get(&id) {
                        fh.send_title(&w.title);
                        fh.send_app_id(&w.app_id);
                        fh.send_done();
                    }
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

    fn unregister_toplevel(&mut self, surface: &WlSurface) {
        if let Some(id) = self.window_map.remove(surface) {
            self.window_id_to_surface.remove(&id);
            if let Some(fh) = self.foreign_handles.remove(&id) {
                fh.send_closed();
            }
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
                crate::wm::recompute_current_layout(&mut s);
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
            self.sync_seat_focus();
        }
    }
}

// ---------------------------------------------------------------------------
// Protocol Handler Implementations
// ---------------------------------------------------------------------------

impl WaylandState {
    pub(super) fn unblock_client_commits(&mut self, client: &Client) {
        let dh = self.display_handle.clone();
        if let Some(cs) = client.get_data::<ClientState>() {
            cs.compositor_state.blocker_cleared(self, &dh);
        } else if let Some(xwayland_cs) = client.get_data::<XWaylandClientData>() {
            xwayland_cs.compositor_state.blocker_cleared(self, &dh);
        }
    }
}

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
        self.needs_render = true;

        if get_role(surface) == Some(LAYER_SURFACE_ROLE) {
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
        let geometry = positioner.get_geometry();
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
        };

        if let Ok(mut s) = self.shell_state.lock() {
            entry.tag = if s.active_tags != 0 { s.active_tags } else { 1 };
            entry.output_name = s.output.clone();
            s.windows.push(entry.clone());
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
            if let Ok(mut s) = self.shell_state.lock() {
                s.windows.retain(|w| w.id != id);
                crate::wm::remove_focus(&mut s.focus_stack, id);
                if s.focused_id == id {
                    crate::wm::update_focus(&mut s, &self.observer, None);
                }
                crate::wm::recompute_current_layout(&mut s);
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

impl ClientDndGrabHandler for WaylandState {}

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
    started_at: Instant,
    status_refresh: Arc<(Mutex<crate::StatusControl>, Condvar)>,
    status_shell: Arc<Mutex<Arc<Mutex<ShellState>>>>,
    pactl_pid: Arc<Mutex<Option<u32>>>,
    plugin_pids: Vec<u32>,
    pub wakeup_ping: ping::Ping,
}

impl WaylandServer {
    pub(crate) fn reattach_shell_state(
        &mut self,
        state_arc: Arc<Mutex<ShellState>>,
        observer: Arc<ObserverHub>,
    ) {
        self.state.shell_state = Arc::clone(&state_arc);
        self.state.observer = Arc::clone(&observer);
        self.state.key_dispatch = crate::input::process_key_event;
        self.state.ui_click_dispatch = WaylandState::handle_ui_click;
        self.state.ui_hover_dispatch = WaylandState::update_ui_hover;
        self.state.needs_render = true;
        if let Ok(mut guard) = self.status_shell.lock() {
            *guard = Arc::clone(&state_arc);
        }
        if let Ok(mut s) = state_arc.lock() {
            s.wakeup = Some(self.wakeup_ping.clone());
            s.status_refresh = Arc::clone(&self.status_refresh);
        }
        crate::signal_status_refresh(&self.status_refresh);
    }
    pub fn new(
        socket_name_or_path: &str,
        shell_state: Arc<Mutex<ShellState>>,
        observer: Arc<ObserverHub>,
        backend_mode: u32,
    ) -> Result<Self> {
        info!("Creating WaylandServer with socket target: '{socket_name_or_path}'");

        let started_at = Instant::now();
        let nested = backend_mode == 2;
        let headless_gpu_mode = backend_mode == 3;
        let mut physical = if backend_mode == 0 {
            Some(drm::PhysicalBackend::new()?)
        } else {
            None
        };
        let (mut nested_backend, mut nested_event_loop) = if nested {
            let (w, h) = std::env::var("TWM_NESTED_SIZE")
                .ok()
                .and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))
                })
                .unwrap_or((1920.0, 1080.0));
            let attrs = smithay::reexports::winit::window::Window::default_attributes()
                .with_inner_size(smithay::reexports::winit::dpi::LogicalSize::new(w, h))
                .with_title("twm")
                .with_visible(true);
            let (b, ev) = winit::init_from_attributes::<GlesRenderer>(attrs)
                .map_err(|e| anyhow!("Failed to initialize nested graphics backend: {e}"))?;
            (Some(b), Some(ev))
        } else {
            (None, None)
        };

        let event_loop = EventLoop::try_new()
            .map_err(|e| anyhow!("Failed to create calloop event loop: {e}"))?;
        let mut display =
            Display::new().map_err(|e| anyhow!("Failed to create wayland Display: {e}"))?;
        let dh = display.handle();

        let (repeat_delay, repeat_rate, autostart_cmds, plugin_cmds, status_refresh) = shell_state
            .lock()
            .map(|s| {
                (
                    s.runtime_config.repeat_delay,
                    s.runtime_config.repeat_rate,
                    s.runtime_config.autostart.clone(),
                    s.runtime_config.plugin_commands(),
                    Arc::clone(&s.status_refresh),
                )
            })
            .unwrap_or_else(|_| (300, 40, Vec::new(), Vec::new(), crate::default_status_refresh()));

        // Initialize Smithay compositor globals
        let compositor_state = CompositorState::new::<WaylandState>(&dh);
        let xdg_shell_state = XdgShellState::new_with_capabilities::<WaylandState>(
            &dh,
            [
                xdg_toplevel::WmCapabilities::Fullscreen,
                xdg_toplevel::WmCapabilities::Maximize,
            ],
        );
        let xdg_decoration_state = XdgDecorationState::new::<WaylandState>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<WaylandState>(&dh);
        let shm_state = ShmState::new::<WaylandState>(&dh, vec![]);
        let viewporter_state = ViewporterState::new::<WaylandState>(&dh);
        let presentation_state = PresentationState::new::<WaylandState>(&dh, libc::CLOCK_MONOTONIC as u32);
        let fractional_scale_state = FractionalScaleManagerState::new::<WaylandState>(&dh);
        let single_pixel_buffer_state = SinglePixelBufferState::new::<WaylandState>(&dh);
        let xdg_activation_state = XdgActivationState::new::<WaylandState>(&dh);
        let content_type_state = ContentTypeState::new::<WaylandState>(&dh);
        let alpha_modifier_state = AlphaModifierState::new::<WaylandState>(&dh);
        let pointer_gestures_state = PointerGesturesState::new::<WaylandState>(&dh);
        let foreign_toplevel_list_state = ForeignToplevelListState::new::<WaylandState>(&dh);
        let keyboard_shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<WaylandState>(&dh);
        let fifo_manager_state = FifoManagerState::new::<WaylandState>(&dh);

        let output_manager_state = OutputManagerState::new_with_xdg_output::<WaylandState>(&dh);
        let data_device_state = DataDeviceState::new::<WaylandState>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<WaylandState>(&dh);
        let data_control_state =
            DataControlState::new::<WaylandState, _>(&dh, Some(&primary_selection_state), |_| true);
        let cursor_shape_state = CursorShapeManagerState::new::<WaylandState>(&dh);
        let idle_notifier_state = IdleNotifierState::new(&dh, event_loop.handle());
        let idle_inhibit_state = IdleInhibitManagerState::new::<WaylandState>(&dh);
        let session_lock_state = SessionLockManagerState::new::<WaylandState, _>(&dh, |_| true);
        let pointer_constraints_state = PointerConstraintsState::new::<WaylandState>(&dh);
        let relative_pointer_state = RelativePointerManagerState::new::<WaylandState>(&dh);
        let screencopy_state = screencopy::ScreencopyManagerState::new::<WaylandState>(&dh);
        let xwayland_shell_state = XWaylandShellState::new::<WaylandState>(&dh);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, "seat0");
        seat.add_keyboard(XkbConfig::default(), repeat_delay, repeat_rate)
            .map_err(|e| anyhow!("Failed to initialize seat keyboard: {e}"))?;
        seat.add_pointer();

        // Output global(s)
        let output_name;
        let (output, outputs) = if let Some(physical) = physical.as_mut() {
            physical.register_output_globals(&dh);
            output_name = physical.output().name().to_string();
            let list: Vec<Output> = physical.outputs().iter().map(|o| o.output.clone()).collect();
            (physical.output().clone(), list)
        } else {
            output_name = if nested { "twm-nested-1" } else { "HEADLESS-1" }.to_string();
            let out = Output::new(
                output_name.clone(),
                PhysicalProperties {
                    size: Size::from((1920, 1080)),
                    subpixel: Subpixel::HorizontalRgb,
                    make: "twm".to_string(),
                    model: if nested {
                        "Nested"
                    } else if headless_gpu_mode {
                        "Headless-GPU"
                    } else {
                        "Headless"
                    }
                    .to_string(),
                },
            );
            let _output_global = out.create_global::<WaylandState>(&dh);
            out.change_current_state(
                Some(Mode {
                    size: Size::from((1920, 1080)),
                    refresh: 60000,
                }),
                Some(Transform::Normal),
                Some(Scale::Integer(1)),
                Some((0, 0).into()),
            );
            out.set_preferred(Mode {
                size: Size::from((1920, 1080)),
                refresh: 60000,
            });
            (out.clone(), vec![out])
        };

        let headless_gpu = if headless_gpu_mode {
            Some(headless_gpu::HeadlessGpuState::new(&output, 1920, 1080)?)
        } else {
            None
        };

        let mut dmabuf_state = DmabufState::new();
        let dmabuf_global = if let Some(physical) = physical.as_ref() {
            let formats = physical.dmabuf_formats();
            DmabufFeedbackBuilder::new(physical.drm_device_id(), formats.clone())
                .build()
                .ok()
                .map(|feedback| {
                    dmabuf_state.create_global_with_default_feedback::<WaylandState>(&dh, &feedback)
                })
                .or_else(|| Some(dmabuf_state.create_global::<WaylandState>(&dh, formats)))
        } else if let Some(gpu) = headless_gpu.as_ref() {
            let formats = gpu.dmabuf_formats();
            DmabufFeedbackBuilder::new(gpu.render_dev_id, formats.clone())
                .build()
                .ok()
                .map(|feedback| {
                    dmabuf_state.create_global_with_default_feedback::<WaylandState>(&dh, &feedback)
                })
                .or_else(|| Some(dmabuf_state.create_global::<WaylandState>(&dh, formats)))
        } else if let Some(backend) = nested_backend.as_mut() {
            let formats = backend.renderer().dmabuf_formats();
            if let Some(dev_id) = headless_gpu::render_node_dev_id() {
                DmabufFeedbackBuilder::new(dev_id, formats.clone())
                    .build()
                    .ok()
                    .map(|feedback| {
                        dmabuf_state.create_global_with_default_feedback::<WaylandState>(&dh, &feedback)
                    })
                    .or_else(|| Some(dmabuf_state.create_global::<WaylandState>(&dh, formats)))
            } else {
                Some(dmabuf_state.create_global::<WaylandState>(&dh, formats))
            }
        } else {
            None
        };

        let drm_syncobj_state = if let Some(physical) = physical.as_ref() {
            let fd = physical.drm_fd();
            if supports_syncobj_eventfd(&fd) {
                Some(DrmSyncobjState::new::<WaylandState>(&dh, fd))
            } else {
                None
            }
        } else {
            None
        };

        let nested_damage = nested_backend.as_ref().map(|b| {
            let sz = b.window_size();
            OutputDamageTracker::new(sz, 1.0, Transform::Flipped180)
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
            xdg_decoration_state,
            layer_shell_state,
            shm_state,
            dmabuf_state,
            dmabuf_global,
            output_manager_state,
            data_device_state,
            primary_selection_state,
            data_control_state,
            cursor_shape_state,
            idle_notifier_state,
            idle_inhibit_state,
            idle_inhibitors: HashSet::new(),
            session_lock_state,
            session_locked: false,
            pending_lock: None,
            lock_surfaces: HashMap::new(),
            pointer_constraints_state,
            relative_pointer_state,
            screencopy_state,
            pending_screencopies: Vec::new(),
            viewporter_state,
            presentation_state,
            fractional_scale_state,
            single_pixel_buffer_state,
            xdg_activation_state,
            content_type_state,
            alpha_modifier_state,
            pointer_gestures_state,
            foreign_toplevel_list_state,
            keyboard_shortcuts_inhibit_state,
            fifo_manager_state,
            drm_syncobj_state,
            xwayland_shell_state,
            x11_wm: None,
            x11_surfaces: HashMap::new(),
            x11_override_redirect: Vec::new(),
            seat_state,
            seat,
            output,
            outputs,
            display_handle: dh.clone(),
            shell_state: Arc::clone(&shell_state),
            observer,
            window_counter: 0,
            window_map: HashMap::new(),
            window_id_to_surface: HashMap::new(),
            known_toplevels: HashMap::new(),
            foreign_handles: HashMap::new(),
            popup_manager: PopupManager::default(),
            cursor_status: CursorImageStatus::default_named(),
            cursor_cache: cursor::CursorCache::new(),
            last_seat_focused_id: 0,
            last_spotlight_visible: false,
            intercepted_keycodes: HashSet::new(),
            needs_render: true,
            nested_close_requested: false,
            frame_seq: 0,
            started_at,
            physical,
            nested: nested_backend,
            nested_damage,
            nested_has_presented: false,
            headless_gpu,
            pointer_location: (0.0, 0.0).into(),
            frame_scratch_roots: Vec::with_capacity(16),
            frame_scratch_clients: Vec::with_capacity(4),
            window_slots_scratch: Vec::with_capacity(16),
            finger_scroll_filter: [FingerAxisFilter::default(); 2],
            key_dispatch: crate::input::process_key_event,
            ui_click_dispatch: WaylandState::handle_ui_click,
            ui_hover_dispatch: WaylandState::update_ui_hover,
        };

        if let Some(winit_ev) = nested_event_loop.take() {
            event_loop
                .handle()
                .insert_source(winit_ev, |event, _, state: &mut WaylandState| match event {
                    WinitEvent::CloseRequested => state.nested_close_requested = true,
                    WinitEvent::Redraw => state.needs_render = true,
                    WinitEvent::Resized { size, .. } => {
                        state.resize_output(size);
                        state.nested_damage =
                            Some(OutputDamageTracker::new(size, 1.0, Transform::Flipped180));
                        state.nested_has_presented = false;
                        state.needs_render = true;
                    }
                    WinitEvent::Input(InputEvent::Keyboard { event }) => {
                        state.idle_notifier_state.notify_activity(&state.seat);
                        if process_keyboard_key(
                            state,
                            event.key_code(),
                            event.state(),
                            event.time_msec(),
                        ) {
                            state.needs_render = true;
                        }
                    }
                    WinitEvent::Input(InputEvent::PointerMotionAbsolute { event }) => {
                        state.idle_notifier_state.notify_activity(&state.seat);
                        let sz = state
                            .nested
                            .as_ref()
                            .map(|b| b.window_size())
                            .unwrap_or((1920, 1080).into());
                        let logical_sz: Size<i32, Logical> = (sz.w, sz.h).into();
                        state.pointer_location = event.position_transformed(logical_sz);
                        state.route_pointer(event.time_msec());
                    }
                    WinitEvent::Input(InputEvent::PointerButton { event }) => {
                        state.idle_notifier_state.notify_activity(&state.seat);
                        state.handle_pointer_button(
                            event.button_code(),
                            event.state(),
                            event.time_msec(),
                        );
                    }
                    WinitEvent::Input(InputEvent::PointerAxis { event }) => {
                        state.idle_notifier_state.notify_activity(&state.seat);
                        forward_pointer_axis::<winit::WinitInput>(state, event);
                    }
                    _ => {}
                })
                .map_err(|e| anyhow!("Failed to register winit event source: {e}"))?;
        }

        let (wakeup_ping, wakeup_source) = ping::make_ping()
            .map_err(|e| anyhow!("Failed to create event loop wakeup ping: {e}"))?;
        event_loop
            .handle()
            .insert_source(wakeup_source, |(), &mut (), state: &mut WaylandState| {
                state.needs_render = true;
            })
            .map_err(|e| anyhow!("Failed to register wakeup ping source: {e}"))?;

        if let Ok(display_fd) = display.backend().poll_fd().try_clone_to_owned() {
            event_loop
                .handle()
                .insert_source(
                    Generic::new(display_fd, Interest::READ, CalloopMode::Level),
                    |_, _, _state: &mut WaylandState| Ok(PostAction::Continue),
                )
                .map_err(|e| anyhow!("Failed to register Wayland display fd source: {e}"))?;
        }
        if let Ok(listen_fd) = listening_socket.as_fd().try_clone_to_owned() {
            event_loop
                .handle()
                .insert_source(
                    Generic::new(listen_fd, Interest::READ, CalloopMode::Level),
                    |_, _, _state: &mut WaylandState| Ok(PostAction::Continue),
                )
                .map_err(|e| anyhow!("Failed to register Wayland socket fd source: {e}"))?;
        }

        if let Some(physical) = wayland_state.physical.as_mut() {
            let drm_notifier = physical
                .take_drm_notifier()
                .ok_or_else(|| anyhow!("DRM notifier was already registered"))?;
            event_loop
                .handle()
                .insert_source(drm_notifier, |event, _, state: &mut WaylandState| {
                    let is_vblank = matches!(event, smithay::backend::drm::DrmEvent::VBlank(_));
                    if let Some(physical) = state.physical.as_mut() {
                        if let Err(error) = physical.handle_drm_event(event) {
                            error!("DRM event handling failed: {error:#}");
                        }
                    }
                    if is_vblank {
                        let seq = state.frame_seq.wrapping_add(1);
                        state.frame_seq = seq;
                        let elapsed = state.started_at.elapsed();
                        let frame_time = elapsed.as_millis() as u32;
                        let out_clone = state.output.clone();
                        protocols::complete_frame_presentation(
                            state,
                            &out_clone,
                            frame_time,
                            seq,
                            wp_presentation_feedback::Kind::Vsync
                                | wp_presentation_feedback::Kind::HwClock
                                | wp_presentation_feedback::Kind::HwCompletion,
                        );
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
                                state.needs_render = true;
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
                    state.needs_render = true;
                })
                .map_err(|error| anyhow!("failed to register libinput event source: {error}"))?;

            if let Some(udev) = physical.take_udev_backend() {
                event_loop
                    .handle()
                    .insert_source(udev, |event, _, state: &mut WaylandState| {
                        use smithay::backend::udev::UdevEvent;
                        if matches!(
                            event,
                            UdevEvent::Added { .. }
                                | UdevEvent::Changed { .. }
                                | UdevEvent::Removed { .. }
                        ) {
                            let dh = state.display_handle.clone();
                            let changed = state
                                .physical
                                .as_mut()
                                .and_then(|physical| match physical.sync_connectors(&dh) {
                                    Ok(changed) => Some((
                                        changed,
                                        physical
                                            .outputs()
                                            .iter()
                                            .map(|o| o.output.clone())
                                            .collect::<Vec<_>>(),
                                    )),
                                    Err(error) => {
                                        error!("DRM hotplug sync failed: {error:#}");
                                        None
                                    }
                                });
                            if let Some((true, list)) = changed {
                                state.outputs = list;
                                if let Some(first) = state.outputs.first() {
                                    state.output = first.clone();
                                }
                                state.sync_shell_outputs();
                            }
                        }
                    })
                    .map_err(|error| anyhow!("failed to register udev event source: {error}"))?;
            }
        }

        if backend_mode != 1 && std::path::Path::new("/usr/bin/Xwayland").exists() {
            match XWayland::spawn(
                &dh,
                None,
                std::iter::empty::<(String, String)>(),
                true,
                std::process::Stdio::null(),
                std::process::Stdio::null(),
                |_| {},
            ) {
                Ok((xwayland, xwayland_client)) => {
                    let loop_handle = event_loop.handle();
                    let dh_clone = dh.clone();
                    if let Err(error) = event_loop.handle().insert_source(
                        xwayland,
                        move |event, _, state: &mut WaylandState| match event {
                            XWaylandEvent::Ready {
                                x11_socket,
                                display_number,
                            } => {
                                std::env::set_var("DISPLAY", format!(":{display_number}"));
                                match X11Wm::start_wm(
                                    loop_handle.clone(),
                                    x11_socket,
                                    xwayland_client.clone(),
                                ) {
                                    Ok(wm) => {
                                        info!("XWayland ready on DISPLAY=:{display_number}");
                                        state.x11_wm = Some(wm);
                                    }
                                    Err(err) => error!("Failed to start X11 WM: {err}"),
                                }
                            }
                            XWaylandEvent::Error => {
                                error!("XWayland exited with an error");
                            }
                        },
                    ) {
                        error!("Failed to register XWayland event source: {error}");
                    }
                    let _ = dh_clone;
                }
                Err(error) => {
                    log::warn!("Could not spawn XWayland: {error}");
                }
            }
        }

        // Update initial shell state
        if let Ok(mut s) = shell_state.lock() {
            s.output = output_name.to_string();
            s.status = "running".to_string();
            s.wayland_socket = Some(socket_path.to_string_lossy().to_string());
            s.wakeup = Some(wakeup_ping.clone());
            s.gpu_backend_active = backend_mode != 1;
        }

        if let Some(backend) = wayland_state.nested.as_ref() {
            wayland_state.resize_output(backend.window_size());
        } else if let Some(physical) = wayland_state.physical.as_ref() {
            let size = physical.size();
            if let Ok(mut s) = shell_state.lock() {
                s.output_size = [size.0, size.1];
                s.bar.geometry = [0, 0, size.0, s.runtime_config.bar_height as i32];
                s.bar.close_button_rect = [size.0 - 25, 2, 22, 20];
            }
            wayland_state.sync_shell_outputs();
        } else if let Some(gpu) = wayland_state.headless_gpu.as_ref() {
            let size = gpu.size;
            if let Ok(mut s) = shell_state.lock() {
                s.output_size = [size.w, size.h];
                s.bar.geometry = [0, 0, size.w, s.runtime_config.bar_height as i32];
                s.bar.close_button_rect = [size.w - 25, 2, 22, 20];
            }
            wayland_state.sync_shell_outputs();
        }

        let mut plugin_pids = Vec::new();
        if backend_mode != 1 {
            let child_wayland = std::env::var("XDG_RUNTIME_DIR")
                .ok()
                .and_then(|dir| {
                    socket_path
                        .strip_prefix(format!("{dir}/"))
                        .ok()
                        .map(|p| p.to_string_lossy().to_string())
                })
                .unwrap_or_else(|| socket_path.to_string_lossy().to_string());
            for cmd in autostart_cmds {
                let _ = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(&cmd)
                    .env("WAYLAND_DISPLAY", &child_wayland)
                    .stdin(std::process::Stdio::null())
                    .spawn();
            }
            for plugin in plugin_cmds {
                if let Ok(child) = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(&plugin)
                    .env("WAYLAND_DISPLAY", &child_wayland)
                    .stdin(std::process::Stdio::null())
                    .spawn()
                {
                    plugin_pids.push(child.id());
                }
            }
        }

        let status_shell = Arc::new(Mutex::new(Arc::clone(&shell_state)));
        let pactl_pid: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
        if backend_mode != 1 {
            // Event-driven audio watcher: blocks in read() at 0.0% CPU until volume/sink changes.
            let audio_refresh = Arc::clone(&status_refresh);
            let audio_pid = Arc::clone(&pactl_pid);
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                let mut cmd = std::process::Command::new("pactl");
                cmd.arg("subscribe").env("LC_ALL", "C");
                if let Some(rt) = audio_runtime_dir() {
                    cmd.env("PULSE_RUNTIME_PATH", format!("{rt}/pulse"));
                    cmd.env("PIPEWIRE_RUNTIME_DIR", &rt);
                }
                let Ok(mut child) = cmd
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                else {
                    return;
                };
                if let Ok(mut pid_guard) = audio_pid.lock() {
                    *pid_guard = Some(child.id());
                }
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(std::result::Result::ok) {
                        if line.contains(" on sink") || line.contains(" on server") {
                            crate::signal_status_refresh(&audio_refresh);
                        }
                    }
                }
                let _ = child.wait();
                if let Ok(mut pid_guard) = audio_pid.lock() {
                    *pid_guard = None;
                }
            });

            let refresh_pair = Arc::clone(&status_refresh);
            let shell_holder = Arc::clone(&status_shell);
            let audio_watcher_pid = Arc::clone(&pactl_pid);
            std::thread::spawn(move || {
                let mut last_seq: u64 = 0;
                let mut tick_count: u64 = 0;
                let mut cache = StatusCache::default();
                loop {
                    let pactl_running = audio_watcher_pid
                        .lock()
                        .ok()
                        .is_some_and(|g| g.is_some());
                    let cur_seq = refresh_pair.0.lock().ok().map(|g| g.seq).unwrap_or(0);
                    let event_triggered = tick_count == 0 || cur_seq != last_seq;
                    last_seq = cur_seq;
                    let force_volume = event_triggered || (!pactl_running && tick_count.is_multiple_of(15));
                    if let Ok(shell_arc) = shell_holder.lock().map(|g| Arc::clone(&*g)) {
                        refresh_status_widgets(&shell_arc, force_volume, &mut cache);
                    }
                    tick_count = tick_count.wrapping_add(1);
                    let (lock, cvar) = &*refresh_pair;
                    let Ok(guard) = lock.lock() else {
                        return;
                    };
                    if guard.stop {
                        return;
                    }
                    if guard.seq != last_seq {
                        continue;
                    }
                    let (guard, _) = cvar
                        .wait_timeout(guard, std::time::Duration::from_secs(2))
                        .unwrap_or_else(|e| e.into_inner());
                    if guard.stop {
                        return;
                    }
                }
            });
        }

        Ok(WaylandServer {
            display,
            listening_socket: Some(listening_socket),
            event_loop,
            state: wayland_state,
            socket_path,
            started_at,
            status_refresh,
            status_shell,
            pactl_pid,
            plugin_pids,
            wakeup_ping,
        })
    }

    fn accept_new_clients(&mut self) {
        let Some(ref socket) = self.listening_socket else {
            return;
        };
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

    fn process_pending_wm_actions(&mut self) {
        let (pending_closes, needs_configure) = if let Ok(mut s) = self.state.shell_state.lock() {
            let closes: Vec<u32> = std::mem::take(&mut s.pending_closes);
            let conf = s.pending_configures;
            s.pending_configures = false;
            (closes, conf)
        } else {
            (Vec::new(), false)
        };

        for close_id in pending_closes {
            if let Some(surf) = self.state.window_id_to_surface.get(&close_id) {
                if let Some(toplevel) = self.state.known_toplevels.get(surf) {
                    info!("Sending close request to window #{close_id}");
                    toplevel.send_close();
                }
            } else if let Some(x11) = self.state.x11_surfaces.get(&close_id) {
                info!("Sending X11 close request to window #{close_id}");
                let _ = x11.close();
            }
        }

        if needs_configure {
            self.state.reconfigure_windows();
            self.state.needs_render = true;
        }
        self.state.sync_seat_focus();
        self.state.popup_manager.cleanup();
    }

    fn flush_wayland(&mut self) {
        if let Err(error) = self.display.dispatch_clients(&mut self.state) {
            error!("Wayland client dispatch failed: {error}");
        }
        let _ = self.display.flush_clients();
    }

    /// Dispatch pending Wayland requests and event loop timers.
    pub fn dispatch(&mut self) -> Result<()> {
        if self.state.nested.is_some() {
            let now = Instant::now();
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (s.is_animating(now), s.pending_screenshot.is_some())
                })
                .unwrap_or((false, false));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty();
            let timeout = if want_frame {
                Duration::ZERO
            } else {
                Duration::from_millis(250)
            };

            let _ = self
                .event_loop
                .dispatch(Some(timeout), &mut self.state);
            if self.state.nested_close_requested {
                return Err(anyhow!("Nested compositor window was closed"));
            }

            self.accept_new_clients();
            self.process_pending_wm_actions();
            self.flush_wayland();

            let now = Instant::now();
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (s.is_animating(now), s.pending_screenshot.is_some())
                })
                .unwrap_or((false, false));

            if self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
            {
                self.state.needs_render = false;
                self.render_nested(has_screenshot)?;
                let still_animating = self
                    .state
                    .shell_state
                    .lock()
                    .map(|s| s.is_animating(Instant::now()))
                    .unwrap_or(false);
                if still_animating {
                    self.state.needs_render = true;
                }
                let _ = self.display.flush_clients();
            }
            return Ok(());
        }

        if self.state.headless_gpu.is_some() {
            let now = Instant::now();
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (s.is_animating(now), s.pending_screenshot.is_some())
                })
                .unwrap_or((false, false));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty();
            let timeout = if want_frame {
                let gpu = self.state.headless_gpu.as_ref().unwrap();
                let elapsed = gpu.last_frame_at.elapsed();
                if elapsed >= gpu.frame_interval || has_screenshot || !self.state.pending_screencopies.is_empty() {
                    Duration::ZERO
                } else {
                    gpu.frame_interval - elapsed
                }
            } else {
                Duration::from_millis(250)
            };

            let _ = self.event_loop.dispatch(Some(timeout), &mut self.state);
            self.accept_new_clients();
            self.process_pending_wm_actions();
            self.flush_wayland();

            let now = Instant::now();
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (s.is_animating(now), s.pending_screenshot.is_some())
                })
                .unwrap_or((false, false));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty();
            let due = self.state.headless_gpu.as_ref().is_some_and(|gpu| {
                gpu.last_frame_at.elapsed() >= gpu.frame_interval
                    || has_screenshot
                    || !self.state.pending_screencopies.is_empty()
            });
            if want_frame && due {
                self.state.needs_render = false;
                self.render_headless_gpu(has_screenshot)?;
                let still_animating = self
                    .state
                    .shell_state
                    .lock()
                    .map(|s| s.is_animating(Instant::now()))
                    .unwrap_or(false);
                if still_animating {
                    self.state.needs_render = true;
                }
                let _ = self.display.flush_clients();
            }
            return Ok(());
        }

        if self.state.physical.is_some() {
            let now = Instant::now();
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (s.is_animating(now), s.pending_screenshot.is_some())
                })
                .unwrap_or((false, false));
            let frame_pending = self
                .state
                .physical
                .as_ref()
                .is_some_and(|p| p.is_frame_pending());
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty();
            let timeout = if want_frame && !frame_pending {
                Duration::ZERO
            } else if animating {
                Duration::from_millis(4)
            } else {
                Duration::from_millis(250)
            };
            // Wait for kernel/libinput/DRM/client socket events, then flush input to clients
            // immediately before starting any GPU render or KMS fence wait.
            let _ = self.event_loop.dispatch(Some(timeout), &mut self.state);

            self.accept_new_clients();
            self.process_pending_wm_actions();
            self.flush_wayland();

            let now = Instant::now();
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (s.is_animating(now), s.pending_screenshot.is_some())
                })
                .unwrap_or((false, false));
            if self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
            {
                let frame_ready = self
                    .state
                    .physical
                    .as_ref()
                    .is_some_and(|p| p.frame_ready());
                if frame_ready || has_screenshot || !self.state.pending_screencopies.is_empty() {
                    if !animating {
                        self.state.needs_render = false;
                    }
                    self.render_physical()?;
                    let still_animating = self
                        .state
                        .shell_state
                        .lock()
                        .map(|s| s.is_animating(Instant::now()))
                        .unwrap_or(false);
                    if still_animating {
                        self.state.needs_render = true;
                    }
                }
            }
            let _ = self.display.flush_clients();
            return Ok(());
        }

        // Headless test mode: clean up unsupported GPU screencopies and pump events.
        for pending in self.state.pending_screencopies.drain(..) {
            pending.frame.failed();
        }
        if let Some(locker) = self.state.pending_lock.take() {
            locker.lock();
        }
        self.accept_new_clients();
        self.process_pending_wm_actions();
        self.flush_wayland();
        let _ = self
            .event_loop
            .dispatch(Some(Duration::from_millis(100)), &mut self.state);
        self.flush_wayland();
        Ok(())
    }

    fn record_render_latency(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u64::MAX as u128) as u64;
        if let Ok(mut s) = self.state.shell_state.lock() {
            if s.render_latencies_us.len() >= 600 {
                s.render_latencies_us.pop_front();
            }
            s.render_latencies_us.push_back(us);
        }
    }

    fn render_nested(&mut self, has_screenshot: bool) -> Result<()> {
        let Some(mut backend) = self.state.nested.take() else {
            return Ok(());
        };
        let mut damage_tracker = self.state.nested_damage.take();
        let render_started = Instant::now();
        let result = (|| -> Result<()> {
            let size = backend.window_size();
            let screencopies = std::mem::take(&mut self.state.pending_screencopies);
            let elapsed = self.started_at.elapsed();
            let age = if self.state.nested_has_presented {
                let _ = backend
                    .bind()
                    .map_err(|e| anyhow!("Failed to bind nested framebuffer: {e}"))?;
                backend.buffer_age().unwrap_or(0)
            } else {
                0
            };
            let (renderer, mut framebuffer) = backend
                .bind()
                .map_err(|e| anyhow!("Failed to bind nested framebuffer: {e}"))?;
            let out_clone = self.state.output.clone();
            let elements = build_scene_elements_for_output(
                renderer,
                &mut self.state,
                &out_clone,
                (0, 0),
                size.w,
                size.h,
                true,
            );
            let clear = if self.state.session_locked {
                Color32F::new(0.0, 0.0, 0.0, 1.0)
            } else {
                Color32F::new(0.157, 0.161, 0.137, 1.0)
            };

            let tracker = damage_tracker
                .get_or_insert_with(|| OutputDamageTracker::new(size, 1.0, Transform::Flipped180));
            let damage_rects: Option<Vec<Rectangle<i32, Physical>>> = {
                let res = tracker
                    .render_output(renderer, &mut framebuffer, age, &elements, clear)
                    .map_err(|e| anyhow!("Failed to render nested output: {e}"))?;
                res.damage.cloned()
            };
            drop(framebuffer);

            for pending in screencopies {
                let copy_elements = build_scene_elements_for_output(
                    renderer,
                    &mut self.state,
                    &out_clone,
                    (0, 0),
                    size.w,
                    size.h,
                    pending.overlay_cursor,
                );
                screencopy::complete_screencopy(renderer, size, &copy_elements, &pending, elapsed);
            }
            if has_screenshot {
                fulfill_pending_screenshot(renderer, &mut self.state, &out_clone, (0, 0), size);
            }
            if let Some(locker) = self.state.pending_lock.take() {
                locker.lock();
            }

            if let Some(rects) = damage_rects {
                let submit_rects = if self.state.nested_has_presented {
                    Some(rects.as_slice())
                } else {
                    None
                };
                backend
                    .submit(submit_rects)
                    .map_err(|e| anyhow!("Failed to present nested frame: {e}"))?;
                self.state.nested_has_presented = true;
            } else if !self.state.nested_has_presented {
                backend
                    .submit(None)
                    .map_err(|e| anyhow!("Failed to present initial nested frame: {e}"))?;
                self.state.nested_has_presented = true;
            }
            Ok(())
        })();
        self.state.nested_damage = damage_tracker;
        self.state.nested = Some(backend);
        if result.is_ok() {
            let elapsed = self.started_at.elapsed();
            let frame_time = elapsed.as_millis() as u32;
            let out_clone = self.state.output.clone();
            let seq = self.state.frame_seq.wrapping_add(1);
            self.state.frame_seq = seq;
            protocols::complete_frame_presentation(
                &mut self.state,
                &out_clone,
                frame_time,
                seq,
                wp_presentation_feedback::Kind::Vsync,
            );
            self.record_render_latency(render_started.elapsed());
        }
        result
    }

    fn render_headless_gpu(&mut self, has_screenshot: bool) -> Result<()> {
        let Some(mut gpu) = self.state.headless_gpu.take() else {
            return Ok(());
        };
        let render_started = Instant::now();
        let result = (|| -> Result<()> {
            let size = gpu.size;
            let screencopies = std::mem::take(&mut self.state.pending_screencopies);
            let elapsed = self.started_at.elapsed();
            let out_clone = self.state.output.clone();
            let elements = build_scene_elements_for_output(
                &mut gpu.renderer,
                &mut self.state,
                &out_clone,
                (0, 0),
                size.w,
                size.h,
                true,
            );
            let _ = gpu.render_frame(&elements, self.state.session_locked)?;

            for pending in screencopies {
                let copy_elements = build_scene_elements_for_output(
                    &mut gpu.renderer,
                    &mut self.state,
                    &out_clone,
                    (0, 0),
                    size.w,
                    size.h,
                    pending.overlay_cursor,
                );
                screencopy::complete_screencopy(
                    &mut gpu.renderer,
                    size,
                    &copy_elements,
                    &pending,
                    elapsed,
                );
            }
            if has_screenshot {
                fulfill_pending_screenshot(
                    &mut gpu.renderer,
                    &mut self.state,
                    &out_clone,
                    (0, 0),
                    size,
                );
            }
            if let Some(locker) = self.state.pending_lock.take() {
                locker.lock();
            }
            Ok(())
        })();
        self.state.headless_gpu = Some(gpu);
        if result.is_ok() {
            let elapsed = self.started_at.elapsed();
            let frame_time = elapsed.as_millis() as u32;
            let out_clone = self.state.output.clone();
            let seq = self.state.frame_seq.wrapping_add(1);
            self.state.frame_seq = seq;
            protocols::complete_frame_presentation(
                &mut self.state,
                &out_clone,
                frame_time,
                seq,
                wp_presentation_feedback::Kind::Vsync,
            );
            self.record_render_latency(render_started.elapsed());
        }
        result
    }

    fn render_physical(&mut self) -> Result<()> {
        let Some(mut physical) = self.state.physical.take() else {
            return Ok(());
        };
        let render_started = Instant::now();
        let mut any_scanout = false;
        let result = (|| -> Result<()> {
            let screencopies = std::mem::take(&mut self.state.pending_screencopies);
            let elapsed = self.started_at.elapsed();
            for pending in screencopies {
                let target_idx = pending
                    .output
                    .as_ref()
                    .and_then(|req| {
                        physical
                            .outputs()
                            .iter()
                            .position(|o| o.output.name() == req.name())
                    })
                    .unwrap_or(0);
                if let Some(out) = physical.outputs().get(target_idx) {
                    let out_obj = out.output.clone();
                    let out_loc = out.location;
                    let (w, h) = out.size;
                    let copy_elements = build_scene_elements_for_output(
                        &mut physical.renderer,
                        &mut self.state,
                        &out_obj,
                        out_loc,
                        w,
                        h,
                        pending.overlay_cursor,
                    );
                    screencopy::complete_screencopy(
                        &mut physical.renderer,
                        (w, h).into(),
                        &copy_elements,
                        &pending,
                        elapsed,
                    );
                }
            }
            if let Some(first) = physical.outputs().first() {
                let first_out = first.output.clone();
                let first_loc = first.location;
                let (first_w, first_h) = first.size;
                fulfill_pending_screenshot(
                    &mut physical.renderer,
                    &mut self.state,
                    &first_out,
                    first_loc,
                    (first_w, first_h).into(),
                );
            }

            let mut presented_any = false;
            let mut checked_ready = false;
            struct OutputRenderTarget {
                index: usize,
                output: Output,
                location: (i32, i32),
                size: (i32, i32),
            }
            let output_meta: Vec<OutputRenderTarget> = physical
                .outputs()
                .iter()
                .enumerate()
                .map(|(index, o)| OutputRenderTarget {
                    index,
                    output: o.output.clone(),
                    location: o.location,
                    size: o.size,
                })
                .collect();
            for target in output_meta {
                if !physical.output_frame_ready(target.index) {
                    continue;
                }
                checked_ready = true;
                let elements = build_scene_elements_for_output(
                    &mut physical.renderer,
                    &mut self.state,
                    &target.output,
                    target.location,
                    target.size.0,
                    target.size.1,
                    true,
                );
                let (queued, scanout) = physical.present_output(target.index, &elements)?;
                if queued {
                    presented_any = true;
                }
                if scanout {
                    any_scanout = true;
                }
            }

            if checked_ready && !presented_any && !physical.is_frame_pending() {
                // No damage on DRM planes: don't stall clients waiting on frame callbacks.
                if let Some(locker) = self.state.pending_lock.take() {
                    locker.lock();
                }
                let frame_time = elapsed.as_millis() as u32;
                let out_clone = self.state.output.clone();
                let seq = self.state.frame_seq;
                protocols::complete_frame_presentation(
                    &mut self.state,
                    &out_clone,
                    frame_time,
                    seq,
                    wp_presentation_feedback::Kind::Vsync,
                );
            } else if presented_any {
                if let Some(locker) = self.state.pending_lock.take() {
                    locker.lock();
                }
            }
            Ok(())
        })();
        self.state.physical = Some(physical);
        if result.is_ok() {
            if let Ok(mut s) = self.state.shell_state.lock() {
                s.direct_scanout = any_scanout;
            }
            self.record_render_latency(render_started.elapsed());
        }
        result
    }
}

/// Lightweight Copy representation of a visible window slot (avoids cloning Strings).
#[derive(Clone, Copy)]
struct WindowSlot {
    id: u32,
    geometry: [i32; 4],
    floating: bool,
    fullscreen: bool,
    focused: bool,
    border_color: [f32; 4],
    alpha: f32,
}

fn ordered_visible_slots(shell: &ShellState) -> Vec<WindowSlot> {
    let mut visible: Vec<WindowSlot> = shell
        .windows
        .iter()
        .filter(|w| w.visible)
        .map(|w| WindowSlot {
            id: w.id,
            geometry: w.geometry,
            floating: w.floating,
            fullscreen: w.fullscreen,
            focused: w.focused,
            border_color: if w.focused {
                shell.runtime_config.border_focused
            } else {
                shell.runtime_config.border_normal
            },
            alpha: 1.0,
        })
        .collect();
    visible.sort_by_key(|w| {
        let tier = if w.fullscreen {
            0usize
        } else if w.floating {
            1usize
        } else {
            2usize
        };
        let mru = shell
            .focus_stack
            .iter()
            .position(|&id| id == w.id)
            .unwrap_or(usize::MAX);
        (tier, mru)
    });
    visible
}

fn ordered_visible_windows(shell: &ShellState) -> Vec<WindowEntry> {
    let mut visible: Vec<WindowEntry> = shell
        .windows
        .iter()
        .filter(|w| w.visible)
        .cloned()
        .collect();
    visible.sort_by_key(|w| {
        let tier = if w.fullscreen {
            0usize
        } else if w.floating {
            1usize
        } else {
            2usize
        };
        let mru = shell
            .focus_stack
            .iter()
            .position(|&id| id == w.id)
            .unwrap_or(usize::MAX);
        (tier, mru)
    });
    visible
}

fn point_in_rect(point: Point<f64, Logical>, rect: [i32; 4]) -> bool {
    point.x >= rect[0] as f64
        && point.y >= rect[1] as f64
        && point.x < (rect[0] + rect[2]) as f64
        && point.y < (rect[1] + rect[3]) as f64
}

fn collect_layer_surfaces(
    output: &Output,
    layers: &[WlrLayer],
) -> Vec<(LayerSurface, Point<i32, Logical>)> {
    let map = layer_map_for_output(output);
    let mut items = Vec::new();
    for &layer in layers {
        for ls in map.layers_on(layer).rev() {
            if let Some(geom) = map.layer_geometry(ls) {
                items.push((ls.clone(), geom.loc));
            }
        }
    }
    items
}

fn append_layer_elements(
    renderer: &mut GlesRenderer,
    elements: &mut Vec<drm::SurfaceElement>,
    layers: &[(LayerSurface, Point<i32, Logical>)],
) {
    for (ls, loc) in layers {
        for (popup, rel_loc) in PopupManager::popups_for_surface(ls.wl_surface()) {
            let offset = surface_geometry_offset(popup.wl_surface());
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                popup.wl_surface(),
                (loc.x + rel_loc.x - offset.x, loc.y + rel_loc.y - offset.y),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        elements.extend(render_elements_from_surface_tree::<
            GlesRenderer,
            drm::SurfaceElement,
        >(
            renderer,
            ls.wl_surface(),
            (loc.x, loc.y),
            1.0,
            1.0,
            Kind::Unspecified,
        ));
    }
}

fn rect_intersects(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn build_scene_elements_for_output(
    renderer: &mut GlesRenderer,
    state: &mut WaylandState,
    target_output: &Output,
    output_loc: (i32, i32),
    width: i32,
    height: i32,
    include_cursor: bool,
) -> Vec<drm::SurfaceElement> {
    let frame_now = Instant::now();
    let out_rect = [output_loc.0, output_loc.1, width.max(1), height.max(1)];
    let cursor_on_output =
        state.outputs.len() <= 1 || point_in_rect(state.pointer_location, out_rect);
    let mut elements = if include_cursor && cursor_on_output {
        let local_cursor: Point<f64, Logical> = (
            state.pointer_location.x - output_loc.0 as f64,
            state.pointer_location.y - output_loc.1 as f64,
        )
            .into();
        state
            .cursor_cache
            .render_cursor(renderer, &mut state.cursor_status, local_cursor)
    } else {
        Vec::new()
    };

    if state.session_locked {
        if let Some(lock) = state.lock_surfaces.get(target_output.name().as_str()) {
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                lock.wl_surface(),
                (0, 0),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        return elements;
    }

    let has_layers = {
        let map = layer_map_for_output(target_output);
        let any = map.layers().next().is_some();
        any
    };
    if has_layers {
        let overlay_layers = collect_layer_surfaces(target_output, &[WlrLayer::Overlay]);
        append_layer_elements(renderer, &mut elements, &overlay_layers);
    }

    let is_primary =
        state.outputs.len() <= 1 || target_output.name() == state.output.name();
    let mut windows_buf = std::mem::take(&mut state.window_slots_scratch);
    windows_buf.clear();
    let (overlays, bar_dock, border_width) =
        match state.shell_state.lock() {
            Ok(mut shell) => {
                if let Some(started) = shell.animation_started {
                    let anim_secs = shell.animation_duration_secs();
                    if frame_now.duration_since(started).as_secs_f32() >= anim_secs {
                        shell.animation_started = None;
                        shell.animation_from.clear();
                    }
                }
                shell.sync_ui_animations(frame_now);
                let scale = shell.anim_scale();
                let has_overlay = shell.ui_anim.has_any_visible_overlay(frame_now, scale);
                let overlays = if is_primary && has_overlay {
                    crate::ui::render::render_foreground_overlays(
                        renderer, &shell, width, height, frame_now,
                    )
                } else {
                    Vec::new()
                };
                let bar_dock = if is_primary {
                    crate::ui::render::render_bar_and_dock(renderer, &shell, width, frame_now)
                } else {
                    Vec::new()
                };
                let layout_kind: crate::wm::LayoutKind =
                    shell.layout.parse().unwrap_or(crate::wm::LayoutKind::Tile);
                let tiled_count = shell.windows.iter().filter(|w| w.visible && !w.floating).count();
                let bw = crate::wm::effective_border_width(&shell, tiled_count, layout_kind);
                let fc = shell.runtime_config.border_focused;
                let nc = shell.runtime_config.border_normal;
                for mut slot in ordered_visible_slots(&shell) {
                    if let Some(w_ref) = shell.windows.iter().find(|w| w.id == slot.id) {
                        let mut geom = shell.animated_geometry(w_ref, frame_now);
                        let ([dx, dy], alpha) =
                            shell.ui_anim.window_visual_transform(slot.id, frame_now, scale);
                        geom[0] += dx;
                        geom[1] += dy;
                        slot.alpha = alpha;
                        slot.border_color = shell.ui_anim.window_border_color(
                            slot.id,
                            slot.focused,
                            fc,
                            nc,
                            frame_now,
                            scale,
                        );
                        if rect_intersects(geom, out_rect) {
                            windows_buf.push((slot, geom));
                        }
                    }
                }
                (overlays, bar_dock, bw)
            }
            Err(_) => (
                Vec::new(),
                Vec::new(),
                crate::config::BORDER_WIDTH as i32,
            ),
        };

    elements.extend(overlays);

    if has_layers {
        let top_layers = collect_layer_surfaces(target_output, &[WlrLayer::Top]);
        append_layer_elements(renderer, &mut elements, &top_layers);
    }

    // Popups and X11 override-redirect menus above bar/dock and windows.
    for x11 in state.x11_override_redirect.iter().rev() {
        if let Some(surf) = x11.wl_surface() {
            let geom = x11.geometry();
            let rect = [geom.loc.x, geom.loc.y, geom.size.w.max(1), geom.size.h.max(1)];
            if !rect_intersects(rect, out_rect) {
                continue;
            }
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                &surf,
                (geom.loc.x - output_loc.0, geom.loc.y - output_loc.1),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
    }
    for (window, geom) in &windows_buf {
        let Some(toplevel_surface) = state.window_wl_surface(window.id) else {
            continue;
        };
        let client_rect = crate::wm::client_geometry_with_border(*geom, window.fullscreen, border_width);
        for (popup, rel_loc) in PopupManager::popups_for_surface(&toplevel_surface) {
            let offset = surface_geometry_offset(popup.wl_surface());
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                popup.wl_surface(),
                (
                    client_rect[0] + rel_loc.x - offset.x - output_loc.0,
                    client_rect[1] + rel_loc.y - offset.y - output_loc.1,
                ),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
    }

    elements.extend(bar_dock);

    // Windows in front-to-back Z-order: borders frame each window right before
    // its surface so borders never overlap higher-Z floating windows or client pixels.
    for &(window, geom) in windows_buf.iter() {
        let Some(surface) = state.window_wl_surface(window.id) else {
            continue;
        };
        let local_geom = [
            geom[0] - output_loc.0,
            geom[1] - output_loc.1,
            geom[2],
            geom[3],
        ];
        if !window.fullscreen {
            crate::ui::render::render_window_border(
                &mut elements,
                window.id,
                local_geom,
                border_width,
                window.border_color,
                window.alpha,
            );
        }
        let client_rect =
            crate::wm::client_geometry_with_border(local_geom, window.fullscreen, border_width);
        let offset = surface_geometry_offset(&surface);
        elements.extend(render_elements_from_surface_tree::<
            GlesRenderer,
            drm::SurfaceElement,
        >(
            renderer,
            &surface,
            (client_rect[0] - offset.x, client_rect[1] - offset.y),
            1.0,
            window.alpha,
            Kind::Unspecified,
        ));
    }

    if has_layers {
        let bottom_layers =
            collect_layer_surfaces(target_output, &[WlrLayer::Bottom, WlrLayer::Background]);
        append_layer_elements(renderer, &mut elements, &bottom_layers);
    }

    windows_buf.clear();
    state.window_slots_scratch = windows_buf;
    elements
}

fn fulfill_pending_screenshot(
    renderer: &mut GlesRenderer,
    state: &mut WaylandState,
    target_output: &Output,
    output_loc: (i32, i32),
    size: Size<i32, Physical>,
) {
    let pending = state
        .shell_state
        .lock()
        .ok()
        .and_then(|mut s| s.pending_screenshot.take());
    let Some(pending) = pending else {
        return;
    };
    let path = pending.lock().ok().map(|p| p.path.clone());
    let Some(path) = path else {
        return;
    };
    let elements = build_scene_elements_for_output(
        renderer,
        state,
        target_output,
        output_loc,
        size.w,
        size.h,
        true,
    );
    let outcome = screencopy::capture_png_to_path(renderer, size, &elements, &path)
        .map_err(|e| e.to_string());
    if let Ok(mut guard) = pending.lock() {
        guard.result = Some(outcome);
    };
}

#[derive(Default)]
struct StatusCache {
    volume: Option<String>,
    brightness: Option<String>,
    battery: Option<String>,
    clock: Option<String>,
}

fn cached_backlight_paths() -> Option<&'static (PathBuf, PathBuf)> {
    static PATHS: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    PATHS
        .get_or_init(|| {
            let entries = std::fs::read_dir("/sys/class/backlight").ok()?;
            for entry in entries.flatten() {
                let p = entry.path();
                let cur = p.join("brightness");
                let max = p.join("max_brightness");
                if cur.exists() && max.exists() {
                    return Some((cur, max));
                }
            }
            None
        })
        .as_ref()
}

fn cached_battery_paths() -> Option<&'static (PathBuf, PathBuf)> {
    static PATHS: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    PATHS
        .get_or_init(|| {
            let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
            for entry in entries.flatten() {
                let p = entry.path();
                if std::fs::read_to_string(p.join("type"))
                    .ok()
                    .is_some_and(|t| t.trim() == "Battery")
                {
                    let cap = p.join("capacity");
                    let st = p.join("status");
                    if cap.exists() && st.exists() {
                        return Some((cap, st));
                    }
                }
            }
            None
        })
        .as_ref()
}

fn read_sysfs_backlight() -> Option<String> {
    let (cur_path, max_path) = cached_backlight_paths()?;
    let cur: u64 = std::fs::read_to_string(cur_path).ok()?.trim().parse().ok()?;
    let max: u64 = std::fs::read_to_string(max_path).ok()?.trim().parse().ok()?;
    let pct = cur
        .saturating_mul(100)
        .saturating_add(max / 2)
        .checked_div(max)?;
    Some(format!("\u{2600} {pct}%"))
}

fn format_local_clock() -> String {
    let mut now: libc::time_t = 0;
    unsafe { libc::time(&mut now) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    const MONTHS: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let wday = DAYS.get(tm.tm_wday as usize).copied().unwrap_or("---");
    let mon = MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("---");
    format!(
        "\u{25f7} {:02}:{:02} {} {:02} {}",
        tm.tm_hour, tm.tm_min, wday, tm.tm_mday, mon
    )
}

fn audio_runtime_dir() -> Option<String> {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let p = std::path::Path::new(&xdg);
        if p.join("pipewire-0").exists() || p.join("pulse/native").exists() {
            return None;
        }
    }
    let uid = unsafe { libc::geteuid() };
    let candidate = format!("/run/user/{uid}");
    let p = std::path::Path::new(&candidate);
    (p.join("pipewire-0").exists() || p.join("pulse/native").exists()).then_some(candidate)
}

fn refresh_status_widgets(
    shell_state: &Arc<Mutex<ShellState>>,
    force_volume: bool,
    cache: &mut StatusCache,
) {
    let volume = if force_volume {
        let mut cmd = std::process::Command::new("wpctl");
        cmd.args(["get-volume", "@DEFAULT_AUDIO_SINK@"]);
        if let Some(rt) = audio_runtime_dir() {
            cmd.env("PIPEWIRE_RUNTIME_DIR", &rt);
        }
        Some(
            cmd.output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|output| {
                    let muted = output.contains("[MUTED]");
                    let pct = output
                        .split_whitespace()
                        .find_map(|part| part.parse::<f32>().ok())
                        .map(|value| (value * 100.0).round() as u32);
                    match (muted, pct) {
                        (true, Some(p)) => format!("\u{00d7} MUTE {p:>2}%"),
                        (true, None) => "\u{00d7} MUTE".to_string(),
                        (false, Some(p)) => format!("\u{266a} {:>3}%", p),
                        (false, None) => "\u{266a} --".to_string(),
                    }
                })
                .unwrap_or_else(|| "\u{266a} --".to_string()),
        )
    } else {
        None
    };
    let brightness = read_sysfs_backlight().unwrap_or_else(|| "\u{2600} --".to_string());
    let battery = cached_battery_paths()
        .and_then(|(cap_path, st_path)| {
            let capacity = std::fs::read_to_string(cap_path).ok()?;
            let status = std::fs::read_to_string(st_path).ok()?;
            let icon = if status.trim() == "Charging" {
                '\u{26a1}'
            } else {
                '\u{25ae}'
            };
            Some(format!("{} {}%", icon, capacity.trim()))
        })
        .unwrap_or_else(|| "\u{25ae} --".to_string());
    let clock = format_local_clock();

    let vol_changed = volume
        .as_ref()
        .is_some_and(|v| cache.volume.as_deref() != Some(v.as_str()));
    let brt_changed = cache.brightness.as_deref() != Some(brightness.as_str());
    let bat_changed = cache.battery.as_deref() != Some(battery.as_str());
    let clk_changed = cache.clock.as_deref() != Some(clock.as_str());
    if !(vol_changed || brt_changed || bat_changed || clk_changed) {
        return;
    }

    if let Some(v) = &volume {
        cache.volume = Some(v.clone());
    }
    cache.brightness = Some(brightness.clone());
    cache.battery = Some(battery.clone());
    cache.clock = Some(clock.clone());

    if let Ok(mut shell) = shell_state.lock() {
        let mut any_changed = false;
        let items = [
            if vol_changed {
                volume.map(|v| ("twm-volume", v, Some("pavucontrol")))
            } else {
                None
            },
            brt_changed.then_some(("twm-backlight", brightness, None)),
            bat_changed.then_some(("twm-battery", battery, None)),
            clk_changed.then_some(("twm-clock", clock, None)),
        ];
        for (id, text, click) in items.into_iter().flatten() {
            let changed = shell
                .bar
                .widgets
                .iter()
                .find(|w| w.id == id)
                .is_none_or(|w| w.text != text);
            if changed {
                any_changed = true;
                shell.bar.push_widget(crate::ui::bar::BarWidget {
                    id: id.to_string(),
                    icon: None,
                    text,
                    click: click.map(str::to_string),
                });
            }
        }
        if any_changed {
            shell.wake_compositor();
        }
    }
}

fn process_keyboard_key(
    state: &mut WaylandState,
    keycode: smithay::backend::input::Keycode,
    key_state: smithay::backend::input::KeyState,
    time: u32,
) -> bool {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return false;
    };
    let pressed = key_state == smithay::backend::input::KeyState::Pressed;
    let mut intercepted = false;
    keyboard.input::<(), _>(
        state,
        keycode,
        key_state,
        0.into(),
        time,
        |state, modifiers, key| {
            let raw_code = keycode.raw();
            if !pressed {
                if state.intercepted_keycodes.remove(&raw_code) {
                    return FilterResult::Intercept(());
                }
                return FilterResult::Forward;
            }
            let symbol = key.modified_sym();
            if (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12)
                .contains(&symbol.raw())
            {
                let vt = (symbol.raw() - keysyms::KEY_XF86Switch_VT_1 + 1) as i32;
                if let Some(physical) = state.physical.as_mut() {
                    if let Err(error) = physical.change_vt(vt) {
                        error!("Failed to switch to VT {vt}: {error:#}");
                    }
                }
                state.intercepted_keycodes.insert(raw_code);
                intercepted = true;
                return FilterResult::Intercept(());
            }
            let name = match symbol.raw() {
                keysyms::KEY_Return | keysyms::KEY_KP_Enter => "return".to_string(),
                keysyms::KEY_Tab | keysyms::KEY_ISO_Left_Tab => "tab".to_string(),
                keysyms::KEY_space => "space".to_string(),
                keysyms::KEY_Escape => "escape".to_string(),
                keysyms::KEY_BackSpace => "backspace".to_string(),
                keysyms::KEY_Left => "left".to_string(),
                keysyms::KEY_Right => "right".to_string(),
                keysyms::KEY_Up => "up".to_string(),
                keysyms::KEY_Down => "down".to_string(),
                keysyms::KEY_minus | keysyms::KEY_underscore => "minus".to_string(),
                keysyms::KEY_equal | keysyms::KEY_plus => "equal".to_string(),
                keysyms::KEY_comma | keysyms::KEY_less => "comma".to_string(),
                keysyms::KEY_period | keysyms::KEY_greater => "period".to_string(),
                keysyms::KEY_XF86AudioRaiseVolume => "xf86audioraisevolume".to_string(),
                keysyms::KEY_XF86AudioLowerVolume => "xf86audiolowervolume".to_string(),
                keysyms::KEY_XF86AudioMute => "xf86audiomute".to_string(),
                keysyms::KEY_XF86MonBrightnessUp => "xf86monbrightnessup".to_string(),
                keysyms::KEY_XF86MonBrightnessDown => "xf86monbrightnessdown".to_string(),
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
            let key_dispatch = state.key_dispatch;
            let consumed = state.shell_state.lock().ok().is_some_and(|mut shell| {
                key_dispatch(&mut shell, &state.observer, &name, modifiers)
            });
            debug!(
                "Keyboard event: keycode={:?} keysym={:?} name={:?} modifiers={:?} consumed={}",
                key,
                symbol.raw(),
                name,
                modifiers,
                consumed
            );
            if consumed {
                state.intercepted_keycodes.insert(raw_code);
                intercepted = true;
                FilterResult::Intercept(())
            } else {
                FilterResult::Forward
            }
        },
    );
    if intercepted {
        state.sync_seat_focus();
    }
    intercepted
}

fn surface_under_layer(
    output: &Output,
    layers: &[WlrLayer],
    location: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>, Option<u32>)> {
    for (ls, loc) in collect_layer_surfaces(output, layers) {
        for (popup, rel_loc) in PopupManager::popups_for_surface(ls.wl_surface()) {
            let offset = surface_geometry_offset(popup.wl_surface());
            let origin: Point<i32, Logical> =
                (loc.x + rel_loc.x - offset.x, loc.y + rel_loc.y - offset.y).into();
            if let Some((surf, surf_loc)) = under_from_surface_tree(
                popup.wl_surface(),
                location,
                origin,
                WindowSurfaceType::ALL,
            ) {
                return Some((surf, surf_loc.to_f64(), None));
            }
        }
        if let Some((surf, surf_loc)) =
            under_from_surface_tree(ls.wl_surface(), location, loc, WindowSurfaceType::ALL)
        {
            return Some((surf, surf_loc.to_f64(), None));
        }
    }
    None
}

fn surface_under_pointer(
    state: &WaylandState,
    location: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>, Option<u32>)> {
    let active_output = state.output_at_point(location);
    let out_loc = active_output.current_location();
    let local_location: Point<f64, Logical> =
        (location.x - out_loc.x as f64, location.y - out_loc.y as f64).into();

    if state.session_locked {
        if let Some(lock) = state.lock_surfaces.get(active_output.name().as_str()) {
            if let Some((surf, surf_loc)) = under_from_surface_tree(
                lock.wl_surface(),
                local_location,
                (0, 0),
                WindowSurfaceType::ALL,
            ) {
                return Some((surf, surf_loc.to_f64() + out_loc.to_f64(), None));
            }
            return Some((lock.wl_surface().clone(), out_loc.to_f64(), None));
        }
        return None;
    }

    if let Some((surf, surf_loc, id)) = surface_under_layer(
        active_output,
        &[WlrLayer::Overlay, WlrLayer::Top],
        local_location,
    ) {
        return Some((surf, surf_loc + out_loc.to_f64(), id));
    }

    for x11 in state.x11_override_redirect.iter().rev() {
        if let Some(surf) = x11.wl_surface() {
            let loc = x11.geometry().loc;
            if let Some((hit, hit_loc)) =
                under_from_surface_tree(&surf, location, loc, WindowSurfaceType::ALL)
            {
                return Some((hit, hit_loc.to_f64(), None));
            }
        }
    }

    let (windows, border_width) = state
        .shell_state
        .lock()
        .ok()
        .map(|shell| {
            let layout_kind: crate::wm::LayoutKind =
                shell.layout.parse().unwrap_or(crate::wm::LayoutKind::Tile);
            let tiled_count = shell.windows.iter().filter(|w| w.visible && !w.floating).count();
            let bw = crate::wm::effective_border_width(&shell, tiled_count, layout_kind);
            (ordered_visible_slots(&shell), bw)
        })
        .unwrap_or_default();

    for window in &windows {
        let Some(toplevel_surface) = state.window_wl_surface(window.id) else {
            continue;
        };
        let client_rect =
            crate::wm::client_geometry_with_border(window.geometry, window.fullscreen, border_width);
        for (popup, rel_loc) in PopupManager::popups_for_surface(&toplevel_surface) {
            let offset = surface_geometry_offset(popup.wl_surface());
            let origin: Point<i32, Logical> = (
                client_rect[0] + rel_loc.x - offset.x,
                client_rect[1] + rel_loc.y - offset.y,
            )
                .into();
            if let Some((surf, surf_loc)) = under_from_surface_tree(
                popup.wl_surface(),
                location,
                origin,
                WindowSurfaceType::ALL,
            ) {
                return Some((surf, surf_loc.to_f64(), Some(window.id)));
            }
        }
    }

    for window in &windows {
        if !point_in_rect(location, window.geometry) {
            continue;
        }
        let Some(surface) = state.window_wl_surface(window.id) else {
            continue;
        };
        let client_rect =
            crate::wm::client_geometry_with_border(window.geometry, window.fullscreen, border_width);
        let offset = surface_geometry_offset(&surface);
        let origin: Point<i32, Logical> =
            (client_rect[0] - offset.x, client_rect[1] - offset.y).into();
        if let Some((surf, surf_loc)) =
            under_from_surface_tree(&surface, location, origin, WindowSurfaceType::ALL)
        {
            return Some((surf, surf_loc.to_f64(), Some(window.id)));
        }
        return Some((surface, origin.to_f64(), Some(window.id)));
    }

    surface_under_layer(
        active_output,
        &[WlrLayer::Bottom, WlrLayer::Background],
        local_location,
    )
    .map(|(surf, surf_loc, id)| (surf, surf_loc + out_loc.to_f64(), id))
}

fn forward_pointer_axis<B: InputBackend>(state: &mut WaylandState, event: B::PointerAxisEvent)
where
    B::PointerAxisEvent: PointerAxisEvent<B>,
{
    let time = event.time_msec();
    state.route_pointer_focus_only();
    let source = event.source();
    let mut frame = AxisFrame::new(time).source(source);
    let mut has_event = false;
    for (idx, axis) in [Axis::Horizontal, Axis::Vertical].into_iter().enumerate() {
        if let Some(raw_amount) = event.amount(axis) {
            let amount = if source == AxisSource::Finger {
                match state.finger_scroll_filter[idx].filter(time, raw_amount) {
                    Some(v) => v,
                    None => continue,
                }
            } else {
                raw_amount
            };
            frame = frame.relative_direction(axis, event.relative_direction(axis));
            if matches!(source, AxisSource::Finger | AxisSource::Continuous) && amount == 0.0 {
                frame = frame.stop(axis);
            } else {
                frame = frame.value(axis, amount);
            }
            has_event = true;
        }
        if let Some(v120) = event.amount_v120(axis) {
            frame = frame.v120(axis, v120.round() as i32);
            has_event = true;
        }
    }
    if !has_event {
        return;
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
        let (lock, cvar) = &*self.status_refresh;
        if let Ok(mut ctrl) = lock.lock() {
            ctrl.stop = true;
        }
        cvar.notify_all();
        if let Ok(mut pid_guard) = self.pactl_pid.lock() {
            if let Some(pid) = pid_guard.take() {
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGTERM);
                }
            }
        }
        for pid in self.plugin_pids.drain(..) {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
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

#[cfg(test)]
mod scroll_tests {
    use super::FingerAxisFilter;

    #[test]
    fn finger_scroll_clamps_release_spike_but_preserves_smooth_flick() {
        let mut f = FingerAxisFilter::default();
        assert_eq!(f.filter(100, 5.0), Some(5.0));
        assert_eq!(f.filter(108, 6.0), Some(6.0));
        assert_eq!(f.filter(116, 5.0), Some(5.0));
        // Sudden 1-frame finger-lift centroid jump gets clamped
        let spike = f.filter(122, 48.0).unwrap();
        assert!(spike < 15.0, "release spike should be clamped: {spike}");
        // Opposite kickback on lift is suppressed
        assert_eq!(f.filter(126, -18.0), None);
        // Clean stop resets state
        assert_eq!(f.filter(130, 0.0), Some(0.0));

        // Smooth accelerating fast flick passes through untouched
        let mut flick = FingerAxisFilter::default();
        assert_eq!(flick.filter(200, 8.0), Some(8.0));
        assert_eq!(flick.filter(208, 16.0), Some(16.0));
        assert_eq!(flick.filter(216, 26.0), Some(26.0));
        assert_eq!(flick.filter(224, 38.0), Some(38.0));
    }
}
