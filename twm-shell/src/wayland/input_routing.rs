//! Keyboard keysym dispatch, pointer surface hit-testing, and scroll-axis forwarding.

use super::scene::{collect_layer_surfaces, ordered_visible_slots, point_in_rect};
use super::{ActiveKeyRepeat, WaylandState};
use log::{debug, error};
use std::time::{Duration, Instant};
use crate::ipc::observer::TwmEvent;
use smithay::{
    backend::input::{
        Axis, AxisSource, Event, GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent as _,
        GestureSwipeUpdateEvent as _, InputBackend, PointerAxisEvent,
    },
    desktop::{utils::under_from_surface_tree, PopupManager, WindowSurfaceType},
    input::{
        keyboard::{keysyms, FilterResult},
        pointer::{
            AxisFrame, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
            GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
            GestureSwipeEndEvent, GestureSwipeUpdateEvent,
        },
    },
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::{compositor, shell::{wlr_layer::Layer as WlrLayer, xdg::SurfaceCachedState}},
};

pub(super) fn process_keyboard_key(
    state: &mut WaylandState,
    keycode: smithay::backend::input::Keycode,
    key_state: smithay::backend::input::KeyState,
    time: u32,
) -> bool {
    state.record_user_activity();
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
                if state
                    .active_key_repeat
                    .as_ref()
                    .is_some_and(|r| r.raw_code == raw_code)
                {
                    state.active_key_repeat = None;
                }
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
            let overlay_text_input = state
                .shell_state
                .lock()
                .ok()
                .is_some_and(|shell| {
                    shell.spotlight.visible
                        || shell.sysmenu.visible
                        || shell.clipboard.visible
                        || shell.emoji.visible
                        || shell.lockscreen.locked
                        || (shell.wordle.visible && shell.wordle.focused)
                        || (shell.type_sprint.visible && shell.type_sprint.focused)
                        || (shell.scratch_board.visible && shell.scratch_board.focused)
                });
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
                keysyms::KEY_KP_Add => "+".to_string(),
                keysyms::KEY_KP_Subtract => "-".to_string(),
                keysyms::KEY_KP_Multiply => "*".to_string(),
                keysyms::KEY_KP_Divide => "/".to_string(),
                keysyms::KEY_KP_Decimal => ".".to_string(),
                keysyms::KEY_KP_Equal => "=".to_string(),
                _ if overlay_text_input && !modifiers.logo && !modifiers.ctrl && !modifiers.alt => {
                    symbol
                        .key_char()
                        .filter(|ch| ch.is_ascii() && !ch.is_ascii_control())
                        .or_else(|| {
                            key.raw_latin_sym_or_raw_current_sym()
                                .and_then(|s| s.key_char())
                                .filter(|ch| ch.is_ascii() && !ch.is_ascii_control())
                        })
                        .map(|ch| ch.to_string())
                        .unwrap_or_default()
                }
                keysyms::KEY_minus | keysyms::KEY_underscore => "minus".to_string(),
                keysyms::KEY_equal | keysyms::KEY_plus => "equal".to_string(),
                keysyms::KEY_comma | keysyms::KEY_less => "comma".to_string(),
                keysyms::KEY_period | keysyms::KEY_greater => "period".to_string(),
                keysyms::KEY_XF86AudioRaiseVolume => "xf86audioraisevolume".to_string(),
                keysyms::KEY_XF86AudioLowerVolume => "xf86audiolowervolume".to_string(),
                keysyms::KEY_XF86AudioMute => "xf86audiomute".to_string(),
                keysyms::KEY_XF86AudioPlay => "xf86audioplay".to_string(),
                keysyms::KEY_XF86AudioPause => "xf86audiopause".to_string(),
                keysyms::KEY_XF86AudioNext => "xf86audionext".to_string(),
                keysyms::KEY_XF86AudioPrev => "xf86audioprev".to_string(),
                keysyms::KEY_XF86AudioStop => "xf86audiostop".to_string(),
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
            let (consumed, wifi_refresh_args) = state
                .shell_state
                .lock()
                .ok()
                .map_or((false, None), |mut shell| {
                    let c = crate::input::process_key_event(
                        &mut shell,
                        &state.observer,
                        &name,
                        modifiers,
                    );
                    let wifi_args = (shell.network_popup.visible && shell.network_popup.refreshing)
                        .then_some((shell.output_size[0], crate::config::BAR_HEIGHT as i32));
                    (c, wifi_args)
                });
            if let Some((ow, bh)) = wifi_refresh_args {
                crate::ui::net_bt::spawn_wifi_refresh(
                    std::sync::Arc::clone(&state.shell_state),
                    ow,
                    bh,
                );
            }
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
                if is_repeatable_compositor_key(&name, overlay_text_input) {
                    let (delay_ms, rate_hz) = (
                        crate::config::REPEAT_DELAY,
                        crate::config::REPEAT_RATE,
                    );
                    let interval = Duration::from_millis((1000 / rate_hz.max(1)) as u64);
                    state.active_key_repeat = Some(ActiveKeyRepeat {
                        name,
                        modifiers,
                        raw_code,
                        next_fire: Instant::now() + Duration::from_millis(delay_ms.max(50) as u64),
                        interval,
                    });
                } else {
                    state.active_key_repeat = None;
                }
                intercepted = true;
                FilterResult::Intercept(())
            } else {
                state.active_key_repeat = None;
                FilterResult::Forward
            }
        },
    );
    if intercepted {
        state.sync_seat_focus();
    }
    intercepted
}

