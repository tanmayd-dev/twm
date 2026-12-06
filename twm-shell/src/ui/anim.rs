//! Invisible Micro-Animation & Hover State Engine (`twm-shell/src/ui/anim.rs`)
//!
//! Provides fast, sub-110ms ease-out transitions (window open settle, tag-switch
//! directional micro-nudge, focus border crossfade + bloom, overlay fade/slide,
//! selection highlight glide, and pointer hover/press feedback) that make the
//! compositor feel immediate and cohesive without calling attention to itself.

use std::time::Instant;

/// Cubic ease-out: fast initial velocity with a crisp, zero-overshoot settle.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Quartic ease-out: ultra-snappy micro-settle for small nudges and reveals.
#[inline]
pub fn ease_out_quart(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u * u
}

/// Cubic ease-in: brisk, unobtrusive dismissal.
#[inline]
pub fn ease_in_cubic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    c * c * c
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HoverTarget {
    #[default]
    None,
    BarTag(u32),
    BarLayout,
    BarWidget(usize),
    BarClose,
    DockMenu,
    DockItem(usize),
    SysMenuItem(usize),
    SpotlightItem(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct FadeTransition {
    pub visible: bool,
    pub start_alpha: f32,
    pub started: Option<Instant>,
    pub enter_ms: f32,
    pub exit_ms: f32,
}

impl FadeTransition {
    pub const fn new(initial_visible: bool, enter_ms: f32, exit_ms: f32) -> Self {
        Self {
            visible: initial_visible,
            start_alpha: if initial_visible { 1.0 } else { 0.0 },
            started: None,
            enter_ms,
            exit_ms,
        }
    }

    pub fn sync(&mut self, target_visible: bool, now: Instant, anim_scale: f32) {
        if self.visible == target_visible {
            if let Some(started) = self.started {
                let dur = self.duration_secs(anim_scale);
                if dur <= 0.001 || now.duration_since(started).as_secs_f32() >= dur {
                    self.started = None;
                    self.start_alpha = if target_visible { 1.0 } else { 0.0 };
                }
            }
            return;
        }
        let current = self.alpha(now, anim_scale);
        self.visible = target_visible;
        self.start_alpha = current;
        if anim_scale <= 0.0 {
            self.started = None;
            self.start_alpha = if target_visible { 1.0 } else { 0.0 };
        } else {
            self.started = Some(now);
        }
    }

    #[inline]
    fn duration_secs(&self, anim_scale: f32) -> f32 {
        let base = if self.visible { self.enter_ms } else { self.exit_ms };
        (base * anim_scale / 1000.0).max(0.0)
    }

    /// Returns current alpha in `0.0..=1.0`.
    pub fn alpha(&self, now: Instant, anim_scale: f32) -> f32 {
        let target = if self.visible { 1.0 } else { 0.0 };
        let Some(started) = self.started else {
            return target;
        };
        let dur = self.duration_secs(anim_scale);
        if dur <= 0.001 {
            return target;
        }
        let raw = (now.duration_since(started).as_secs_f32() / dur).clamp(0.0, 1.0);
        let eased = if self.visible {
            ease_out_cubic(raw)
        } else {
            ease_in_cubic(raw)
        };
        lerp(self.start_alpha, target, eased).clamp(0.0, 1.0)
    }

    pub fn is_animating(&self, now: Instant, anim_scale: f32) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let dur = self.duration_secs(anim_scale);
        dur > 0.001 && now.duration_since(started).as_secs_f32() < dur
    }

    pub fn should_draw(&self, now: Instant, anim_scale: f32) -> bool {
        self.visible || self.alpha(now, anim_scale) > 0.01
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SmoothScalar {
    pub value: f32,
    pub target: f32,
    pub start: f32,
    pub started: Option<Instant>,
    pub duration_ms: f32,
}

impl SmoothScalar {
    pub const fn new(initial: f32, duration_ms: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            start: initial,
            started: None,
            duration_ms,
        }
    }

    pub fn set_target(&mut self, next: f32, now: Instant, anim_scale: f32) {
        if (self.target - next).abs() < 0.001 {
            return;
        }
        let cur = self.sample(now, anim_scale);
        self.start = cur;
        self.target = next;
        if anim_scale <= 0.0 {
            self.value = next;
            self.started = None;
        } else {
            self.started = Some(now);
        }
    }

    pub fn snap(&mut self, val: f32) {
        self.value = val;
        self.target = val;
        self.start = val;
        self.started = None;
    }

    pub fn sample(&self, now: Instant, anim_scale: f32) -> f32 {
        let Some(started) = self.started else {
            return self.target;
        };
        let dur = (self.duration_ms * anim_scale / 1000.0).max(0.0);
        if dur <= 0.001 {
            return self.target;
        }
        let raw = (now.duration_since(started).as_secs_f32() / dur).clamp(0.0, 1.0);
        let eased = ease_out_cubic(raw);
        lerp(self.start, self.target, eased)
    }

    pub fn is_animating(&self, now: Instant, anim_scale: f32) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let dur = (self.duration_ms * anim_scale / 1000.0).max(0.0);
        dur > 0.001 && now.duration_since(started).as_secs_f32() < dur
    }

    pub fn prune(&mut self, now: Instant, anim_scale: f32) {
        if !self.is_animating(now, anim_scale) {
            self.value = self.target;
            self.start = self.target;
            self.started = None;
        }
    }
}

/// All transient micro-animation and pointer feedback state for `ShellState`.
#[derive(Debug, Clone)]
pub struct UiAnimations {
    pub initialized: bool,
    pub bar: FadeTransition,
    pub dock: FadeTransition,
    pub spotlight: FadeTransition,
    pub sysmenu: FadeTransition,
    pub radial: FadeTransition,
    pub osk: FadeTransition,
    pub battery_alert: FadeTransition,
    pub window_appear: Vec<(u32, Instant)>,
    pub focus_transition: Option<(u32, u32, Instant)>,
    pub last_focused_id: u32,
    pub sysmenu_sel: SmoothScalar,
    pub spotlight_sel: SmoothScalar,
    pub hover: HoverTarget,
    pub prev_hover: HoverTarget,
    pub hover_at: Option<Instant>,
    pub press: Option<(HoverTarget, Instant)>,
}

impl Default for UiAnimations {
    fn default() -> Self {
        Self {
            initialized: false,
            bar: FadeTransition::new(true, 85.0, 65.0),
            dock: FadeTransition::new(true, 105.0, 75.0),
            spotlight: FadeTransition::new(false, 85.0, 65.0),
            sysmenu: FadeTransition::new(false, 90.0, 65.0),
            radial: FadeTransition::new(false, 75.0, 60.0),
            osk: FadeTransition::new(false, 85.0, 65.0),
            battery_alert: FadeTransition::new(false, 140.0, 100.0),
            window_appear: Vec::new(),
            focus_transition: None,
            last_focused_id: 0,
            sysmenu_sel: SmoothScalar::new(0.0, 60.0),
            spotlight_sel: SmoothScalar::new(0.0, 60.0),
            hover: HoverTarget::None,
            prev_hover: HoverTarget::None,
            hover_at: None,
            press: None,
        }
    }
}

impl UiAnimations {
    /// Normalize configured `animation_ms` (default 110ms) to a dimensionless scale.
    #[inline]
    pub fn scale_from_ms(animation_ms: u64) -> f32 {
        if animation_ms == 0 {
            0.0
        } else {
            (animation_ms as f32 / 110.0).clamp(0.1, 4.0)
        }
    }

    pub fn notify_window_mapped(&mut self, window_id: u32, now: Instant, anim_scale: f32) {
        if anim_scale <= 0.0 {
            return;
        }
        self.window_appear.retain(|(id, _)| *id != window_id);
        self.window_appear.push((window_id, now));
    }

    pub fn set_hover(&mut self, next: HoverTarget, now: Instant, anim_scale: f32) -> bool {
        if self.hover == next {
            return false;
        }
        self.prev_hover = self.hover;
        self.hover = next;
        self.hover_at = (anim_scale > 0.0).then_some(now);
        true
    }

    pub fn trigger_press(&mut self, target: HoverTarget, now: Instant, anim_scale: f32) {
        if anim_scale > 0.0 {
            self.press = Some((target, now));
        }
    }

    /// Synchronize overlay visibility, active tag, focus, and selection targets
    /// with the authoritative shell state, starting transitions automatically.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_state(
        &mut self,
        now: Instant,
        anim_scale: f32,
        bar_wanted: bool,
        dock_wanted: bool,
        spotlight_wanted: bool,
        sysmenu_wanted: bool,
        radial_wanted: bool,
        osk_wanted: bool,
        battery_wanted: bool,
        focused_id: u32,
        sysmenu_selected: usize,
        spotlight_selected: usize,
    ) {
        if !self.initialized {
            self.initialized = true;
            self.bar = FadeTransition::new(bar_wanted, 85.0, 65.0);
            self.dock = FadeTransition::new(dock_wanted, 105.0, 75.0);
            self.spotlight = FadeTransition::new(spotlight_wanted, 85.0, 65.0);
            self.sysmenu = FadeTransition::new(sysmenu_wanted, 90.0, 65.0);
            self.radial = FadeTransition::new(radial_wanted, 75.0, 60.0);
            self.osk = FadeTransition::new(osk_wanted, 85.0, 65.0);
            self.battery_alert = FadeTransition::new(battery_wanted, 140.0, 100.0);
            self.last_focused_id = focused_id;
            self.sysmenu_sel.snap(sysmenu_selected as f32);
            self.spotlight_sel.snap(spotlight_selected as f32);
            return;
        }

        self.bar.sync(bar_wanted, now, anim_scale);
        self.dock.sync(dock_wanted, now, anim_scale);
        self.spotlight.sync(spotlight_wanted, now, anim_scale);
        self.sysmenu.sync(sysmenu_wanted, now, anim_scale);
        self.radial.sync(radial_wanted, now, anim_scale);
        self.osk.sync(osk_wanted, now, anim_scale);
        self.battery_alert.sync(battery_wanted, now, anim_scale);

        if focused_id != self.last_focused_id {
            if anim_scale > 0.0 {
                self.focus_transition = Some((self.last_focused_id, focused_id, now));
            }
            self.last_focused_id = focused_id;
        }

        if sysmenu_wanted {
            self.sysmenu_sel
                .set_target(sysmenu_selected as f32, now, anim_scale);
        } else {
            self.sysmenu_sel.snap(sysmenu_selected as f32);
        }

        if spotlight_wanted {
            self.spotlight_sel
                .set_target(spotlight_selected as f32, now, anim_scale);
        } else {
            self.spotlight_sel.snap(spotlight_selected as f32);
        }

        self.prune(now, anim_scale);
    }

    pub fn prune(&mut self, now: Instant, anim_scale: f32) {
        if anim_scale <= 0.0 {
            self.window_appear.clear();
            self.focus_transition = None;
            self.hover_at = None;
            self.press = None;
            self.sysmenu_sel.prune(now, 0.0);
            self.spotlight_sel.prune(now, 0.0);
            return;
        }
        let appear_dur = 0.085 * anim_scale;
        self.window_appear
            .retain(|(_, started)| now.duration_since(*started).as_secs_f32() < appear_dur);

        if let Some((_, _, started)) = self.focus_transition {
            if now.duration_since(started).as_secs_f32() >= 0.095 * anim_scale {
                self.focus_transition = None;
            }
        }
        if let Some(started) = self.hover_at {
            if now.duration_since(started).as_secs_f32() >= 0.070 * anim_scale {
                self.hover_at = None;
            }
        }
        if let Some((_, started)) = self.press {
            if now.duration_since(started).as_secs_f32() >= 0.090 * anim_scale {
                self.press = None;
            }
        }
        self.sysmenu_sel.prune(now, anim_scale);
        self.spotlight_sel.prune(now, anim_scale);
    }

    pub fn is_active(&self, now: Instant, anim_scale: f32) -> bool {
        if anim_scale <= 0.0 {
            return false;
        }
        self.bar.is_animating(now, anim_scale)
            || self.dock.is_animating(now, anim_scale)
            || self.spotlight.is_animating(now, anim_scale)
            || self.sysmenu.is_animating(now, anim_scale)
            || self.radial.is_animating(now, anim_scale)
            || self.osk.is_animating(now, anim_scale)
            || self.battery_alert.is_animating(now, anim_scale)
            || !self.window_appear.is_empty()
            || self.focus_transition.is_some()
            || self.hover_at.is_some()
            || self.press.is_some()
            || self.sysmenu_sel.is_animating(now, anim_scale)
            || self.spotlight_sel.is_animating(now, anim_scale)
    }

    pub fn has_any_visible_overlay(&self, now: Instant, anim_scale: f32) -> bool {
        self.battery_alert.should_draw(now, anim_scale)
            || self.spotlight.should_draw(now, anim_scale)
            || self.radial.should_draw(now, anim_scale)
            || self.osk.should_draw(now, anim_scale)
            || self.sysmenu.should_draw(now, anim_scale)
    }

    /// Subtle per-window render offset `[dx, dy]` and `alpha` for open settle.
    pub fn window_visual_transform(
        &self,
        window_id: u32,
        now: Instant,
        anim_scale: f32,
    ) -> ([i32; 2], f32) {
        if anim_scale <= 0.0 {
            return ([0, 0], 1.0);
        }
        let mut dy = 0.0f32;
        let mut alpha = 1.0f32;

        if let Some((_, started)) = self.window_appear.iter().find(|(id, _)| *id == window_id) {
            let dur = (0.085 * anim_scale).max(0.001);
            let raw = (now.duration_since(*started).as_secs_f32() / dur).clamp(0.0, 1.0);
            let e = ease_out_quart(raw);
            dy += (1.0 - e) * 6.0;
            alpha *= lerp(0.84, 1.0, e);
        }

        ([0, dy.round() as i32], alpha)
    }

    /// Smoothly interpolated border color for a window, including focus bloom.
    pub fn window_border_color(
        &self,
        window_id: u32,
        focused: bool,
        focused_color: [f32; 4],
        normal_color: [f32; 4],
        now: Instant,
        anim_scale: f32,
    ) -> [f32; 4] {
        let base = if focused { focused_color } else { normal_color };
        if anim_scale <= 0.0 {
            return base;
        }
        let Some((prev_id, new_id, started)) = self.focus_transition else {
            return base;
        };
        let dur = (0.095 * anim_scale).max(0.001);
        let raw = (now.duration_since(started).as_secs_f32() / dur).clamp(0.0, 1.0);
        let e = ease_out_cubic(raw);

        if window_id == new_id && focused {
            // Smoothly rise from normal to focused, with an imperceptible +24% peak bloom
            let bloom = (raw * std::f32::consts::PI).sin() * 0.24;
            std::array::from_fn(|i| {
                let c = lerp(normal_color[i], focused_color[i], e);
                if i < 3 {
                    (c + (1.0 - c) * bloom).clamp(0.0, 1.0)
                } else {
                    c
                }
            })
        } else if window_id == prev_id && !focused {
            std::array::from_fn(|i| lerp(focused_color[i], normal_color[i], e))
        } else {
            base
        }
    }

    /// Hover intensity `0.0..=1.0` for `target`.
    pub fn hover_amount(&self, target: HoverTarget, now: Instant, anim_scale: f32) -> f32 {
        let active = self.hover == target;
        let fading_out = self.prev_hover == target && self.hover != target;
        if !active && !fading_out {
            return 0.0;
        }
        let Some(started) = self.hover_at else {
            return if active { 1.0 } else { 0.0 };
        };
        if anim_scale <= 0.0 {
            return if active { 1.0 } else { 0.0 };
        }
        let dur = (0.070 * anim_scale).max(0.001);
        let raw = (now.duration_since(started).as_secs_f32() / dur).clamp(0.0, 1.0);
        let e = ease_out_cubic(raw);
        if active { e } else { 1.0 - e }
    }

    /// Tactile press pulse `0.0..=1.0` (peaks at 1.0 on click, decays over ~90ms).
    pub fn press_amount(&self, target: HoverTarget, now: Instant, anim_scale: f32) -> f32 {
        let Some((pt, started)) = self.press else {
            return 0.0;
        };
        if pt != target || anim_scale <= 0.0 {
            return 0.0;
        }
        let dur = (0.090 * anim_scale).max(0.001);
        let raw = (now.duration_since(started).as_secs_f32() / dur).clamp(0.0, 1.0);
        1.0 - ease_out_cubic(raw)
    }

    /// Quantized animation bucket for `CachedSurface` cache keys during interactive
    /// hover/press/selection glides (returns `0` when completely idle).
    pub fn interactive_cache_token(&self, now: Instant, anim_scale: f32) -> u64 {
        let mut h = 0u64;
        if self.hover != HoverTarget::None || self.hover_at.is_some() {
            let hover_q = self.hover_at.map_or(10u64, |s| {
                let d = (0.070 * anim_scale.max(0.01)).max(0.001);
                ((now.duration_since(s).as_secs_f32() / d).clamp(0.0, 1.0) * 10.0).round() as u64
            });
            h ^= (hover_q + 1).wrapping_mul(0x9e3779b97f4a7c15);
            h ^= match self.hover {
                HoverTarget::None => 0,
                HoverTarget::BarTag(t) => 100 + t as u64,
                HoverTarget::BarLayout => 200,
                HoverTarget::BarWidget(i) => 300 + i as u64,
                HoverTarget::BarClose => 400,
                HoverTarget::DockMenu => 500,
                HoverTarget::DockItem(i) => 600 + i as u64,
                HoverTarget::SysMenuItem(i) => 700 + i as u64,
                HoverTarget::SpotlightItem(i) => 800 + i as u64,
            };
        }
        if let Some((pt, started)) = self.press {
            let d = (0.090 * anim_scale.max(0.01)).max(0.001);
            let q = ((now.duration_since(started).as_secs_f32() / d).clamp(0.0, 1.0) * 10.0).round()
                as u64;
            h = h.rotate_left(7) ^ (q + 17) ^ match pt {
                HoverTarget::DockMenu => 11,
                HoverTarget::DockItem(i) => 20 + i as u64,
                HoverTarget::BarTag(t) => 40 + t as u64,
                HoverTarget::BarLayout => 60,
                HoverTarget::BarWidget(i) => 70 + i as u64,
                HoverTarget::BarClose => 90,
                _ => 99,
            };
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn fade_transition_interpolates_and_completes() {
        let t0 = Instant::now();
        let mut fade = FadeTransition::new(false, 90.0, 60.0);
        assert_eq!(fade.alpha(t0, 1.0), 0.0);
        assert!(!fade.should_draw(t0, 1.0));

        fade.sync(true, t0, 1.0);
        assert!(fade.is_animating(t0, 1.0));
        assert!(fade.should_draw(t0, 1.0));

        let mid = fade.alpha(t0 + Duration::from_millis(30), 1.0);
        assert!(mid > 0.5 && mid < 1.0, "cubic ease-out should feel fast early: {mid}");

        let end = t0 + Duration::from_millis(100);
        assert!(!fade.is_animating(end, 1.0));
        assert_eq!(fade.alpha(end, 1.0), 1.0);
    }

    #[test]
    fn zero_animation_ms_snaps_immediately() {
        let t0 = Instant::now();
        let mut anim = UiAnimations::default();
        anim.sync_state(t0, 0.0, true, true, false, false, false, false, false, 0, 0, 0);
        anim.sync_state(t0, 0.0, true, true, true, false, false, false, false, 1, 0, 0);
        assert!(!anim.is_active(t0, 0.0));
        assert_eq!(anim.spotlight.alpha(t0, 0.0), 1.0);
    }

    #[test]
    fn micro_animations_cover_window_appear_focus_and_hover() {
        let t0 = Instant::now();
        let mut anim = UiAnimations::default();
        anim.sync_state(t0, 1.0, true, true, false, false, false, false, false, 10, 0, 0);

        // Window map triggers subtle upward settle + alpha ramp
        anim.notify_window_mapped(42, t0, 1.0);
        let (off, alpha) = anim.window_visual_transform(42, t0 + Duration::from_millis(20), 1.0);
        assert!(off[1] >= 0 && off[1] <= 6);
        assert!(alpha > 0.84 && alpha < 1.0);

        // Focus transition interpolates border colors cleanly
        let t1 = t0 + Duration::from_millis(10);
        anim.sync_state(t1, 1.0, true, true, false, false, false, false, false, 20, 0, 0);
        let focused = [0.40, 0.85, 0.94, 1.0];
        let normal = [0.29, 0.28, 0.24, 1.0];
        let c_new = anim.window_border_color(20, true, focused, normal, t1 + Duration::from_millis(20), 1.0);
        assert!(c_new[2] > normal[2]);

        // Hover & press decay cleanly
        assert!(anim.set_hover(HoverTarget::DockMenu, t1, 1.0));
        anim.trigger_press(HoverTarget::DockMenu, t1, 1.0);
        assert!(anim.hover_amount(HoverTarget::DockMenu, t1 + Duration::from_millis(35), 1.0) > 0.3);
        assert!(anim.press_amount(HoverTarget::DockMenu, t1 + Duration::from_millis(20), 1.0) > 0.1);
    }
}
