//! Native idle policy engine (dim -> DPMS off -> lock -> suspend).

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Instant;

/// Monotonic millisecond timestamp (never jumps on wall-clock/NTP changes or during suspend).
/// Always returns >= 1 so `0` can remain the uninitialized sentinel.
pub fn monotonic_now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    (start.elapsed().as_millis() as u64).saturating_add(1)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdleActions {
    pub dim: bool,
    pub undim: bool,
    pub dpms_off: bool,
    pub dpms_on: bool,
    pub lock: bool,
    pub suspend: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdlePolicyState {
    pub dim_secs: u64,
    pub dpms_secs: u64,
    pub lock_secs: u64,
    pub suspend_secs: u64,
    pub dimmed: bool,
    pub dpms_off: bool,
    pub lock_triggered: bool,
    pub suspend_triggered: bool,
    pub inhibited: bool,
    #[serde(default)]
    pub keep_awake: bool,
    #[serde(skip)]
    pub last_activity_ms: u64,
    #[serde(skip)]
    pub saved_brightness: Option<u32>,
    #[serde(skip)]
    pub manual_dpms_off: bool,
    #[serde(skip)]
    pub pending_dpms_off: bool,
    #[serde(skip)]
    pub dpms_grace_until_ms: u64,
}

impl Default for IdlePolicyState {
    fn default() -> Self {
        Self {
            dim_secs: crate::config::IDLE_DIM_SECS,
            dpms_secs: crate::config::IDLE_DPMS_SECS,
            lock_secs: crate::config::IDLE_LOCK_SECS,
            suspend_secs: crate::config::IDLE_SUSPEND_SECS,
            dimmed: false,
            dpms_off: false,
            lock_triggered: false,
            suspend_triggered: false,
            inhibited: false,
            keep_awake: false,
            last_activity_ms: 0,
            saved_brightness: None,
            manual_dpms_off: false,
            pending_dpms_off: false,
            dpms_grace_until_ms: 0,
        }
    }
}

impl IdlePolicyState {
    pub fn is_inhibited(&self) -> bool {
        self.inhibited || self.keep_awake
    }

    pub fn toggle_keep_awake(&mut self, now_ms: u64) -> bool {
        self.keep_awake = !self.keep_awake;
        self.last_activity_ms = now_ms;
        self.lock_triggered = false;
        self.suspend_triggered = false;
        self.keep_awake
    }

    pub fn trigger_screen_off(&mut self, now_ms: u64) {
        self.dpms_off = true;
        self.manual_dpms_off = true;
        self.pending_dpms_off = true;
        self.dpms_grace_until_ms = now_ms.saturating_add(400);
    }

    pub fn record_activity(&mut self, now_ms: u64) -> IdleActions {
        if self.dpms_off && now_ms < self.dpms_grace_until_ms {
            return IdleActions::default();
        }
        self.last_activity_ms = now_ms;
        self.lock_triggered = false;
        self.suspend_triggered = false;
        self.manual_dpms_off = false;
        self.dpms_grace_until_ms = 0;
        let mut actions = IdleActions::default();
        if self.dimmed {
            self.dimmed = false;
            actions.undim = true;
        }
        if self.dpms_off {
            self.dpms_off = false;
            actions.dpms_on = true;
        }
        actions
    }

    pub fn tick(&mut self, now_ms: u64) -> IdleActions {
        let mut actions = IdleActions::default();
        if self.pending_dpms_off {
            self.pending_dpms_off = false;
            self.dpms_off = true;
            actions.dpms_off = true;
            return actions;
        }
        if self.is_inhibited() && !self.manual_dpms_off {
            // Keep activity fresh while inhibited so lifting the inhibitor
            // starts a full countdown instead of immediately dimming/sleeping.
            self.last_activity_ms = now_ms;
            self.lock_triggered = false;
            self.suspend_triggered = false;
            if self.dimmed {
                self.dimmed = false;
                actions.undim = true;
            }
            if self.dpms_off {
                self.dpms_off = false;
                actions.dpms_on = true;
            }
            return actions;
        }
        if self.last_activity_ms == 0 || now_ms < self.last_activity_ms {
            self.last_activity_ms = now_ms;
            return actions;
        }
        let idle_secs = (now_ms - self.last_activity_ms) / 1000;

        if self.dim_secs > 0 && !self.dimmed && idle_secs >= self.dim_secs {
            self.dimmed = true;
            actions.dim = true;
        }
        if self.dpms_secs > 0 && !self.dpms_off && idle_secs >= self.dpms_secs {
            self.dpms_off = true;
            actions.dpms_off = true;
        }
        if self.lock_secs > 0 && !self.lock_triggered && idle_secs >= self.lock_secs {
            self.lock_triggered = true;
            actions.lock = true;
        }

        // Sleep must verify that all enabled prior idle stages are already active
        // (not bypassed or triggered in the same tick via a sudden jump).
        let dim_ok = self.dim_secs == 0 || (self.dimmed && !actions.dim);
        let dpms_ok = self.dpms_secs == 0 || (self.dpms_off && !actions.dpms_off);
        let lock_ok = self.lock_secs == 0 || (self.lock_triggered && !actions.lock);

        if self.suspend_secs > 0
            && !self.suspend_triggered
            && idle_secs >= self.suspend_secs
            && dim_ok
            && dpms_ok
            && lock_ok
        {
            self.suspend_triggered = true;
            actions.suspend = true;
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_policy_progresses_and_resets_on_activity() {
        let mut idle = IdlePolicyState {
            dim_secs: 60,
            dpms_secs: 120,
            lock_secs: 180,
            suspend_secs: 300,
            ..Default::default()
        };
        assert_eq!(idle.tick(10_000), IdleActions::default());
        let a1 = idle.tick(70_000);
        assert!(a1.dim && !a1.dpms_off && !a1.lock && !a1.suspend);
        let a2 = idle.tick(130_000);
        assert!(a2.dpms_off && !a2.lock && !a2.suspend);
        let a3 = idle.tick(190_000);
        assert!(a3.lock && !a3.suspend);
        let a4 = idle.tick(310_000);
        assert!(a4.suspend);
        let wake = idle.record_activity(311_000);
        assert!(wake.undim && wake.dpms_on);
        assert!(!idle.dimmed && !idle.dpms_off && !idle.lock_triggered && !idle.suspend_triggered);
    }

    #[test]
    fn inhibitor_and_keep_awake_reset_countdown_and_wake_display() {
        let mut idle = IdlePolicyState {
            dim_secs: 180,
            dpms_secs: 300,
            lock_secs: 600,
            suspend_secs: 900,
            ..Default::default()
        };
        assert_eq!(idle.tick(1_000), IdleActions::default());
        let a1 = idle.tick(181_000);
        assert!(a1.dim);

        // Enabling keep_awake while dimmed wakes display and prevents sleep.
        idle.keep_awake = true;
        let a2 = idle.tick(1_200_000);
        assert!(a2.undim && !a2.suspend);

        // Disabling keep_awake must NOT immediately trigger dim/dpms/lock/suspend.
        idle.keep_awake = false;
        let a3 = idle.tick(1_201_000);
        assert_eq!(a3, IdleActions::default());
    }

    #[test]
    fn suspend_requires_prior_stages_to_be_active() {
        let mut idle = IdlePolicyState {
            dim_secs: 180,
            dpms_secs: 300,
            lock_secs: 600,
            suspend_secs: 900,
            ..Default::default()
        };
        assert_eq!(idle.tick(1_000), IdleActions::default());
        // Sudden jump past suspend_secs triggers dim/dpms/lock first, NOT suspend in same tick.
        let jump = idle.tick(1_000_000);
        assert!(jump.dim && jump.dpms_off && jump.lock && !jump.suspend);
        // Next tick sees all prior stages active and then allows suspend.
        let next = idle.tick(1_001_000);
        assert!(next.suspend);
    }

    #[test]
    fn manual_screen_off_stays_off_during_grace_and_wakes_on_later_activity() {
        let mut idle = IdlePolicyState {
            keep_awake: true,
            ..Default::default()
        };
        idle.trigger_screen_off(1_000);
        let a1 = idle.tick(1_016);
        assert!(a1.dpms_off);

        // Inhibitor must not auto-wake manual screen-off.
        let a2 = idle.tick(1_050);
        assert!(!a2.dpms_on);

        // Immediate key/button release within 400ms grace does not wake.
        let release = idle.record_activity(1_120);
        assert!(!release.dpms_on);
        assert!(idle.dpms_off);

        // Activity after grace period wakes the display.
        let wake = idle.record_activity(1_500);
        assert!(wake.dpms_on);
        assert!(!idle.dpms_off);
    }
}
