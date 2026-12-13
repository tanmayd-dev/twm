//! Additional Wayland protocol handlers for full desktop/media/game compatibility:
//! - `wp_viewporter` (`ViewporterState`)
//! - `wp_presentation` (`PresentationState`)
//! - `wp_fractional_scale_manager_v1` (`FractionalScaleManagerState`)
//! - `wp_single_pixel_buffer_manager_v1` (`SinglePixelBufferState`)
//! - `xdg_activation_v1` (`XdgActivationState`)
//! - `wp_content_type_v1` (`ContentTypeState`)
//! - `wp_alpha_modifier_v1` (`AlphaModifierState`)
//! - `zwp_pointer_gestures_v1` (`PointerGesturesState`)
//! - `ext_foreign_toplevel_list_v1` (`ForeignToplevelListState`)
//! - `zwp_keyboard_shortcuts_inhibit_manager_v1` (`KeyboardShortcutsInhibitState`)
//! - `wp_fifo_manager_v1` (`FifoManagerState`)
//! - `wp_linux_drm_syncobj_manager_v1` (`DrmSyncobjState`)

use smithay::{
    delegate_alpha_modifier, delegate_content_type, delegate_drm_syncobj, delegate_fifo,
    delegate_foreign_toplevel_list, delegate_fractional_scale,
    delegate_keyboard_shortcuts_inhibit, delegate_pointer_gestures, delegate_presentation,
    delegate_single_pixel_buffer, delegate_viewporter, delegate_xdg_activation,
    delegate_xdg_foreign,
    output::Output,
    reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Client, Resource},
    utils::{Clock, IsAlive, Monotonic},
    wayland::{
        compositor::{self, with_surface_tree_downward, SurfaceAttributes, TraversalAction},
        drm_syncobj::{DrmSyncobjHandler, DrmSyncobjState},
        fifo::FifoBarrierCachedState,
        foreign_toplevel_list::{ForeignToplevelListHandler, ForeignToplevelListState},
        fractional_scale::{self, FractionalScaleHandler},
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor,
        },
        presentation::{PresentationFeedbackCachedState, Refresh},
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
    },
};
use std::time::Duration;

use super::WaylandState;

impl FractionalScaleHandler for WaylandState {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self
            .output
            .current_scale()
            .fractional_scale();
        compositor::with_states(&surface, |states| {
            fractional_scale::with_fractional_scale(states, |fs| {
                fs.set_preferred_scale(scale);
            });
        });
    }
}

impl XdgActivationHandler for WaylandState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn request_activation(
        &mut self,
        _token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if token_data.timestamp.elapsed().as_secs() > 10 {
            return;
        }
        if let Some(&id) = self.window_map.get(&surface) {
            let mut target_tags = None;
            if let Ok(mut shell) = self.shell_state.lock() {
                let active_tags = shell.active_tags;
                if let Some(w) = shell.windows.iter_mut().find(|w| w.id == id) {
                    w.scratchpad = false;
                    if (w.tag & active_tags) == 0 {
                        target_tags = Some(w.tag.max(1));
                    }
                }
                if let Some(t) = target_tags {
                    shell.active_tags = t;
                }
                crate::wm::update_focus(&mut shell, &self.observer, Some(id));
                crate::wm::recompute_current_layout(&mut shell);
            }
            self.sync_seat_focus();
            self.needs_render = true;
        }
    }
}

impl ForeignToplevelListHandler for WaylandState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_list_state
    }
}

impl KeyboardShortcutsInhibitHandler for WaylandState {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

impl DrmSyncobjHandler for WaylandState {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.drm_syncobj_state.as_mut()
    }
}

