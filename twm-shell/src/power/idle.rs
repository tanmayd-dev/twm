//! Native idle policy engine (dim -> DPMS off -> lock -> suspend).

use serde::{Deserialize, Serialize};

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
    #[serde(skip)]
    pub last_activity_ms: u64,
    #[serde(skip)]
    pub saved_brightness: Option<u32>,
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
            last_activity_ms: 0,
            saved_brightness: None,
        }
    }
}

impl IdlePolicyState {
    pub fn record_activity(&mut self, now_ms: u64) -> IdleActions {
        self.last_activity_ms = now_ms;
        self.lock_triggered = false;
        self.suspend_triggered = false;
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
        if self.inhibited {
            return actions;
        }
        if self.last_activity_ms == 0 {
            self.last_activity_ms = now_ms;
            return actions;
        }
        let idle_secs = now_ms.saturating_sub(self.last_activity_ms) / 1000;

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
        if self.suspend_secs > 0 && !self.suspend_triggered && idle_secs >= self.suspend_secs {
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
            lock_secs: 120,
            suspend_secs: 300,
            ..Default::default()
        };
        assert_eq!(idle.tick(10_000), IdleActions::default());
        let a1 = idle.tick(70_000);
        assert!(a1.dim && !a1.dpms_off);
        let a2 = idle.tick(130_000);
        assert!(a2.dpms_off && a2.lock && !a2.suspend);
        let wake = idle.record_activity(131_000);
        assert!(wake.undim && wake.dpms_on);
        assert!(!idle.dimmed && !idle.dpms_off);
    }
}
