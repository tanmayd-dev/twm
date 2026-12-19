//! Event observer / broadcaster — multi-subscriber fan-out for shell events.
//!
//! Each subscriber gets its own `std::sync::mpsc::Receiver<TwmEvent>`.
//! The `ObserverHub` holds a list of `Sender`s and cleans up stale ones.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------------------
// Event types
// ---------------------------------------------------------------------------

/// Every event the shell can emit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TwmEvent {
    WindowMapped {
        id: u32,
        title: String,
        app_id: String,
        tag: u32,
        geometry: [i32; 4],
    },
    WindowUnmapped {
        id: u32,
    },
    TagChanged {
        previous: u32,
        current: u32,
    },
    FocusChanged {
        id: u32,
        title: String,
    },
    GameModeChanged {
        active: bool,
        reason: String,
        scanout: String,
        direct_scanout: bool,
    },
    BatteryAlert {
        capacity: u32,
        perimeter_border: bool,
    },
    GamepadModeChanged {
        mode: String,
    },
    TabletConfinementChanged {
        confined: bool,
    },
    OverlayChanged {
        name: String,
        visible: bool,
    },
    PopupChanged {
        name: String,
        visible: bool,
    },
    NotificationAdded {
        id: u32,
        app_name: String,
        summary: String,
    },
    AnimationSettled,
}

impl TwmEvent {
    /// Return the event name string (matches subscribe filter names).
    pub fn name(&self) -> &'static str {
        match self {
            TwmEvent::WindowMapped { .. } => "window_mapped",
            TwmEvent::WindowUnmapped { .. } => "window_unmapped",
            TwmEvent::TagChanged { .. } => "tag_changed",
            TwmEvent::FocusChanged { .. } => "focus_changed",
            TwmEvent::GameModeChanged { .. } => "game_mode_changed",
            TwmEvent::BatteryAlert { .. } => "battery_alert",
            TwmEvent::GamepadModeChanged { .. } => "gamepad_mode_changed",
            TwmEvent::TabletConfinementChanged { .. } => "tablet_confinement_changed",
            TwmEvent::OverlayChanged { .. } => "overlay_changed",
            TwmEvent::PopupChanged { .. } => "popup_changed",
            TwmEvent::NotificationAdded { .. } => "notification_added",
            TwmEvent::AnimationSettled => "animation_settled",
        }
    }

    /// Static telemetry counter key (avoids `format!` allocation per broadcast).
    pub fn metric_key(&self) -> &'static str {
        match self {
            TwmEvent::WindowMapped { .. } => "feature.event.window_mapped",
            TwmEvent::WindowUnmapped { .. } => "feature.event.window_unmapped",
            TwmEvent::TagChanged { .. } => "feature.event.tag_changed",
            TwmEvent::FocusChanged { .. } => "feature.event.focus_changed",
            TwmEvent::GameModeChanged { .. } => "feature.event.game_mode_changed",
            TwmEvent::BatteryAlert { .. } => "feature.event.battery_alert",
            TwmEvent::GamepadModeChanged { .. } => "feature.event.gamepad_mode_changed",
            TwmEvent::TabletConfinementChanged { .. } => "feature.event.tablet_confinement_changed",
            TwmEvent::OverlayChanged { .. } => "feature.event.overlay_changed",
            TwmEvent::PopupChanged { .. } => "feature.event.popup_changed",
            TwmEvent::NotificationAdded { .. } => "feature.event.notification_added",
            TwmEvent::AnimationSettled => "feature.event.animation_settled",
        }
    }
}

// ---------------------------------------------------------------------------
// ObserverHub
// ---------------------------------------------------------------------------

/// A subscription handle. The `Receiver` is owned by the subscriber
/// (usually an IPC connection thread).
pub struct Subscription {
    pub rx: std::sync::mpsc::Receiver<Arc<TwmEvent>>,
}

/// Central event broadcaster — holds bounded senders for all active subscribers.
pub struct ObserverHub {
    senders: Mutex<Vec<std::sync::mpsc::SyncSender<Arc<TwmEvent>>>>,
}

impl ObserverHub {
    pub fn new() -> Self {
        ObserverHub {
            senders: Mutex::new(Vec::new()),
        }
    }

    /// Subscribe and get a `Subscription` whose `rx` yields events.
    ///
    /// The channel is bounded (capacity 128) so a slow subscriber does not
    /// block the compositor.
    pub fn subscribe(&self) -> Subscription {
        let (tx, rx) = std::sync::mpsc::sync_channel(128);
        self.senders.lock().unwrap().push(tx);
        Subscription { rx }
    }

    /// Broadcast an event to all current subscribers.
    ///
    /// Removes senders whose receivers have been dropped (disconnected).
    /// Drops events for slow subscribers whose queues are full without removing them.
    pub fn broadcast(&self, event: TwmEvent) {
        let name = event.name();
        crate::telemetry::inc(event.metric_key());
        let shared = Arc::new(event);
        let mut senders = self.senders.lock().unwrap();
        let mut dropped = 0u64;
        senders.retain(|tx| match tx.try_send(Arc::clone(&shared)) {
            Ok(_) => true,
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                dropped += 1;
                true
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
        });
        drop(senders);
        if dropped > 0 {
            crate::telemetry::record_error(
                "observer_dropped",
                &format!("Dropped {dropped} {name} event(s) for slow IPC subscriber"),
            );
        }
    }
}

impl Default for ObserverHub {
    fn default() -> Self {
        Self::new()
    }
}