fn is_repeatable_compositor_key(name: &str, overlay_open: bool) -> bool {
    if matches!(
        name,
        "up" | "down"
            | "left"
            | "right"
            | "tab"
            | "backspace"
            | "j"
            | "k"
            | "h"
            | "l"
            | "xf86audioraisevolume"
            | "xf86audiolowervolume"
            | "xf86monbrightnessup"
            | "xf86monbrightnessdown"
    ) {
        return true;
    }
    overlay_open && (name == "space" || name.chars().count() == 1)
}

impl WaylandState {
    pub(super) fn process_key_repeat(&mut self) {
        let now = Instant::now();
        let Some(mut repeat) = self.active_key_repeat.take() else {
            return;
        };
        if now < repeat.next_fire {
            self.active_key_repeat = Some(repeat);
            return;
        }
        let (consumed, wifi_refresh_args) = self
            .shell_state
            .lock()
            .ok()
            .map_or((false, None), |mut shell| {
                let c = crate::input::process_key_event(
                    &mut shell,
                    &self.observer,
                    &repeat.name,
                    repeat.modifiers,
                );
                let wifi_args = (shell.network_popup.visible && shell.network_popup.refreshing)
                    .then_some((shell.output_size[0], crate::config::BAR_HEIGHT as i32));
                (c, wifi_args)
            });
        if let Some((ow, bh)) = wifi_refresh_args {
            crate::ui::net_bt::spawn_wifi_refresh(
                std::sync::Arc::clone(&self.shell_state),
                ow,
                bh,
            );
        }
        if consumed {
            self.needs_render = true;
            self.sync_seat_focus();
            repeat.next_fire = now + repeat.interval;
            self.active_key_repeat = Some(repeat);
        }
    }
}

