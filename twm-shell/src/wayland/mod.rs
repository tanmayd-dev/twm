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
            AbsolutePositionEvent, ButtonState, Event, InputEvent,
            KeyboardKeyEvent, PointerButtonEvent, PointerMotionEvent,
        },
        libinput::LibinputInputBackend,
        renderer::{
            damage::OutputDamageTracker,
            gles::GlesRenderer,
            Color32F, ImportDma,
        },
        winit::{self, WinitEvent},
    },
    desktop::{
        layer_map_for_output, PopupManager,
    },
    input::{
        keyboard::XkbConfig,
        pointer::{
            ButtonEvent, CursorImageStatus, GrabStartData as PointerGrabStartData,
            MotionEvent, RelativeMotionEvent,
        },
        Seat, SeatState,
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            generic::Generic, ping, EventLoop, Interest, Mode as CalloopMode, PostAction,
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_protocols::xdg::shell::server::xdg_toplevel::{self, ResizeEdge},
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Client, Display, ListeningSocket, Resource,
        },
    },
    utils::{
        Logical, Physical, Point, Rectangle, Size, Transform, SERIAL_COUNTER,
    },
    wayland::{
        alpha_modifier::AlphaModifierState,
        compositor::{
            self, CompositorClientState, CompositorState,
        },
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufState},
        drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState},
        fifo::FifoManagerState,
        foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState},
        fractional_scale::FractionalScaleManagerState,
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        selection::{
            data_device::DataDeviceState,
            primary_selection::PrimarySelectionState,
            wlr_data_control::DataControlState,
        },
        session_lock::{
            LockSurface, SessionLockManagerState, SessionLocker,
        },
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer as WlrLayer,
                WlrLayerShellState,
            },
            xdg::{
                decoration::XdgDecorationState, SurfaceCachedState, ToplevelSurface,
                XdgShellState, XdgToplevelSurfaceData,
            },
        },
        shm::ShmState,
        single_pixel_buffer::SinglePixelBufferState,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
        xwayland_shell::XWaylandShellState,
    },
    xwayland::{
        X11Surface, X11Wm, XWayland, XWaylandClientData, XWaylandEvent,
    },
};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
};

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::{ShellState, WindowEntry};

pub mod cursor;
pub mod dbus_wire;
pub mod drm;
pub mod ext_image_copy_capture;
pub mod grabs;
pub mod headless_gpu;
pub mod protocols;
pub mod screencopy;

pub mod handlers;
pub mod input_routing;
pub mod mpris;
pub mod notifications_dbus;
pub mod output_mgmt;
pub mod polkit_dbus;
pub mod portal_dbus;
pub mod tray_dbus;
pub mod scene;
pub mod status;

use input_routing::*;
use scene::*;
use status::*;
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
    pub ext_capture_state: ext_image_copy_capture::ExtImageCopyCaptureState,
    pub pending_ext_captures: Vec<ext_image_copy_capture::PendingExtCapture>,
    pub viewporter_state: ViewporterState,
    pub presentation_state: PresentationState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub single_pixel_buffer_state: SinglePixelBufferState,
    pub xdg_activation_state: XdgActivationState,
    pub xdg_foreign_state: smithay::wayland::xdg_foreign::XdgForeignState,
    pub dnd_icon: Option<WlSurface>,
    pub pinch_scale: f64,
    pub pinch_fingers: u32,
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
    pub(super) active_key_repeat: Option<ActiveKeyRepeat>,
    pub needs_render: bool,
    pub nested_close_requested: bool,
    pub frame_seq: u64,
    pub started_at: Instant,
    no_damage_frame_deadline: Option<Instant>,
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
    swipe_gesture: Option<SwipeGestureState>,
    loop_handle: smithay::reexports::calloop::LoopHandle<'static, WaylandState>,
    gamepad_paths: HashSet<std::path::PathBuf>,
    gamepad_companion_paths: HashSet<std::path::PathBuf>,
    gamepad_uniqs: HashMap<std::path::PathBuf, String>,
    last_gamepad_tick: Instant,
    last_osk_nav_tick: Instant,
    last_gamepad_scan: Instant,
    last_input_dir_mtime: Option<std::time::SystemTime>,
    #[allow(dead_code)]
    pub(crate) key_dispatch:
        fn(&mut ShellState, &Arc<ObserverHub>, &str, crate::input::KeyModifiers) -> bool,
    pub(crate) ui_click_dispatch: fn(&mut WaylandState, f64, f64, u32) -> bool,
    pub(crate) ui_hover_dispatch: fn(&mut WaylandState, f64, f64),
    pub(super) pending_clipboard_read: Option<PendingClipboardRead>,
}

