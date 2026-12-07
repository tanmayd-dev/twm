//! Keyboard keysym dispatch, pointer surface hit-testing, and scroll-axis forwarding.

use super::scene::{collect_layer_surfaces, ordered_visible_slots, point_in_rect};
use super::{ActiveKeyRepeat, WaylandState};
use log::{debug, error};
use std::time::{Duration, Instant};
use smithay::{
    backend::input::{Axis, AxisSource, Event, InputBackend, PointerAxisEvent},
    desktop::{utils::under_from_surface_tree, PopupManager, WindowSurfaceType},
    input::{
        keyboard::{keysyms, FilterResult},
        pointer::AxisFrame,
    },
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
    wayland::{compositor, shell::{wlr_layer::Layer as WlrLayer, xdg::SurfaceCachedState}},
};

pub(super) fn process_keyboard_key(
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
                .is_some_and(|shell| shell.spotlight.visible || shell.sysmenu.visible);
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
                if is_repeatable_compositor_key(&name, overlay_text_input) {
                    let (delay_ms, rate_hz) = state
                        .shell_state
                        .lock()
                        .ok()
                        .map(|s| (s.runtime_config.repeat_delay, s.runtime_config.repeat_rate))
                        .unwrap_or((300, 40));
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
        "up" | "down" | "left" | "right" | "tab" | "backspace" | "j" | "k" | "h" | "l"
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
        let key_dispatch = self.key_dispatch;
        let consumed = self.shell_state.lock().ok().is_some_and(|mut shell| {
            key_dispatch(&mut shell, &self.observer, &repeat.name, repeat.modifiers)
        });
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