pub(super) fn surface_under_layer(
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

pub(super) fn surface_under_pointer(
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

pub(super) fn forward_pointer_axis<B: InputBackend>(state: &mut WaylandState, event: B::PointerAxisEvent)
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

pub(super) fn surface_geometry_offset(surface: &WlSurface) -> Point<i32, Logical> {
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

/// Tracks an active compositor-intercepted 3-finger touchpad swipe gesture.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SwipeGestureState {
    pub(super) dx: f64,
    pub(super) dy: f64,
    pub(super) triggered: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwipeAction {
    Workspace(isize),
    DockShow,
    DockHide,
}

/// Evaluate a 3-finger touchpad swipe into a workspace step or dock show/hide action.
fn evaluate_swipe_action(dx: f64, dy: f64, natural_scroll: bool) -> Option<SwipeAction> {
    let abs_x = dx.abs();
    let abs_y = dy.abs();
    if abs_x >= crate::config::SWIPE_WORKSPACE_THRESHOLD && abs_x > abs_y * 1.2 {
        let next_workspace = if natural_scroll { dx < 0.0 } else { dx > 0.0 };
        return Some(SwipeAction::Workspace(if next_workspace { 1 } else { -1 }));
    }
    if abs_y >= crate::config::SWIPE_WORKSPACE_THRESHOLD && abs_y > abs_x * 1.2 {
        return Some(if dy < 0.0 {
            SwipeAction::DockShow
        } else {
            SwipeAction::DockHide
        });
    }
    None
}

/// Returns `Some(1)` (next workspace) or `Some(-1)` (previous workspace) when a
/// horizontal 3-finger swipe crosses the threshold, respecting natural scroll direction.
#[cfg(test)]
fn swipe_workspace_step(dx: f64, dy: f64, natural_scroll: bool) -> Option<isize> {
    match evaluate_swipe_action(dx, dy, natural_scroll) {
        Some(SwipeAction::Workspace(step)) => Some(step),
        _ => None,
    }
}

fn set_dock_swipe_visibility(state: &mut WaylandState, show: bool) {
    if state.session_locked {
        return;
    }
    if let Ok(mut shell) = state.shell_state.lock() {
        if show {
            shell.dock.show();
        } else {
            shell.dock.reset_auto();
        }
    }
    state.needs_render = true;
}

fn apply_swipe_action(state: &mut WaylandState, action: SwipeAction) {
    match action {
        SwipeAction::Workspace(step) => switch_workspace_step(state, step),
        SwipeAction::DockShow => set_dock_swipe_visibility(state, true),
        SwipeAction::DockHide => set_dock_swipe_visibility(state, false),
    }
}

/// Switch the active workspace tag by `step` (+1 next, -1 prev), wrapping around `1..=NUM_TAGS`.
pub(super) fn switch_workspace_step(state: &mut WaylandState, step: isize) {
    if state.session_locked {
        return;
    }
    let changed = if let Ok(mut shell) = state.shell_state.lock() {
        let num_tags = crate::config::NUM_TAGS as isize;
        let current_num = if shell.active_tags.count_ones() == 1 {
            shell.active_tags.trailing_zeros() as isize + 1
        } else {
            1
        };
        let target_num = ((current_num - 1 + step).rem_euclid(num_tags) + 1) as u32;
        let previous = shell.active_tags;
        let next = 1u32 << (target_num - 1);
        if previous != next {
            shell.active_tags = next;
            state.observer.broadcast(TwmEvent::TagChanged {
                previous,
                current: next,
            });
            crate::wm::update_focus(&mut shell, &state.observer, None);
            crate::wm::recompute_current_layout(&mut shell);
            true
        } else {
            false
        }
    } else {
        false
    };
    if changed {
        state.sync_seat_focus();
        state.route_pointer_focus_only();
        state.needs_render = true;
    }
}

pub(super) fn handle_gesture_swipe_begin<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GestureSwipeBeginEvent,
) {
    if event.fingers() == 3 && !state.session_locked {
        state.swipe_gesture = Some(SwipeGestureState::default());
        return;
    }
    state.swipe_gesture = None;
    state.route_pointer_focus_only();
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_swipe_begin(
            state,
            &GestureSwipeBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }
}

pub(super) fn handle_gesture_swipe_update<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GestureSwipeUpdateEvent,
) {
    if let Some(ref mut swipe) = state.swipe_gesture {
        swipe.dx += event.delta_x();
        swipe.dy += event.delta_y();
        if !swipe.triggered {
            if let Some(action) =
                evaluate_swipe_action(swipe.dx, swipe.dy, crate::config::NATURAL_SCROLL)
            {
                swipe.triggered = true;
                apply_swipe_action(state, action);
            }
        }
        return;
    }
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_swipe_update(
            state,
            &GestureSwipeUpdateEvent {
                time: event.time_msec(),
                delta: event.delta(),
            },
        );
    }
}

