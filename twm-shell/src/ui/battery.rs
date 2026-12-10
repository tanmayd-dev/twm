//! Low-battery perimeter alert (`twm-shell/src/ui/battery.rs`)
//!
//! When battery capacity drops below 15% and is discharging, activates a 2px
//! solid red border (`#FF2020`) along the entire perimeter of the screen output (`[0, 0, width, height]`).
//! Immediately dismisses when battery state switches to charging or capacity >= 15%.
//! Controllable via `twmctl mock battery <percent> [charging|discharging]`.

use serde::{Deserialize, Serialize};

/// Battery charging vs discharging state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryChargeState {
    Charging,
    Discharging,
}

impl std::str::FromStr for BatteryChargeState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "charging" | "charge" => Ok(BatteryChargeState::Charging),
            "discharging" | "discharge" => Ok(BatteryChargeState::Discharging),
            other => Err(format!("Unknown battery charge state: {other}")),
        }
    }
}

/// Perimeter border configuration and active state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatteryPerimeterBorder {
    pub active: bool,
    pub thickness_px: u32,
    pub color: String,
}

/// Overall battery state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryState {
    pub percent: u32,
    pub state: BatteryChargeState,
    pub perimeter_border: BatteryPerimeterBorder,
}

impl Default for BatteryState {
    fn default() -> Self {
        Self::new()
    }
}

impl BatteryState {
    pub fn new() -> Self {
        BatteryState {
            percent: 100,
            state: BatteryChargeState::Discharging,
            perimeter_border: BatteryPerimeterBorder {
                active: false,
                thickness_px: crate::config::BATTERY_ALERT_THICKNESS,
                color: "#FF2020".to_string(),
            },
        }
    }

    /// Update battery percentage and charging state.
    ///
    /// Returns `true` if the perimeter border active state changed.
    pub fn update(&mut self, percent: u32, state: BatteryChargeState) -> bool {
        self.percent = percent;
        self.state = state;

        let should_alert = percent < crate::config::BATTERY_ALERT_THRESHOLD
            && state == BatteryChargeState::Discharging;

        let changed = self.perimeter_border.active != should_alert;
        self.perimeter_border.active = should_alert;
        changed
    }

    /// Check if perimeter alert is currently active.
    pub fn is_alert_active(&self) -> bool {
        self.perimeter_border.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_battery_alert_thresholds() {
        let mut b = BatteryState::new();
        assert!(!b.is_alert_active());

        // Drops to 14% discharging -> alert turns on (< 15%)
        let changed = b.update(14, BatteryChargeState::Discharging);
        assert!(changed);
        assert!(b.is_alert_active());

        // Still 14%, but plugged in (charging) -> alert immediately dismisses
        let changed = b.update(14, BatteryChargeState::Charging);
        assert!(changed);
        assert!(!b.is_alert_active());

        // Unplugged again at 10% -> alert turns back on
        b.update(10, BatteryChargeState::Discharging);
        assert!(b.is_alert_active());

        // Charged up to 20% discharging -> alert dismisses (>= 15%)
        b.update(20, BatteryChargeState::Discharging);
        assert!(!b.is_alert_active());
    }
}