#[derive(Debug, Clone)]
pub(super) struct PendingClipboardRead {
    pub seat: Seat<WaylandState>,
    pub mime: String,
    pub is_image: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveKeyRepeat {
    pub(super) name: String,
    pub(super) modifiers: crate::input::KeyModifiers,
    pub(super) raw_code: u32,
    pub(super) next_fire: Instant,
    pub(super) interval: Duration,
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
        let natural_scroll = crate::config::NATURAL_SCROLL;
        let tap_to_click = crate::config::TAP_TO_CLICK;
        let accel_profile = crate::config::ACCEL_PROFILE;
        let pointer_speed = crate::config::POINTER_SPEED;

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
                self.record_user_activity();
                forward_pointer_axis::<LibinputInputBackend>(self, event);
            }
            InputEvent::GestureSwipeBegin { event } => {
                self.record_user_activity();
                handle_gesture_swipe_begin::<LibinputInputBackend>(self, event);
            }
            InputEvent::GestureSwipeUpdate { event } => {
                self.record_user_activity();
                handle_gesture_swipe_update::<LibinputInputBackend>(self, event);
            }
            InputEvent::GestureSwipeEnd { event } => {
                self.record_user_activity();
                handle_gesture_swipe_end::<LibinputInputBackend>(self, event);
            }
            InputEvent::GesturePinchBegin { event } => {
                self.record_user_activity();
                forward_gesture_pinch_begin::<LibinputInputBackend>(self, event);
            }
            InputEvent::GesturePinchUpdate { event } => {
                self.record_user_activity();
                forward_gesture_pinch_update::<LibinputInputBackend>(self, event);
            }
            InputEvent::GesturePinchEnd { event } => {
                self.record_user_activity();
                forward_gesture_pinch_end::<LibinputInputBackend>(self, event);
            }
            InputEvent::GestureHoldBegin { event } => {
                self.record_user_activity();
                forward_gesture_hold_begin::<LibinputInputBackend>(self, event);
            }
            InputEvent::GestureHoldEnd { event } => {
                self.record_user_activity();
                forward_gesture_hold_end::<LibinputInputBackend>(self, event);
            }
            _ => {}
        }
    }

    fn sync_gamepad_devices_if_needed(&mut self) {
        if self.last_gamepad_scan.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_gamepad_scan = Instant::now();
        let mtime = std::fs::metadata("/dev/input")
            .and_then(|m| m.modified())
            .ok();
        if mtime.is_some() && mtime == self.last_input_dir_mtime {
            return;
        }
        self.sync_gamepad_devices();
    }

    fn sync_gamepad_devices(&mut self) {
        self.last_input_dir_mtime = std::fs::metadata("/dev/input")
            .and_then(|m| m.modified())
            .ok();
        let paths = crate::input::list_event_device_paths();

        // Pass 1: discover primary gamepad/joystick nodes and record their `uniq` IDs.
        for path in &paths {
            if self.gamepad_paths.contains(path) || self.gamepad_companion_paths.contains(path) {
                continue;
            }
            let Some(gamepad) = crate::input::EvdevGamepad::open_if_gamepad(path) else {
                continue;
            };
            info!(
                "Opened gamepad device: {} ({})",
                gamepad.name,
                gamepad.path.display()
            );
            let dev_path = gamepad.path.clone();
            let dev_uniq = gamepad.uniq.clone();
            let handle = self.loop_handle.clone();
            let res = handle.insert_source(
                Generic::new(gamepad, Interest::READ, CalloopMode::Level),
                move |_, gp_wrapper, state: &mut WaylandState| {
                    let gp = unsafe { gp_wrapper.get_mut() };
                    match gp.read_events() {
                        Ok(events) => {
                            for (name, value) in events {
                                state.handle_gamepad_input(name, value);
                            }
                            Ok(PostAction::Continue)
                        }
                        Err(err) => {
                            info!(
                                "Gamepad disconnected: {} ({err})",
                                gp.path.display()
                            );
                            state.gamepad_paths.remove(&gp.path);
                            state.gamepad_uniqs.remove(&gp.path);
                            if let Ok(mut shell) = state.shell_state.lock() {
                                shell.gamepad.connected_controllers =
                                    state.gamepad_paths.len();
                                crate::input::gamepad::sync_gamepad_bar_widget(&mut shell);
                            }
                            state.needs_render = true;
                            Ok(PostAction::Remove)
                        }
                    }
                },
            );
            match res {
                Ok(_) => {
                    if let Some(uniq) = dev_uniq {
                        self.gamepad_uniqs.insert(dev_path.clone(), uniq);
                    }
                    self.gamepad_paths.insert(dev_path);
                    if let Ok(mut shell) = self.shell_state.lock() {
                        shell.gamepad.connected_controllers = self.gamepad_paths.len();
                        crate::input::gamepad::sync_gamepad_bar_widget(&mut shell);
                    }
                    self.needs_render = true;
                }
                Err(err) => {
                    error!("Failed to register gamepad event source: {err}");
                }
            }
        }

        // Pass 2: discover companion consumer-control nodes sharing a primary gamepad's `uniq`
        // (Bluetooth HID clones emit the PS/Home button as KEY_HOMEPAGE on this split node).
        let active_uniqs: HashSet<String> = self.gamepad_uniqs.values().cloned().collect();
        if active_uniqs.is_empty() {
            return;
        }
        for path in &paths {
            if self.gamepad_paths.contains(path) || self.gamepad_companion_paths.contains(path) {
                continue;
            }
            let Some(companion) =
                crate::input::EvdevGamepad::open_if_gamepad_companion(path, &active_uniqs)
            else {
                continue;
            };
            info!(
                "Opened gamepad companion device: {} ({})",
                companion.name,
                companion.path.display()
            );
            let dev_path = companion.path.clone();
            let handle = self.loop_handle.clone();
            let res = handle.insert_source(
                Generic::new(companion, Interest::READ, CalloopMode::Level),
                move |_, gp_wrapper, state: &mut WaylandState| {
                    let gp = unsafe { gp_wrapper.get_mut() };
                    match gp.read_events() {
                        Ok(events) => {
                            let still_paired = gp
                                .uniq
                                .as_ref()
                                .is_some_and(|u| state.gamepad_uniqs.values().any(|v| v == u));
                            if still_paired {
                                for (name, value) in events {
                                    state.handle_gamepad_input(name, value);
                                }
                            }
                            Ok(PostAction::Continue)
                        }
                        Err(err) => {
                            info!(
                                "Gamepad companion disconnected: {} ({err})",
                                gp.path.display()
                            );
                            state.gamepad_companion_paths.remove(&gp.path);
                            Ok(PostAction::Remove)
                        }
                    }
                },
            );
            match res {
                Ok(_) => {
                    self.gamepad_companion_paths.insert(dev_path);
                }
                Err(err) => {
                    error!("Failed to register gamepad companion event source: {err}");
                }
            }
        }
    }

    fn handle_gamepad_input(&mut self, name: &str, value: f64) {
        let is_meaningful_activity = !matches!(
            name,
            "ABS_X" | "ABS_Y" | "ABS_RX" | "ABS_RY" | "ABS_Z" | "ABS_RZ"
        ) || value.abs() > 0.15;
        if is_meaningful_activity {
            self.record_user_activity();
        }
        let time_msec = self.started_at.elapsed().as_millis() as u32;

        let (entered_wm, in_wm, forward_button, forward_enter, forward_arrows, osk_evdev_tap, move_pointer) =
            if let Ok(mut shell) = self.shell_state.lock() {
                let prev_mode = shell.gamepad_mode.clone();
                let prev_radial = shell.radial_menu.visible;
                let prev_osk = shell.osk.visible;
                let prev_spotlight = shell.spotlight.visible;
                let osk_key_before = if prev_osk && !prev_spotlight {
                    shell.osk.current_key().map(str::to_string)
                } else {
                    None
                };

                if let Err(err) =
                    crate::input::process_gamepad_event(&mut shell, &self.observer, name, value)
                {
                    log::warn!("Gamepad event error ({name}): {err}");
                    return;
                }

                let entered_wm = prev_mode != "wm" && shell.gamepad_mode == "wm";
                if entered_wm {
                    shell.gamepad.cursor = [self.pointer_location.x, self.pointer_location.y];
                }

                let in_wm = shell.gamepad_mode == "wm";
                let is_south = matches!(name, "BTN_SOUTH" | "A" | "CROSS" | "BTN_A");
                let is_east = matches!(name, "BTN_EAST" | "B" | "CIRCLE" | "BTN_B");

                let forward_button = if in_wm && !prev_radial && !prev_osk {
                    match name {
                        "BTN_SOUTH" | "A" | "CROSS" | "BTN_A" => Some(0x110u32),
                        "BTN_NORTH" | "SQUARE" | "BTN_X" | "X" => Some(0x111u32),
                        "BTN_WEST" | "TRIANGLE" | "BTN_Y" | "Y" => Some(0x112u32),
                        _ => None,
                    }
                } else {
                    None
                };

                let forward_enter = in_wm && is_east && !prev_radial && !prev_osk && !prev_spotlight;
                let mut forward_arrows: Vec<(u32, smithay::backend::input::KeyState)> = Vec::new();
                if in_wm && !prev_radial && !prev_osk && !prev_spotlight {
                    let btn_state = if value > 0.5 {
                        smithay::backend::input::KeyState::Pressed
                    } else {
                        smithay::backend::input::KeyState::Released
                    };
                    match name {
                        "BTN_DPAD_UP" | "DPAD_UP" | "UP" => forward_arrows.push((103, btn_state)),
                        "BTN_DPAD_LEFT" | "DPAD_LEFT" | "LEFT" => {
                            forward_arrows.push((105, btn_state))
                        }
                        "BTN_DPAD_RIGHT" | "DPAD_RIGHT" | "RIGHT" => {
                            forward_arrows.push((106, btn_state))
                        }
                        "BTN_DPAD_DOWN" | "DPAD_DOWN" | "DOWN" => {
                            forward_arrows.push((108, btn_state))
                        }
                        "ABS_HAT0X" | "HAT0X" => {
                            let next_key = if value > 0.5 {
                                Some(106)
                            } else if value < -0.5 {
                                Some(105)
                            } else {
                                None
                            };
                            if next_key != shell.gamepad.hat_x_key {
                                if let Some(prev) = shell.gamepad.hat_x_key {
                                    forward_arrows.push((
                                        prev,
                                        smithay::backend::input::KeyState::Released,
                                    ));
                                }
                                if let Some(next) = next_key {
                                    forward_arrows.push((
                                        next,
                                        smithay::backend::input::KeyState::Pressed,
                                    ));
                                }
                                shell.gamepad.hat_x_key = next_key;
                            }
                        }
                        "ABS_HAT0Y" | "HAT0Y" => {
                            let next_key = if value > 0.5 {
                                Some(108)
                            } else if value < -0.5 {
                                Some(103)
                            } else {
                                None
                            };
                            if next_key != shell.gamepad.hat_y_key {
                                if let Some(prev) = shell.gamepad.hat_y_key {
                                    forward_arrows.push((
                                        prev,
                                        smithay::backend::input::KeyState::Released,
                                    ));
                                }
                                if let Some(next) = next_key {
                                    forward_arrows.push((
                                        next,
                                        smithay::backend::input::KeyState::Pressed,
                                    ));
                                }
                                shell.gamepad.hat_y_key = next_key;
                            }
                        }
                        _ => {}
                    }
                } else if !in_wm {
                    shell.gamepad.hat_x_key = None;
                    shell.gamepad.hat_y_key = None;
                }
                let osk_evdev_tap = if in_wm && prev_osk && is_south && value > 0.5 {
                    osk_key_before
                        .as_deref()
                        .and_then(crate::ui::osk::osk_key_to_evdev)
                } else {
                    None
                };

                let bounds = self.total_output_bounds();
                let max_x = (bounds.w - 1).max(1) as f64;
                let max_y = (bounds.h - 1).max(1) as f64;

                if in_wm && shell.radial_menu.visible {
                    let pad = (shell.radial_menu.radius as i32).max(60) + 16;
                    shell.radial_menu.center[0] =
                        shell.radial_menu.center[0].clamp(pad, (bounds.w - pad).max(pad));
                    shell.radial_menu.center[1] =
                        shell.radial_menu.center[1].clamp(pad, (bounds.h - pad).max(pad));
                }

                let move_pointer = false;
                if move_pointer {
                    shell.gamepad.cursor[0] = shell.gamepad.cursor[0].clamp(0.0, max_x);
                    shell.gamepad.cursor[1] = shell.gamepad.cursor[1].clamp(0.0, max_y);
                }

                (
                    entered_wm,
                    in_wm,
                    forward_button,
                    forward_enter,
                    forward_arrows,
                    osk_evdev_tap,
                    move_pointer,
                )
            } else {
                return;
            };

        if entered_wm {
            self.needs_render = true;
            return;
        }

        if !in_wm {
            return;
        }

        if move_pointer {
            if let Ok(shell) = self.shell_state.lock() {
                self.pointer_location = (shell.gamepad.cursor[0], shell.gamepad.cursor[1]).into();
            }
            self.route_pointer(time_msec);
        }

        if let Some(btn_code) = forward_button {
            let btn_state = if value > 0.5 {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            };
            self.handle_pointer_button(btn_code, btn_state, time_msec);
        }

        if forward_enter {
            let key_state = if value > 0.5 {
                smithay::backend::input::KeyState::Pressed
            } else {
                smithay::backend::input::KeyState::Released
            };
            self.send_synthetic_key(28, key_state, time_msec);
        }

        for (evdev_code, key_state) in forward_arrows {
            self.send_synthetic_key(evdev_code, key_state, time_msec);
        }

        if let Some(evdev_code) = osk_evdev_tap {
            self.send_synthetic_key_tap(evdev_code, time_msec);
        }

        self.needs_render = true;
    }

    fn send_synthetic_key(
        &mut self,
        evdev_code: u32,
        key_state: smithay::backend::input::KeyState,
        time_msec: u32,
    ) {
        self.sync_seat_focus();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let keycode = smithay::backend::input::Keycode::new(evdev_code + 8);
        keyboard.input::<(), _>(
            self,
            keycode,
            key_state,
            SERIAL_COUNTER.next_serial(),
            time_msec,
            |_, _, _| smithay::input::keyboard::FilterResult::Forward,
        );
    }

    fn send_synthetic_key_tap(&mut self, evdev_code: u32, time_msec: u32) {
        self.send_synthetic_key(
            evdev_code,
            smithay::backend::input::KeyState::Pressed,
            time_msec,
        );
        self.send_synthetic_key(
            evdev_code,
            smithay::backend::input::KeyState::Released,
            time_msec.saturating_add(1),
        );
    }

    fn has_active_gamepad_stick(&self) -> bool {
        self.shell_state
            .lock()
            .map(|s| {
                s.gamepad_mode == "wm"
                    && (crate::input::gamepad::is_stick_active(&s.gamepad)
                        || (s.osk.visible && s.gamepad.right_stick[0].abs() > 0.15))
            })
            .unwrap_or(false)
    }

    fn tick_gamepad_sticks(&mut self) {
        if self.last_gamepad_tick.elapsed() < Duration::from_millis(16) {
            return;
        }
        self.last_gamepad_tick = Instant::now();

        let can_nav_osk = self.last_osk_nav_tick.elapsed() >= Duration::from_millis(180);
        let mut osk_navigated = false;

        let (cursor_delta, scroll_delta, new_cursor, radial_or_osk_dirty) =
            if let Ok(mut shell) = self.shell_state.lock() {
                if shell.gamepad_mode != "wm" {
                    return;
                }
                let radial_open = shell.radial_menu.visible;
                let osk_open = shell.osk.visible;

                let delta = if radial_open {
                    [0.0, 0.0]
                } else {
                    crate::input::gamepad::stick_cursor_delta(shell.gamepad.left_stick)
                };
                let scroll = if osk_open {
                    0.0
                } else {
                    crate::input::gamepad::stick_scroll_delta(shell.gamepad.right_stick[1])
                };

                if osk_open && can_nav_osk {
                    let rx = shell.gamepad.right_stick[0];
                    let ry = shell.gamepad.right_stick[1];
                    let d_col = if rx > 0.45 { 1 } else if rx < -0.45 { -1 } else { 0 };
                    let d_row = if ry > 0.45 { 1 } else if ry < -0.45 { -1 } else { 0 };
                    if d_row != 0 || d_col != 0 {
                        shell.osk.navigate(d_row, d_col);
                        osk_navigated = true;
                    }
                }

                if delta[0] == 0.0 && delta[1] == 0.0 && scroll == 0.0 && !osk_navigated {
                    return;
                }

                let bounds = self.total_output_bounds();
                let max_x = (bounds.w - 1).max(1) as f64;
                let max_y = (bounds.h - 1).max(1) as f64;
                if delta[0] != 0.0 || delta[1] != 0.0 {
                    shell.gamepad.cursor[0] = (self.pointer_location.x + delta[0]).clamp(0.0, max_x);
                    shell.gamepad.cursor[1] = (self.pointer_location.y + delta[1]).clamp(0.0, max_y);
                }
                if scroll != 0.0 {
                    shell.gamepad.scroll += scroll;
                }
                (delta, scroll, shell.gamepad.cursor, osk_navigated)
            } else {
                return;
            };

        if osk_navigated {
            self.last_osk_nav_tick = Instant::now();
        }
        if radial_or_osk_dirty {
            self.needs_render = true;
        }

        let time_msec = self.started_at.elapsed().as_millis() as u32;
        if cursor_delta[0] != 0.0 || cursor_delta[1] != 0.0 {
            self.pointer_location = (new_cursor[0], new_cursor[1]).into();
            self.route_pointer(time_msec);
            self.needs_render = true;
        }

        if scroll_delta != 0.0 {
            self.route_pointer_focus_only();
            if let Some(pointer) = self.seat.get_pointer() {
                let v120 = (scroll_delta * 12.0).round() as i32;
                let v120 = if v120 == 0 {
                    scroll_delta.signum() as i32 * 12
                } else {
                    v120
                };
                let frame = smithay::input::pointer::AxisFrame::new(time_msec)
                    .source(smithay::backend::input::AxisSource::Wheel)
                    .value(smithay::backend::input::Axis::Vertical, scroll_delta)
                    .v120(smithay::backend::input::Axis::Vertical, v120);
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            self.needs_render = true;
        }
    }

    fn handle_pointer_button(&mut self, button_code: u32, button_state: ButtonState, time: u32) {
        self.record_user_activity();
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
            let handled = (self.ui_click_dispatch)(
                self,
                self.pointer_location.x,
                self.pointer_location.y,
                button_code,
            );
            if handled {
                self.sync_seat_focus();
                return;
            }
        } else if button_state == ButtonState::Released {
            let shot_active = if let Ok(mut shell) = self.shell_state.lock() {
                if shell.screenshot.active {
                    if shell.screenshot.mode == Some(crate::ui::screenshot::ScreenshotMode::Region)
                        && shell.screenshot.dragging
                    {
                        let _ = shell.screenshot.confirm_current();
                        self.needs_render = true;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if shot_active {
                return;
            }
            if let Ok(mut shell) = self.shell_state.lock() {
                if shell.volume_popup.dragging_slider || shell.volume_popup.dragging_app_id.is_some() {
                    shell.volume_popup.dragging_slider = false;
                    shell.volume_popup.dragging_app_id = None;
                    crate::signal_status_refresh(&shell.status_refresh);
                }
                if shell.brightness_popup.dragging_slider {
                    shell.brightness_popup.dragging_slider = false;
                    crate::signal_status_refresh(&shell.status_refresh);
                }
                if shell.night_light.dragging_slider {
                    shell.night_light.dragging_slider = false;
                    crate::signal_status_refresh(&shell.status_refresh);
                }
                if shell.scratch_board.drawing {
                    shell.scratch_board.pointer_up();
                    self.needs_render = true;
                }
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

    pub(super) fn record_user_activity(&mut self) {
        self.no_damage_frame_deadline = None;
        self.idle_notifier_state.notify_activity(&self.seat);
        if self.physical.is_none() {
            return;
        }
        let now_ms = crate::power::idle::monotonic_now_ms();
        let actions = if let Ok(mut s) = self.shell_state.lock() {
            let act = s.idle.record_activity(now_ms);
            if act.undim || act.dpms_on {
                if let Some(prev) = s.idle.saved_brightness.take() {
                    s.brightness_popup.set_brightness(prev);
                }
            }
            act
        } else {
            crate::power::idle::IdleActions::default()
        };
        if actions.dpms_on {
            if let Some(drm) = self.physical.as_mut() {
                drm.set_dpms(true);
            }
            self.needs_render = true;
        }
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
            .map(|shell| {
                (
                    shell.focused_id,
                    shell.spotlight.visible
                        || shell.sysmenu.visible
                        || shell.wordle.focused
                        || shell.type_sprint.focused
                        || shell.scratch_board.focused,
                )
            })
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

        let target_surface = if overlay_visible || focused_id == 0 {
            None
        } else {
            self.window_wl_surface(focused_id)
        };
        let focus_matches = self
            .seat
            .get_keyboard()
            .is_some_and(|kbd| kbd.current_focus().as_ref() == target_surface.as_ref());
        if focused_id == self.last_seat_focused_id
            && overlay_visible == self.last_spotlight_visible
            && focus_matches
        {
            return;
        }
        self.last_seat_focused_id = focused_id;
        self.last_spotlight_visible = overlay_visible;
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
        self.record_user_activity();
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
            if shell.screenshot.active {
                let wins = shell.windows.clone();
                shell.screenshot.update_pointer(x as i32, y as i32, &wins);
                self.needs_render = true;
                return;
            }
            if shell.volume_popup.visible && shell.volume_popup.dragging_slider {
                let pct = shell.volume_popup.slider_pct_at_x(x);
                if pct != shell.volume_popup.volume_pct {
                    shell.volume_popup.set_volume(pct);
                    crate::signal_status_refresh(&shell.status_refresh);
                    self.needs_render = true;
                }
            }
            if shell.volume_popup.visible {
                if let Some(app_id) = shell.volume_popup.dragging_app_id {
                    if let Some(pct) = shell.volume_popup.app_slider_pct_at_x(app_id, x) {
                        shell.volume_popup.set_app_volume(app_id, pct);
                        self.needs_render = true;
                    }
                }
            }
            if shell.brightness_popup.visible && shell.brightness_popup.dragging_slider {
                let pct = shell.brightness_popup.slider_pct_at_x(x);
                if pct != shell.brightness_popup.brightness_pct {
                    shell.brightness_popup.set_brightness(pct);
                    crate::signal_status_refresh(&shell.status_refresh);
                    self.needs_render = true;
                }
            }
            if shell.night_light.visible && shell.night_light.dragging_slider {
                let k = shell.night_light.kelvin_at_x(x);
                if k != shell.night_light.kelvin || !shell.night_light.enabled {
                    shell.night_light.set_kelvin(k);
                    crate::signal_status_refresh(&shell.status_refresh);
                    self.needs_render = true;
                }
            }
            if shell.scratch_board.drawing && shell.scratch_board.pointer_move(x, y) {
                self.needs_render = true;
            }
            if shell.sysmon.visible && shell.sysmon.update_hover(x, y) {
                self.needs_render = true;
            }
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
                && y < crate::config::BAR_HEIGHT as f64
            {
                let bh = crate::config::BAR_HEIGHT as i32;
                if shell.bar.is_close_button_hit(x, y) {
                    crate::ui::HoverTarget::BarClose
                } else if let Some(tag_idx) = shell
                    .bar
                    .visible_tag_indicators(shell.active_tags, &shell.windows)
                    .iter()
                    .enumerate()
                    .find_map(|(idx, ind)| {
                        let [tx, ty, tw, th] = crate::ui::bar::tag_pill_rect(bh, idx);
                        if x >= tx as f64
                            && x < (tx + tw) as f64
                            && y >= ty as f64
                            && y < (ty + th) as f64
                        {
                            Some(ind.tag - 1)
                        } else {
                            None
                        }
                    })
                {
                    crate::ui::HoverTarget::BarTag(tag_idx)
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
                    if let Some(idx) = shell.dock.hit_test_tray(x, y, shell.bar.tray_items.len()) {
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
        let old_focus = self
            .shell_state
            .lock()
            .ok()
            .map(|shell| shell.focused_id)
            .unwrap_or(0);
        if crate::config::FOCUS_FOLLOWS_MOUSE {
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

    fn handle_ui_click(&mut self, x: f64, y: f64, button_code: u32) -> bool {
        // Allow active overlay layer-shell surfaces to receive clicks even when menus are open.
        let has_overlay_layer = {
            let map = layer_map_for_output(&self.output);
            let found = map.layers_on(WlrLayer::Overlay).next().is_some();
            found
        };
        if has_overlay_layer {
            return false;
        }
        let (output_width, output_height) = self
            .output
            .current_mode()
            .map(|mode| (mode.size.w, mode.size.h))
            .unwrap_or((1920, 1080));
        let mut launch = None;
        let mut handled = false;
        let mut refresh_wifi = false;
        let mut refresh_bt = false;
        let bh = crate::config::BAR_HEIGHT as i32;
        let now = Instant::now();
        if let Ok(mut shell) = self.shell_state.lock() {
            if shell.screenshot.active {
                if button_code == 0x111 {
                    // Right-click cancels frozen screenshot overlay.
                    shell.screenshot.cancel();
                    shell.notifications.push(
                        "twm Screenshot".into(),
                        0,
                        "Screenshot Cancelled".into(),
                        String::new(),
                        crate::ui::notifications::NotificationUrgency::Low,
                        1800,
                        now,
                    );
                } else if button_code == 0x110 {
                    match shell.screenshot.mode {
                        Some(crate::ui::screenshot::ScreenshotMode::Region) => {
                            shell.screenshot.begin_drag(x as i32, y as i32);
                        }
                        Some(crate::ui::screenshot::ScreenshotMode::Window) => {
                            let wins = shell.windows.clone();
                            shell.screenshot.update_pointer(x as i32, y as i32, &wins);
                            let _ = shell.screenshot.confirm_current();
                        }
                        _ => {}
                    }
                }
                self.needs_render = true;
                return true;
            }
            shell.output_size = [output_width, output_height];
            let scale = shell.anim_scale();
            // Snapshot popup visibility before outside-click auto-hide so clicking
            // an open popup's own bar button toggles it closed instead of re-opening.
            let was_volume_open = shell.volume_popup.visible;
            let was_brightness_open = shell.brightness_popup.visible;
            let was_battery_open = shell.battery_popup.visible;
            let was_clock_open = shell.clock_popup.visible;
            let was_nightlight_open = shell.night_light.visible;
            let was_wifi_open = shell.network_popup.visible;
            let was_bt_open = shell.bt_popup.visible;
            let was_sysmon_open = shell.sysmon.visible;
            if let Some(notif_id) = shell.notifications.item_at(x, y) {
                shell.notifications.close(notif_id);
                self.needs_render = true;
                return true;
            }
            if shell.volume_popup.visible {
                if let Some(hit) = shell.volume_popup.hit_test(x, y) {
                    use crate::ui::volume::VolumeHit;
                    match hit {
                        VolumeHit::Slider(pct) => {
                            shell.volume_popup.dragging_slider = true;
                            shell.volume_popup.set_volume(pct);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        VolumeHit::VolDown => {
                            shell.volume_popup.step_volume(-5);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        VolumeHit::VolUp => {
                            shell.volume_popup.step_volume(5);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        VolumeHit::MuteToggle => {
                            shell.volume_popup.toggle_mute();
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        VolumeHit::MicMuteToggle => {
                            shell.volume_popup.toggle_mic_mute();
                        }
                        VolumeHit::SelectSink(idx) => {
                            shell.volume_popup.select_sink(idx);
                            let ow = shell.output_size[0];
                            shell.volume_popup.reposition(ow, crate::config::BAR_HEIGHT as i32);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        VolumeHit::AppSlider(id, pct) => {
                            shell.volume_popup.dragging_app_id = Some(id);
                            shell.volume_popup.set_app_volume(id, pct);
                        }
                        VolumeHit::AppMute(id) => {
                            shell.volume_popup.toggle_app_mute(id);
                        }
                        VolumeHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.volume_popup.hide();
                    self.needs_render = true;
                }
            }
            if shell.brightness_popup.visible {
                if let Some(hit) = shell.brightness_popup.hit_test(x, y) {
                    use crate::ui::bar_popups::BrightnessHit;
                    match hit {
                        BrightnessHit::Slider(pct) => {
                            shell.brightness_popup.dragging_slider = true;
                            shell.brightness_popup.set_brightness(pct);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        BrightnessHit::Preset(pct) => {
                            shell.brightness_popup.set_brightness(pct);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        BrightnessHit::StepDown => {
                            shell.brightness_popup.step_brightness(-5);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        BrightnessHit::StepUp => {
                            shell.brightness_popup.step_brightness(5);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        BrightnessHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.brightness_popup.hide();
                    self.needs_render = true;
                }
            }
            if shell.night_light.visible {
                if let Some(hit) = shell.night_light.hit_test(x, y) {
                    use crate::ui::night_light::NightLightHit;
                    match hit {
                        NightLightHit::Toggle => {
                            shell.night_light.toggle();
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        NightLightHit::Slider(k) => {
                            shell.night_light.dragging_slider = true;
                            shell.night_light.set_kelvin(k);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        NightLightHit::StepDown => {
                            shell.night_light.step_kelvin(-250);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        NightLightHit::StepUp => {
                            shell.night_light.step_kelvin(250);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        NightLightHit::Preset(k) => {
                            shell.night_light.set_kelvin(k);
                            crate::signal_status_refresh(&shell.status_refresh);
                        }
                        NightLightHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.night_light.hide_popup();
                    self.needs_render = true;
                }
            }
            if shell.network_popup.visible {
                if let Some(hit) = shell.network_popup.hit_test(x, y) {
                    use crate::ui::net_bt::NetworkHit;
                    match hit {
                        NetworkHit::ToggleRadio => shell.network_popup.toggle_wifi(),
                        NetworkHit::Rescan => {
                            shell.network_popup.request_rescan();
                            refresh_wifi = true;
                        }
                        NetworkHit::Connect(idx) => shell.network_popup.connect_selected(idx),
                        NetworkHit::Panel => {}
                    }
                    self.needs_render = true;
                    drop(shell);
                    if refresh_wifi {
                        crate::ui::net_bt::spawn_wifi_refresh(
                            std::sync::Arc::clone(&self.shell_state),
                            output_width,
                            bh,
                        );
                    }
                    return true;
                } else {
                    shell.network_popup.hide();
                    self.needs_render = true;
                }
            }
            if shell.bt_popup.visible {
                if let Some(hit) = shell.bt_popup.hit_test(x, y) {
                    use crate::ui::net_bt::BtHit;
                    match hit {
                        BtHit::TogglePower => shell.bt_popup.toggle_power(),
                        BtHit::ToggleDevice(idx) => shell.bt_popup.toggle_device(idx),
                        BtHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.bt_popup.hide();
                    self.needs_render = true;
                }
            }
            if shell.sysmon.visible {
                if let Some(hit) = shell.sysmon.hit_test(x, y) {
                    use crate::ui::sysmon::{SysMonHit, SysMonSort};
                    match hit {
                        SysMonHit::SortCpu => shell.sysmon.set_sort(SysMonSort::Cpu),
                        SysMonHit::SortMem => shell.sysmon.set_sort(SysMonSort::Mem),
                        SysMonHit::ProcessRow(_) | SysMonHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.sysmon.hide();
                    self.needs_render = true;
                }
            }
            if shell.battery_popup.visible {
                if let Some(hit) = shell.battery_popup.hit_test(x, y) {
                    use crate::ui::bar_popups::BatteryHit;
                    match hit {
                        BatteryHit::Profile(idx) => {
                            if let Some(mode) = shell.battery_popup.select_profile(idx) {
                                shell.power_mode = mode;
                            }
                        }
                        BatteryHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.battery_popup.hide();
                    self.needs_render = true;
                }
            }
            if shell.clock_popup.visible {
                if let Some(hit) = shell.clock_popup.hit_test(x, y) {
                    use crate::ui::bar_popups::ClockHit;
                    match hit {
                        ClockHit::PrevMonth => shell.clock_popup.step_month(-1),
                        ClockHit::NextMonth => shell.clock_popup.step_month(1),
                        ClockHit::Today => shell.clock_popup.reset_today(),
                        ClockHit::Panel => {}
                    }
                    self.needs_render = true;
                    return true;
                } else {
                    shell.clock_popup.hide();
                    self.needs_render = true;
                }
            }
            if shell.sysmenu.visible {
                if let Some(idx) = shell.sysmenu.item_at(x, y) {
                    shell.sysmenu.selected_index = idx;
                    if crate::input::keyboard::activate_sysmenu_index(
                        &mut shell,
                        &self.observer,
                        idx,
                    ) {
                        crate::wm::recompute_current_layout(&mut shell);
                    }
                } else {
                    shell.sysmenu.hide();
                }
                self.needs_render = true;
                return true;
            }
            if shell.file_picker.visible {
                use crate::ui::file_picker::{FilePickerHit, PickerFocus};
                match shell.file_picker.hit_test(x, y) {
                    Some(FilePickerHit::Breadcrumb(path)) => shell.file_picker.navigate_to(&path),
                    Some(FilePickerHit::NewFolderBtn) => shell.file_picker.start_new_folder(),
                    Some(FilePickerHit::UpBtn) => shell.file_picker.navigate_up(),
                    Some(FilePickerHit::HomeBtn) => shell.file_picker.jump_home(),
                    Some(FilePickerHit::HiddenBtn) => shell.file_picker.toggle_hidden(),
                    Some(FilePickerHit::FilterBar) => shell.file_picker.focus = PickerFocus::List,
                    Some(FilePickerHit::FilenameBar) => {
                        shell.file_picker.focus = PickerFocus::Filename;
                    }
                    Some(FilePickerHit::NewFolderBar) => {
                        shell.file_picker.focus = PickerFocus::NewFolder;
                    }
                    Some(FilePickerHit::CreateFolderBtn) => {
                        shell.file_picker.create_new_folder();
                    }
                    Some(FilePickerHit::CancelNewFolderBtn) => {
                        shell.file_picker.cancel_new_folder();
                    }
                    Some(FilePickerHit::Row(idx)) => {
                        if shell.file_picker.selected_index == idx
                            && (!shell.file_picker.save_mode
                                || shell.file_picker.focus == PickerFocus::List)
                        {
                            shell.file_picker.confirm();
                        } else {
                            shell.file_picker.selected_index = idx;
                            if shell.file_picker.save_mode {
                                shell.file_picker.focus = PickerFocus::List;
                                if let Some(entry) =
                                    shell.file_picker.filtered_entries().get(idx).cloned()
                                {
                                    if !entry.is_dir {
                                        shell.file_picker.filename = entry.name.clone();
                                    }
                                }
                            }
                        }
                    }
                    Some(FilePickerHit::CancelBtn) | None => shell.file_picker.cancel(),
                    Some(FilePickerHit::ConfirmBtn) => shell.file_picker.confirm_primary_action(),
                    Some(FilePickerHit::Inside) => {}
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
                && y < crate::config::BAR_HEIGHT as f64
            {
                let bh = crate::config::BAR_HEIGHT as i32;
                if shell.bar.is_close_button_hit(x, y) {
                    shell
                        .ui_anim
                        .trigger_press(crate::ui::HoverTarget::BarClose, now, scale);
                    if shell.focused_id != 0 {
                        let focused_id = shell.focused_id;
                        shell.pending_closes.push(focused_id);
                    }
                    handled = true;
                } else if let Some(tag_index) = shell
                    .bar
                    .visible_tag_indicators(shell.active_tags, &shell.windows)
                    .iter()
                    .enumerate()
                    .find_map(|(idx, ind)| {
                        let [tx, ty, tw, th] = crate::ui::bar::tag_pill_rect(bh, idx);
                        if x >= tx as f64
                            && x < (tx + tw) as f64
                            && y >= ty as f64
                            && y < (ty + th) as f64
                        {
                            Some(ind.tag - 1)
                        } else {
                            None
                        }
                    })
                {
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
                } else {
                    let [lx, _, lw, _] = crate::ui::bar::layout_pill_rect(bh);
                    let in_layout_pill = x >= lx as f64 && x < (lx + lw) as f64;
                    if in_layout_pill {
                        shell
                            .ui_anim
                            .trigger_press(crate::ui::HoverTarget::BarLayout, now, scale);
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
                                match launch.as_deref() {
                                    Some("twm:volume") => {
                                        launch = None;
                                        shell.hide_bar_popups();
                                        if !was_volume_open {
                                            shell.volume_popup.toggle(output_width, bh);
                                        }
                                    }
                                    Some("twm:brightness") => {
                                        launch = None;
                                    shell.hide_bar_popups();
                                    if !was_brightness_open {
                                        shell.brightness_popup.toggle(output_width, bh);
                                    }
                                }
                                Some("twm:battery") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    if !was_battery_open {
                                        let pct = shell.battery.percent;
                                        let chg = shell.battery.state == crate::ui::battery::BatteryChargeState::Charging;
                                        shell.battery_popup.toggle(output_width, bh, pct, chg);
                                    }
                                }
                                Some("twm:clock") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    if !was_clock_open {
                                        shell.clock_popup.toggle(output_width, bh);
                                    }
                                }
                                Some("twm:nightlight") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    if !was_nightlight_open {
                                        shell.night_light.toggle_popup(output_width, bh);
                                    }
                                }
                                Some("twm:keepawake") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    let now_ms = crate::power::idle::monotonic_now_ms();
                                    let active = shell.idle.toggle_keep_awake(now_ms);
                                    let text = if active { "AWAKE ON" } else { "AWAKE --" };
                                    shell.bar.push_widget(crate::ui::bar::BarWidget {
                                        id: "twm-keepawake".to_string(),
                                        icon: None,
                                        text: text.to_string(),
                                        click: Some("twm:keepawake".to_string()),
                                    });
                                    shell.wake_compositor();
                                }
                                Some("twm:wifi") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    if !was_wifi_open {
                                        shell.network_popup.toggle(output_width, bh);
                                        refresh_wifi = shell.network_popup.visible;
                                    }
                                }
                                Some("twm:bt") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    if !was_bt_open {
                                        shell.bt_popup.toggle(output_width, bh);
                                        refresh_bt = shell.bt_popup.visible;
                                    }
                                }
                                Some("twm:sysmon") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    if !was_sysmon_open {
                                        shell.sysmon.toggle(output_width, bh);
                                    }
                                }
                                Some("twm:tray-toggle") => {
                                    launch = None;
                                    shell.hide_bar_popups();
                                    let vis_cnt = shell
                                        .windows
                                        .iter()
                                        .filter(|w| crate::wm::is_entry_visible(w, shell.active_tags))
                                        .count();
                                    let tray_cnt = shell.bar.tray_items.len();
                                    shell.dock.reposition_for_tray(tray_cnt, output_width, output_height);
                                    shell.dock.toggle(vis_cnt);
                                }
                                Some(cmd) if cmd.starts_with("twm:tray:") => {
                                    let target = cmd
                                        .trim_start_matches("twm:tray:")
                                        .split_once('|')
                                        .map(|(s, p)| (s.to_string(), p.to_string()));
                                    launch = None;
                                    if let Some((svc, path)) = target {
                                        tray_dbus::activate_tray_item_async(
                                            svc,
                                            path,
                                            x as i32,
                                            y as i32,
                                            button_code,
                                        );
                                    }
                                }
                                _ => {}
                            }
                            handled = true;
                            break;
                        }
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
                    if let Some(idx) = shell.dock.hit_test_tray(x, y, shell.bar.tray_items.len()) {
                        if let Some(item) = shell.bar.tray_items.get(idx).cloned() {
                            tray_dbus::activate_tray_item_async(
                                item.service,
                                item.path,
                                x as i32,
                                y as i32,
                                button_code,
                            );
                        }
                        shell.dock.hide();
                        handled = true;
                    }
                }
            }
            // Wallpaper widgets (Wordle / MPRIS / Type Sprint): only when uncovered by windows.
            if !handled {
                let covered_by_window = shell.windows.iter().any(|w| {
                    crate::wm::is_entry_visible(w, shell.active_tags)
                        && x >= w.geometry[0] as f64
                        && x < (w.geometry[0] + w.geometry[2]) as f64
                        && y >= w.geometry[1] as f64
                        && y < (w.geometry[1] + w.geometry[3]) as f64
                });
                if !covered_by_window {
                    if let Some(hit) = shell.mpris_card.hit_test(x, y) {
                        match hit {
                            crate::ui::mpris_card::MprisHit::Prev => {
                                mpris::dispatch_mpris_async("Previous");
                            }
                            crate::ui::mpris_card::MprisHit::PlayPause => {
                                mpris::dispatch_mpris_async("PlayPause");
                            }
                            crate::ui::mpris_card::MprisHit::Next => {
                                mpris::dispatch_mpris_async("Next");
                            }
                        }
                        handled = true;
                    } else if shell.wordle.visible && shell.wordle.contains(x, y) {
                        shell.wordle.focused = true;
                        shell.type_sprint.focused = false;
                        shell.scratch_board.focused = false;
                        if shell.wordle.status == crate::ui::wordle::WordleStatus::Lost {
                            shell.wordle.reset_game();
                        }
                        handled = true;
                    } else if shell.scratch_board.visible && shell.scratch_board.contains(x, y) {
                        shell.scratch_board.focused = true;
                        shell.wordle.focused = false;
                        shell.type_sprint.focused = false;
                        shell.scratch_board.pointer_down(x, y);
                        handled = true;
                    } else if shell.type_sprint.visible && shell.type_sprint.contains(x, y) {
                        shell.type_sprint.focused = true;
                        shell.wordle.focused = false;
                        shell.scratch_board.focused = false;
                        handled = true;
                    } else {
                        if shell.wordle.focused {
                            shell.wordle.focused = false;
                            self.needs_render = true;
                        }
                        if shell.type_sprint.focused {
                            shell.type_sprint.focused = false;
                            self.needs_render = true;
                        }
                        if shell.scratch_board.focused {
                            shell.scratch_board.save_all();
                            shell.scratch_board.focused = false;
                            self.needs_render = true;
                        }
                    }
                } else if shell.wordle.focused
                    || shell.type_sprint.focused
                    || shell.scratch_board.focused
                {
                    shell.wordle.focused = false;
                    shell.type_sprint.focused = false;
                    shell.scratch_board.save_all();
                    shell.scratch_board.focused = false;
                    self.needs_render = true;
                }
            }
        }
        if refresh_wifi {
            crate::ui::net_bt::spawn_wifi_refresh(
                std::sync::Arc::clone(&self.shell_state),
                output_width,
                bh,
            );
        }
        if refresh_bt {
            crate::ui::net_bt::spawn_bt_refresh(
                std::sync::Arc::clone(&self.shell_state),
                output_width,
                bh,
            );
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
            shell.bar.close_button_rect = crate::ui::bar::BarState::close_button_rect_for(
                size.w,
                crate::config::BAR_HEIGHT as i32,
            );
            let tray_cnt = shell.bar.tray_items.len();
            shell.dock.reposition_for_tray(tray_cnt, size.w, size.h);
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

        {
            let app_lower = app_id_str.to_ascii_lowercase();
            let title_lower = title_str.to_ascii_lowercase();
            for rule in crate::config::WINDOW_RULES {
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

        let client_pid = wl_surface
            .client()
            .and_then(|c| {
                c.get_data::<ClientState>()
                    .map(|cs| cs.pid.load(std::sync::atomic::Ordering::Relaxed))
            })
            .filter(|&pid| pid > 0);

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
            pid: client_pid,
            swallowed_by: None,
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

        info!("Mapped window #{id}: title='{title_str}', app_id='{app_id_str}'");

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
    #[allow(dead_code)]
    status_shell: Arc<Mutex<Arc<Mutex<ShellState>>>>,
    pactl_pid: Arc<Mutex<Option<u32>>>,
    pub wakeup_ping: ping::Ping,
}

impl WaylandServer {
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

        let status_refresh = shell_state
            .lock()
            .map(|s| Arc::clone(&s.status_refresh))
            .unwrap_or_else(|_| crate::default_status_refresh());
        let repeat_delay = crate::config::REPEAT_DELAY;
        let repeat_rate = crate::config::REPEAT_RATE;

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
        let xdg_foreign_state =
            smithay::wayland::xdg_foreign::XdgForeignState::new::<WaylandState>(&dh);
        output_mgmt::OutputManagerState::register_global(&dh);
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
        let ext_capture_state =
            ext_image_copy_capture::ExtImageCopyCaptureState::new::<WaylandState>(&dh);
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
            ext_capture_state,
            pending_ext_captures: Vec::new(),
            viewporter_state,
            presentation_state,
            fractional_scale_state,
            single_pixel_buffer_state,
            xdg_activation_state,
            xdg_foreign_state,
            dnd_icon: None,
            pinch_scale: 1.0,
            pinch_fingers: 0,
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
            active_key_repeat: None,
            needs_render: true,
            nested_close_requested: false,
            frame_seq: 0,
            started_at,
            no_damage_frame_deadline: None,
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
            swipe_gesture: None,
            loop_handle: event_loop.handle(),
            gamepad_paths: HashSet::new(),
            gamepad_companion_paths: HashSet::new(),
            gamepad_uniqs: HashMap::new(),
            last_gamepad_tick: Instant::now(),
            last_osk_nav_tick: Instant::now(),
            last_gamepad_scan: Instant::now(),
            last_input_dir_mtime: None,
            key_dispatch: crate::input::process_key_event,
            ui_click_dispatch: WaylandState::handle_ui_click,
            ui_hover_dispatch: WaylandState::update_ui_hover,
            pending_clipboard_read: None,
        };
        wayland_state.sync_gamepad_devices();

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
                                state.record_user_activity();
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
                            state.sync_gamepad_devices();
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
                s.bar.geometry = [0, 0, size.0, crate::config::BAR_HEIGHT as i32];
                s.bar.close_button_rect = crate::ui::bar::BarState::close_button_rect_for(
                    size.0,
                    crate::config::BAR_HEIGHT as i32,
                );
            }
            wayland_state.sync_shell_outputs();
        } else if let Some(gpu) = wayland_state.headless_gpu.as_ref() {
            let size = gpu.size;
            if let Ok(mut s) = shell_state.lock() {
                s.output_size = [size.w, size.h];
                s.bar.geometry = [0, 0, size.w, crate::config::BAR_HEIGHT as i32];
                s.bar.close_button_rect = crate::ui::bar::BarState::close_button_rect_for(
                    size.w,
                    crate::config::BAR_HEIGHT as i32,
                );
            }
            wayland_state.sync_shell_outputs();
        }

        if backend_mode == 0 || backend_mode == 2 {
            let child_wayland = std::env::var("XDG_RUNTIME_DIR")
                .ok()
                .and_then(|dir| {
                    socket_path
                        .strip_prefix(format!("{dir}/"))
                        .ok()
                        .map(|p| p.to_string_lossy().to_string())
                })
                .unwrap_or_else(|| socket_path.to_string_lossy().to_string());
            let _ = std::process::Command::new("sh")
                .arg("-c")
                .arg("dbus-update-activation-environment --systemd WAYLAND_DISPLAY XDG_CURRENT_DESKTOP >/dev/null 2>&1; systemctl --user restart xdg-desktop-portal xdg-desktop-portal-wlr >/dev/null 2>&1 || true")
                .env("WAYLAND_DISPLAY", &child_wayland)
                .env(
                    "XDG_CURRENT_DESKTOP",
                    std::env::var("XDG_CURRENT_DESKTOP")
                        .unwrap_or_else(|_| "twm:wlroots".to_string()),
                )
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            for cmd in crate::config::AUTOSTART_COMMANDS {
                let _ = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(cmd)
                    .env("WAYLAND_DISPLAY", &child_wayland)
                    .stdin(std::process::Stdio::null())
                    .spawn();
            }
        }

        let status_shell = Arc::new(Mutex::new(Arc::clone(&shell_state)));
        let pactl_pid: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
        if backend_mode == 0 || backend_mode == 2 {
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
                    let next_wait = if let Ok(shell_arc) = shell_holder.lock().map(|g| Arc::clone(&*g)) {
                        refresh_status_widgets(&shell_arc, force_volume, event_triggered, &mut cache)
                    } else {
                        std::time::Duration::from_secs(60)
                    };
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
                        .wait_timeout(guard, next_wait)
                        .unwrap_or_else(|e| e.into_inner());
                    if guard.stop {
                        return;
                    }
                }
            });
            notifications_dbus::spawn_notification_daemon(Arc::clone(&shell_state));
            tray_dbus::spawn_tray_watcher(Arc::clone(&shell_state));
            mpris::spawn_mpris_poller(Arc::clone(&shell_state));
            portal_dbus::spawn_portal_backend(Arc::clone(&shell_state));
            polkit_dbus::spawn_polkit_agent(Arc::clone(&shell_state));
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
        let (
            pending_closes,
            needs_configure,
            pending_copy,
            pending_shot_commit,
            pending_lock_pw,
            nl_gains,
        ) = if let Ok(mut s) = self.state.shell_state.lock() {
                let closes: Vec<u32> = std::mem::take(&mut s.pending_closes);
                let conf = s.pending_configures;
                s.pending_configures = false;
                let copy = s.clipboard.pending_copy.take();
                let shot_commit = if !s.screenshot.frozen_rgba.is_empty() {
                    s.screenshot.take_commit_job()
                } else {
                    None
                };
                let lock_pw = s.lockscreen.pending_verify.take().map(|pw| (s.lockscreen.username.clone(), pw));
                let nl = if s.night_light.dirty {
                    s.night_light.dirty = false;
                    Some(s.night_light.rgb_gains())
                } else {
                    None
                };
                (closes, conf, copy, shot_commit, lock_pw, nl)
            } else {
                (Vec::new(), false, None, None, None, None)
            };

        if let Some((rgba, w, h, rect, seq)) = pending_shot_commit {
            self.state.needs_render = true;
            crate::ui::screenshot::commit_capture_async(
                Arc::clone(&self.state.shell_state),
                rgba,
                w,
                h,
                rect,
                seq,
            );
        }

        if let Some((username, pw)) = pending_lock_pw {
            let shell_arc = Arc::clone(&self.state.shell_state);
            std::thread::spawn(move || {
                let ok = crate::ui::lockscreen::verify_password_pam(&username, &pw);
                if let Ok(mut s) = shell_arc.lock() {
                    s.lockscreen.finish_verify(ok);
                    s.wake_compositor();
                }
            });
        }

        if let Some(gains) = nl_gains {
            if let Some(drm) = self.state.physical.as_mut() {
                drm.set_gamma_gains(gains);
            }
        }

        if self.state.physical.as_ref().is_some_and(|p| p.is_active()) {
            let now_ms = crate::power::idle::monotonic_now_ms();
            self.state.idle_inhibitors.retain(|surf| surf.is_alive());
            let mut should_suspend = false;
            let (actions, notify_inhibited) = if let Ok(mut s) = self.state.shell_state.lock() {
                let inhibited = !self.state.idle_inhibitors.is_empty()
                    || s.power_mode == "game";
                s.idle.inhibited = inhibited;
                let total_inhibited = s.idle.is_inhibited();
                let act = s.idle.tick(now_ms);
                if act.undim || act.dpms_on {
                    if let Some(prev) = s.idle.saved_brightness.take() {
                        s.brightness_popup.set_brightness(prev);
                    }
                }
                if act.dim {
                    s.brightness_popup.refresh_from_system();
                    let cur = s.brightness_popup.brightness_pct;
                    s.idle.saved_brightness = Some(cur);
                    let dimmed = (cur / 4).max(5).min(cur);
                    s.brightness_popup.set_brightness(dimmed);
                }
                if act.dpms_off {
                    if s.idle.saved_brightness.is_none() {
                        s.brightness_popup.refresh_from_system();
                        s.idle.saved_brightness = Some(s.brightness_popup.brightness_pct);
                    }
                    s.brightness_popup.set_brightness(0);
                }
                if act.lock && !s.lockscreen.locked && !self.state.session_locked {
                    s.lockscreen.lock();
                    self.state.needs_render = true;
                }
                if act.suspend {
                    // Re-verify live status right before suspending so sleep cannot be bypassed
                    // or triggered while inhibited, and ensure lockscreen is engaged if enabled.
                    let currently_inhibited = s.idle.is_inhibited()
                        || s.power_mode == "game"
                        || !self.state.idle_inhibitors.is_empty();
                    if !currently_inhibited {
                        if s.idle.lock_secs > 0 && !s.lockscreen.locked && !self.state.session_locked {
                            s.lockscreen.lock();
                            self.state.needs_render = true;
                        }
                        should_suspend = true;
                    }
                }
                (act, Some(total_inhibited))
            } else {
                (crate::power::idle::IdleActions::default(), None)
            };
            if let Some(inhibited) = notify_inhibited {
                self.state.idle_notifier_state.set_is_inhibited(inhibited);
            }
            if actions.dpms_on {
                if let Some(drm) = self.state.physical.as_mut() {
                    drm.set_dpms(true);
                }
                self.state.needs_render = true;
            }
            if actions.dpms_off {
                if let Some(drm) = self.state.physical.as_mut() {
                    drm.set_dpms(false);
                }
            }
            if should_suspend {
                let mut cmd = std::process::Command::new("systemctl");
                cmd.arg("suspend");
                crate::ui::spawn_command_bg(cmd);
            }
        }

        if let Some(copy) = pending_copy {
            let mimes = match &copy {
                crate::ui::clipboard::ClipboardCopy::Text(_) => vec![
                    "text/plain;charset=utf-8".to_string(),
                    "text/plain".to_string(),
                    "UTF8_STRING".to_string(),
                ],
                crate::ui::clipboard::ClipboardCopy::Image { mime, .. } => vec![mime.clone()],
            };
            if let Ok(mut s) = self.state.shell_state.lock() {
                s.clipboard.server_copy = Some(copy);
            }
            smithay::wayland::selection::data_device::set_data_device_selection(
                &self.display.handle(),
                &self.state.seat,
                mimes,
                (),
            );
        }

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
        self.state.process_pending_clipboard_read();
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
                    (
                        s.is_animating(now),
                        s.pending_screenshot.is_some()
                            || s.screenshot.open_pending.is_some()
                            || s.screenshot.pending_commit.is_some(),
                    )
                })
                .unwrap_or((false, false));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty();
            let timeout = if want_frame {
                Duration::ZERO
            } else if self.state.active_key_repeat.is_some() {
                Duration::from_millis(16)
            } else {
                Duration::from_secs(1)
            };

            let _ = self
                .event_loop
                .dispatch(Some(timeout), &mut self.state);
            self.state.process_key_repeat();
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
                    (
                        s.is_animating(now),
                        s.pending_screenshot.is_some()
                            || s.screenshot.open_pending.is_some()
                            || s.screenshot.pending_commit.is_some(),
                    )
                })
                .unwrap_or((false, false));

            if self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty()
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
                    (
                        s.is_animating(now),
                        s.pending_screenshot.is_some()
                            || s.screenshot.open_pending.is_some()
                            || s.screenshot.pending_commit.is_some(),
                    )
                })
                .unwrap_or((false, false));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty();
            let timeout = if want_frame {
                let gpu = self.state.headless_gpu.as_ref().unwrap();
                let elapsed = gpu.last_frame_at.elapsed();
                if elapsed >= gpu.frame_interval || has_screenshot || !self.state.pending_screencopies.is_empty() {
                    Duration::ZERO
                } else {
                    gpu.frame_interval - elapsed
                }
            } else if self.state.active_key_repeat.is_some() {
                Duration::from_millis(16)
            } else {
                Duration::from_secs(1)
            };

            let _ = self.event_loop.dispatch(Some(timeout), &mut self.state);
            self.state.sync_gamepad_devices_if_needed();
            self.state.process_key_repeat();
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
                    (
                        s.is_animating(now),
                        s.pending_screenshot.is_some()
                            || s.screenshot.open_pending.is_some()
                            || s.screenshot.pending_commit.is_some(),
                    )
                })
                .unwrap_or((false, false));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty();
            let due = self.state.headless_gpu.as_ref().is_some_and(|gpu| {
                gpu.last_frame_at.elapsed() >= gpu.frame_interval
                    || has_screenshot
                    || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty()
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
                    (
                        s.is_animating(now),
                        s.pending_screenshot.is_some()
                            || s.screenshot.open_pending.is_some()
                            || s.screenshot.pending_commit.is_some(),
                    )
                })
                .unwrap_or((false, false));
            let (frame_ready, frame_pending) = self
                .state
                .physical
                .as_ref()
                .map_or((false, false), |p| (p.frame_ready(), p.is_frame_pending()));
            let want_frame = self.state.needs_render
                || animating
                || has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty();
            let no_damage_wait = self
                .state
                .no_damage_frame_deadline
                .and_then(|d| d.checked_duration_since(now));
            let capture_pending = has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty();
            let timeout = physical_dispatch_timeout(
                want_frame,
                frame_ready,
                frame_pending,
                animating,
                capture_pending,
                self.state.active_key_repeat.is_some()
                    || self.state.has_active_gamepad_stick(),
                no_damage_wait,
            );
            // Wait for kernel/libinput/DRM/client socket events, then flush input to clients
            // immediately before starting any GPU render or KMS fence wait.
            let _ = self.event_loop.dispatch(Some(timeout), &mut self.state);
            self.state.sync_gamepad_devices_if_needed();
            self.state.process_key_repeat();
            self.state.tick_gamepad_sticks();

            self.accept_new_clients();
            self.process_pending_wm_actions();
            self.flush_wayland();

            let now = Instant::now();
            if self
                .state
                .no_damage_frame_deadline
                .is_some_and(|d| now >= d)
            {
                self.state.no_damage_frame_deadline = None;
                let frame_time = now.duration_since(self.state.started_at).as_millis() as u32;
                let out_clone = self.state.output.clone();
                let seq = self.state.frame_seq;
                protocols::complete_frame_presentation(
                    &mut self.state,
                    &out_clone,
                    frame_time,
                    seq,
                    wp_presentation_feedback::Kind::Vsync,
                );
            }
            let (animating, has_screenshot) = self
                .state
                .shell_state
                .lock()
                .map(|mut s| {
                    s.sync_ui_animations(now);
                    (
                        s.is_animating(now),
                        s.pending_screenshot.is_some()
                            || s.screenshot.open_pending.is_some()
                            || s.screenshot.pending_commit.is_some(),
                    )
                })
                .unwrap_or((false, false));
            let no_damage_waiting = self
                .state
                .no_damage_frame_deadline
                .is_some_and(|d| d > now);
            let capture_pending = has_screenshot
                || !self.state.pending_screencopies.is_empty()
                || !self.state.pending_ext_captures.is_empty();
            if capture_pending
                || (!no_damage_waiting && (self.state.needs_render || animating))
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
                    let _ = self.display.flush_clients();
                }
            }
            let _ = self.display.flush_clients();
            return Ok(());
        }

        // Headless test mode: clean up unsupported GPU screencopies and pump events.
        for pending in self.state.pending_screencopies.drain(..) {
            pending.frame.failed();
        }
        for pending in self.state.pending_ext_captures.drain(..) {
            pending
                .frame
                .failed(wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::FailureReason::Stopped);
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
            let ext_captures = std::mem::take(&mut self.state.pending_ext_captures);
            let elapsed = self.started_at.elapsed();
            let age = if self.state.nested_has_presented {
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
                if pending.overlay_cursor {
                    screencopy::complete_screencopy(renderer, size, &elements, &pending, elapsed);
                } else {
                    let copy_elements = build_scene_elements_for_output(
                        renderer,
                        &mut self.state,
                        &out_clone,
                        (0, 0),
                        size.w,
                        size.h,
                        false,
                    );
                    screencopy::complete_screencopy(
                        renderer,
                        size,
                        &copy_elements,
                        &pending,
                        elapsed,
                    );
                }
            }
            for pending in ext_captures {
                if pending.overlay_cursor {
                    ext_image_copy_capture::complete_ext_capture(
                        renderer, size, &elements, &pending, elapsed,
                    );
                } else {
                    let copy_elements = build_scene_elements_for_output(
                        renderer,
                        &mut self.state,
                        &out_clone,
                        (0, 0),
                        size.w,
                        size.h,
                        false,
                    );
                    ext_image_copy_capture::complete_ext_capture(
                        renderer,
                        size,
                        &copy_elements,
                        &pending,
                        elapsed,
                    );
                }
            }
            if has_screenshot {
                fulfill_pending_screenshot(renderer, &mut self.state, &out_clone, (0, 0), size);
                fulfill_native_screenshot(renderer, &mut self.state, &out_clone, (0, 0), size);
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
            let ext_captures = std::mem::take(&mut self.state.pending_ext_captures);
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
                if pending.overlay_cursor {
                    screencopy::complete_screencopy(
                        &mut gpu.renderer,
                        size,
                        &elements,
                        &pending,
                        elapsed,
                    );
                } else {
                    let copy_elements = build_scene_elements_for_output(
                        &mut gpu.renderer,
                        &mut self.state,
                        &out_clone,
                        (0, 0),
                        size.w,
                        size.h,
                        false,
                    );
                    screencopy::complete_screencopy(
                        &mut gpu.renderer,
                        size,
                        &copy_elements,
                        &pending,
                        elapsed,
                    );
                }
            }
            for pending in ext_captures {
                if pending.overlay_cursor {
                    ext_image_copy_capture::complete_ext_capture(
                        &mut gpu.renderer,
                        size,
                        &elements,
                        &pending,
                        elapsed,
                    );
                } else {
                    let copy_elements = build_scene_elements_for_output(
                        &mut gpu.renderer,
                        &mut self.state,
                        &out_clone,
                        (0, 0),
                        size.w,
                        size.h,
                        false,
                    );
                    ext_image_copy_capture::complete_ext_capture(
                        &mut gpu.renderer,
                        size,
                        &copy_elements,
                        &pending,
                        elapsed,
                    );
                }
            }
            if has_screenshot {
                fulfill_pending_screenshot(
                    &mut gpu.renderer,
                    &mut self.state,
                    &out_clone,
                    (0, 0),
                    size,
                );
                fulfill_native_screenshot(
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
        let screencopies = std::mem::take(&mut self.state.pending_screencopies);
            let ext_captures = std::mem::take(&mut self.state.pending_ext_captures);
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
            for pending in ext_captures {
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
                    ext_image_copy_capture::complete_ext_capture(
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
                fulfill_native_screenshot(
                    &mut physical.renderer,
                    &mut self.state,
                    &first_out,
                    first_loc,
                    (first_w, first_h).into(),
                );
            }

            let mut presented_any = false;
            let mut checked_ready = false;
            let output_count = physical.outputs().len();
            for index in 0..output_count {
                if !physical.output_frame_ready(index) {
                    continue;
                }
                checked_ready = true;
                let (out_obj, out_loc, out_size) = {
                    let o = &physical.outputs()[index];
                    (o.output.clone(), o.location, o.size)
                };
                let elements = build_scene_elements_for_output(
                    &mut physical.renderer,
                    &mut self.state,
                    &out_obj,
                    out_loc,
                    out_size.0,
                    out_size.1,
                    true,
                );
                match physical.present_output(index, &elements) {
                    Ok((queued, scanout)) => {
                        if queued {
                            presented_any = true;
                        }
                        if scanout {
                            any_scanout = true;
                        }
                    }
                    Err(err) => {
                        log::warn!("DRM present_output failed: {err:#}");
                    }
                }
            }

            if checked_ready && !presented_any && !physical.is_frame_pending() {
                // No damage on DRM planes: pace fallback frame callbacks to output refresh
                // so unchanged/hidden clients cannot spin the compositor in a tight loop.
                if let Some(locker) = self.state.pending_lock.take() {
                    locker.lock();
                }
                let refresh_interval = output_refresh_interval(&self.state.output);
                if self.state.no_damage_frame_deadline.is_none() {
                    self.state.no_damage_frame_deadline = Some(Instant::now() + refresh_interval);
                }
            } else if presented_any {
                self.state.no_damage_frame_deadline = None;
                if let Some(locker) = self.state.pending_lock.take() {
                    locker.lock();
                }
            }
        self.state.physical = Some(physical);
        if let Ok(mut s) = self.state.shell_state.lock() {
            s.direct_scanout = any_scanout;
        }
        if presented_any {
            self.record_render_latency(render_started.elapsed());
        }
        Ok(())
    }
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

fn output_refresh_interval(output: &Output) -> Duration {
    let refresh_mhz = output
        .current_mode()
        .map(|m| m.refresh.max(1))
        .unwrap_or(60_000);
    Duration::from_nanos(1_000_000_000_000u64 / refresh_mhz as u64)
}

fn physical_dispatch_timeout(
    want_frame: bool,
    frame_ready: bool,
    frame_pending: bool,
    animating: bool,
    capture_pending: bool,
    active_repeat_or_stick: bool,
    no_damage_wait: Option<Duration>,
) -> Duration {
    if capture_pending {
        Duration::ZERO
    } else if let Some(wait) = no_damage_wait {
        if animating && frame_pending {
            wait.min(Duration::from_millis(4))
        } else if active_repeat_or_stick {
            wait.min(Duration::from_millis(16))
        } else {
            wait
        }
    } else if want_frame && frame_ready {
        Duration::ZERO
    } else if animating && frame_pending {
        Duration::from_millis(4)
    } else if active_repeat_or_stick {
        Duration::from_millis(16)
    } else {
        Duration::from_secs(1)
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::{physical_dispatch_timeout, FingerAxisFilter};
    use std::time::Duration;

    #[test]
    fn physical_timeout_sleeps_when_dpms_off_or_inactive() {
        // DPMS off or VT inactive: frame_ready == false and frame_pending == false.
        assert_eq!(
            physical_dispatch_timeout(true, false, false, false, false, false, None),
            Duration::from_secs(1)
        );
        assert_eq!(
            physical_dispatch_timeout(true, false, false, true, false, false, None),
            Duration::from_secs(1)
        );
        // Ready to render now: dispatch immediately.
        assert_eq!(
            physical_dispatch_timeout(true, true, false, false, false, false, None),
            Duration::ZERO
        );
        // No-damage frame callback pacing: sleep until deadline even if want_frame is true.
        assert_eq!(
            physical_dispatch_timeout(
                true,
                true,
                false,
                false,
                false,
                false,
                Some(Duration::from_millis(12)),
            ),
            Duration::from_millis(12)
        );
        // Real VBlank in flight while animating: keep short poll timeout.
        assert_eq!(
            physical_dispatch_timeout(true, false, true, true, false, false, None),
            Duration::from_millis(4)
        );
        // Capture requested: dispatch immediately even when frame_ready or pacing wait is set.
        assert_eq!(
            physical_dispatch_timeout(
                true,
                false,
                false,
                false,
                true,
                false,
                Some(Duration::from_millis(12)),
            ),
            Duration::ZERO
        );
        // Key repeat or active gamepad stick: 16ms tick.
        assert_eq!(
            physical_dispatch_timeout(false, false, false, false, false, true, None),
            Duration::from_millis(16)
        );
    }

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