pub(super) fn handle_gesture_swipe_end<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GestureSwipeEndEvent,
) {
    if let Some(swipe) = state.swipe_gesture.take() {
        if !event.cancelled() && !swipe.triggered {
            if let Some(action) =
                evaluate_swipe_action(swipe.dx, swipe.dy, crate::config::NATURAL_SCROLL)
            {
                apply_swipe_action(state, action);
            }
        }
        return;
    }
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_swipe_end(
            state,
            &GestureSwipeEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

pub(super) fn forward_gesture_pinch_begin<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GesturePinchBeginEvent,
) {
    state.pinch_scale = 1.0;
    state.pinch_fingers = event.fingers();
    state.route_pointer_focus_only();
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_pinch_begin(
            state,
            &GesturePinchBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }
}

pub(super) fn forward_gesture_pinch_update<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GesturePinchUpdateEvent,
) {
    state.pinch_scale = event.scale();
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_pinch_update(
            state,
            &GesturePinchUpdateEvent {
                time: event.time_msec(),
                delta: event.delta(),
                scale: event.scale(),
                rotation: event.rotation(),
            },
        );
    }
}

pub(super) fn forward_gesture_pinch_end<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GesturePinchEndEvent,
) {
    state.pinch_fingers = 0;
    state.pinch_scale = 1.0;
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_pinch_end(
            state,
            &GesturePinchEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

pub(super) fn forward_gesture_hold_begin<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GestureHoldBeginEvent,
) {
    state.route_pointer_focus_only();
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_hold_begin(
            state,
            &GestureHoldBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }
}

pub(super) fn forward_gesture_hold_end<B: InputBackend>(
    state: &mut WaylandState,
    event: B::GestureHoldEndEvent,
) {
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_hold_end(
            state,
            &GestureHoldEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::swipe_workspace_step;

    #[test]
    fn swipe_natural_scroll_direction() {
        // Swiping fingers left (dx < 0) pulls the next workspace into view (+1)
        assert_eq!(swipe_workspace_step(-60.0, 5.0, true), Some(1));
        // Swiping fingers right (dx > 0) pulls the previous workspace into view (-1)
        assert_eq!(swipe_workspace_step(60.0, -5.0, true), Some(-1));
    }

    #[test]
    fn swipe_non_natural_scroll_direction() {
        assert_eq!(swipe_workspace_step(60.0, 0.0, false), Some(1));
        assert_eq!(swipe_workspace_step(-60.0, 0.0, false), Some(-1));
    }

    #[test]
    fn swipe_ignores_below_threshold_or_vertical() {
        assert_eq!(swipe_workspace_step(20.0, 0.0, true), None);
        assert_eq!(swipe_workspace_step(50.0, 60.0, true), None);
    }

    #[test]
    fn volume_and_brightness_keys_are_repeatable() {
        assert!(super::is_repeatable_compositor_key("xf86audiolowervolume", false));
        assert!(super::is_repeatable_compositor_key("xf86audioraisevolume", false));
        assert!(super::is_repeatable_compositor_key("xf86monbrightnessdown", false));
        assert!(super::is_repeatable_compositor_key("xf86monbrightnessup", false));
        assert!(!super::is_repeatable_compositor_key("xf86audiomute", false));
    }

    #[test]
    fn swipe_vertical_controls_dock() {
        assert_eq!(
            super::evaluate_swipe_action(0.0, -60.0, true),
            Some(super::SwipeAction::DockShow)
        );
        assert_eq!(
            super::evaluate_swipe_action(0.0, 60.0, true),
            Some(super::SwipeAction::DockHide)
        );
        assert_eq!(super::evaluate_swipe_action(0.0, -20.0, true), None);
        assert_eq!(super::evaluate_swipe_action(50.0, -55.0, true), None);
    }
}