impl XdgForeignHandler for WaylandState {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

delegate_viewporter!(WaylandState);
delegate_presentation!(WaylandState);
delegate_fractional_scale!(WaylandState);
delegate_single_pixel_buffer!(WaylandState);
delegate_xdg_activation!(WaylandState);
delegate_content_type!(WaylandState);
delegate_alpha_modifier!(WaylandState);
delegate_pointer_gestures!(WaylandState);
delegate_foreign_toplevel_list!(WaylandState);
delegate_keyboard_shortcuts_inhibit!(WaylandState);
delegate_fifo!(WaylandState);
delegate_drm_syncobj!(WaylandState);
delegate_xdg_foreign!(WaylandState);

struct PresentationParams<'a> {
    output: &'a Output,
    frame_time_ms: u32,
    presented_at: Duration,
    refresh_ns: u32,
    seq: u64,
    kind: wp_presentation_feedback::Kind,
}

/// Single-pass frame callback delivery, FIFO barrier release, and wp_presentation feedback.
fn complete_surface_tree(
    surface: &WlSurface,
    params: &PresentationParams<'_>,
    signaled_clients: &mut Vec<Client>,
) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(params.frame_time_ms);
            }

            let barrier = states
                .cached_state
                .get::<FifoBarrierCachedState>()
                .current()
                .barrier
                .take();
            if let Some(b) = barrier {
                b.signal();
                if let Some(client) = surf.client() {
                    if !signaled_clients.iter().any(|c| c == &client) {
                        signaled_clients.push(client);
                    }
                }
            }

            let mut pres_guard = states
                .cached_state
                .get::<PresentationFeedbackCachedState>();
            let callbacks = &mut pres_guard.current().callbacks;
            if !callbacks.is_empty() {
                let refresh = Refresh::fixed(Duration::from_nanos(params.refresh_ns as u64));
                for fb in callbacks.drain(..) {
                    fb.presented(
                        params.output,
                        params.presented_at,
                        refresh,
                        params.seq,
                        params.kind,
                    );
                }
            }
        },
        |_, _, &()| true,
    );
}

pub(super) fn complete_frame_presentation(
    state: &mut WaylandState,
    output: &Output,
    frame_time_ms: u32,
    seq: u64,
    kind: wp_presentation_feedback::Kind,
) {
    let presented_at: Duration = Clock::<Monotonic>::new().now().into();
    let refresh_mhz = output
        .current_mode()
        .map(|m| m.refresh.max(1))
        .unwrap_or(60_000);
    let refresh_ns = (1_000_000_000_000u64 / refresh_mhz as u64) as u32;
    let params = PresentationParams {
        output,
        frame_time_ms,
        presented_at,
        refresh_ns,
        seq,
        kind,
    };

    let mut roots = std::mem::take(&mut state.frame_scratch_roots);
    roots.clear();
    for surface in state.xdg_shell_state.toplevel_surfaces() {
        roots.push(surface.wl_surface().clone());
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(surface.wl_surface()) {
            roots.push(popup.wl_surface().clone());
        }
    }
    for out in &state.outputs {
        let map = smithay::desktop::layer_map_for_output(out);
        for ls in map.layers() {
            roots.push(ls.wl_surface().clone());
            for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(ls.wl_surface()) {
                roots.push(popup.wl_surface().clone());
            }
        }
    }
    for x11 in state.x11_surfaces.values() {
        if let Some(surf) = x11.wl_surface() {
            roots.push(surf);
        }
    }
    for x11 in &state.x11_override_redirect {
        if let Some(surf) = x11.wl_surface() {
            roots.push(surf);
        }
    }
    for lock in state.lock_surfaces.values() {
        roots.push(lock.wl_surface().clone());
    }
    if let smithay::input::pointer::CursorImageStatus::Surface(ref cursor_surf) =
        state.cursor_status
    {
        if cursor_surf.alive() {
            roots.push(cursor_surf.clone());
        }
    }

    let mut signaled_clients = std::mem::take(&mut state.frame_scratch_clients);
    signaled_clients.clear();
    for root in &roots {
        complete_surface_tree(root, &params, &mut signaled_clients);
    }
    for client in signaled_clients.drain(..) {
        state.unblock_client_commits(&client);
    }
    roots.clear();
    state.frame_scratch_roots = roots;
    state.frame_scratch_clients = signaled_clients;
}
