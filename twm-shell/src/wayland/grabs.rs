//! Interactive pointer grabs for moving and resizing windows.

use smithay::{
    backend::input::ButtonState,
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
        GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData,
        MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    utils::{Logical, Point},
};

use super::WaylandState;

const MIN_WINDOW_WIDTH: i32 = 120;
const MIN_WINDOW_HEIGHT: i32 = 80;

pub struct MoveSurfaceGrab {
    pub start_data: PointerGrabStartData<WaylandState>,
    pub window_id: u32,
    pub initial_window_loc: Point<i32, Logical>,
}

impl PointerGrab<WaylandState> for MoveSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        _focus: Option<(
            <WaylandState as smithay::input::SeatHandler>::PointerFocus,
            Point<f64, Logical>,
        )>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        data.needs_render = true;
        let delta = event.location - self.start_data.location;
        let new_x = self.initial_window_loc.x + delta.x.round() as i32;
        let new_y = self.initial_window_loc.y + delta.y.round() as i32;
        if let Ok(mut shell) = data.shell_state.lock() {
            let min_y = shell.effective_bar_height() as i32;
            if let Some(window) = shell.windows.iter_mut().find(|w| w.id == self.window_id) {
                let geom = window.floating_geometry.unwrap_or(window.geometry);
                let updated = [new_x, new_y.max(min_y), geom[2], geom[3]];
                window.floating = true;
                window.floating_geometry = Some(updated);
                window.geometry = updated;
            }
        }
    }

    fn relative_motion(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        focus: Option<(
            <WaylandState as smithay::input::SeatHandler>::PointerFocus,
            Point<f64, Logical>,
        )>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() && event.state == ButtonState::Released {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
    ) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<WaylandState> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut WaylandState) {
        data.needs_render = true;
        data.reconfigure_windows();
    }
}

pub struct ResizeSurfaceGrab {
    pub start_data: PointerGrabStartData<WaylandState>,
    pub window_id: u32,
    pub edges: ResizeEdge,
    pub initial_geometry: [i32; 4],
}

impl PointerGrab<WaylandState> for ResizeSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        _focus: Option<(
            <WaylandState as smithay::input::SeatHandler>::PointerFocus,
            Point<f64, Logical>,
        )>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        let delta_x = (event.location.x - self.start_data.location.x).round() as i32;
        let delta_y = (event.location.y - self.start_data.location.y).round() as i32;
        let [mut x, mut y, mut w, mut h] = self.initial_geometry;

        let resizes_left = matches!(
            self.edges,
            ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
        );
        let resizes_right = matches!(
            self.edges,
            ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight | ResizeEdge::None
        );
        let resizes_top = matches!(
            self.edges,
            ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
        );
        let resizes_bottom = matches!(
            self.edges,
            ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight | ResizeEdge::None
        );

        if resizes_left {
            let max_shift = (w - MIN_WINDOW_WIDTH).max(0);
            let clamped = delta_x.min(max_shift);
            x += clamped;
            w -= clamped;
        } else if resizes_right {
            w = (w + delta_x).max(MIN_WINDOW_WIDTH);
        }

        if resizes_top {
            let max_shift = (h - MIN_WINDOW_HEIGHT).max(0);
            let clamped = delta_y.min(max_shift);
            y += clamped;
            h -= clamped;
        } else if resizes_bottom {
            h = (h + delta_y).max(MIN_WINDOW_HEIGHT);
        }

        let updated = [x, y, w, h];
        if let Ok(mut shell) = data.shell_state.lock() {
            if let Some(window) = shell.windows.iter_mut().find(|win| win.id == self.window_id) {
                window.floating = true;
                window.floating_geometry = Some(updated);
                window.geometry = updated;
            }
        }
        data.needs_render = true;
        data.reconfigure_windows();
    }

    fn relative_motion(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        focus: Option<(
            <WaylandState as smithay::input::SeatHandler>::PointerFocus,
            Point<f64, Logical>,
        )>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() && event.state == ButtonState::Released {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
    ) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut WaylandState,
        handle: &mut PointerInnerHandle<'_, WaylandState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<WaylandState> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut WaylandState) {
        data.needs_render = true;
        data.reconfigure_windows();
    }
}
