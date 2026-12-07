//! Event observer / broadcaster — multi-subscriber fan-out for shell events.
//!
//! Each subscriber gets its own `std::sync::mpsc::Receiver<TwmEvent>`.
//! The `ObserverHub` holds a list of `Sender`s and cleans up stale ones.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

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
    HotReload {
        status: String,
        duration_ms: u64,
        clients_preserved: u32,
    },
    GamepadModeChanged {
        mode: String,
    },
    TabletConfinementChanged {
        confined: bool,
    },
}

impl TwmEvent {
    /// Return the event name string (matches PLAN.md subscribe filter names).
    pub fn name(&self) -> &'static str {
        match self {
            TwmEvent::WindowMapped { .. } => "window_mapped",
            TwmEvent::WindowUnmapped { .. } => "window_unmapped",
            TwmEvent::TagChanged { .. } => "tag_changed",
            TwmEvent::FocusChanged { .. } => "focus_changed",
            TwmEvent::GameModeChanged { .. } => "game_mode_changed",
            TwmEvent::BatteryAlert { .. } => "battery_alert",
            TwmEvent::HotReload { .. } => "hot_reload",
            TwmEvent::GamepadModeChanged { .. } => "gamepad_mode_changed",
            TwmEvent::TabletConfinementChanged { .. } => "tablet_confinement_changed",
        }
    }
}

// ---------------------------------------------------------------------------
// ObserverHub
// ---------------------------------------------------------------------------

/// A subscription handle. The `Receiver` is owned by the subscriber
/// (usually an IPC connection thread).
pub struct Subscription {
    pub rx: std::sync::mpsc::Receiver<TwmEvent>,
}

/// Central event broadcaster — holds weak senders for all active subscribers.
pub struct ObserverHub {
    senders: Mutex<Vec<std::sync::mpsc::SyncSender<TwmEvent>>>,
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
        crate::telemetry::inc(&format!("feature.event.{}", event.name()));
        let mut senders = self.senders.lock().unwrap();
        let mut dropped = 0u64;
        senders.retain(|tx| match tx.try_send(event.clone()) {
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
                &format!("Dropped {dropped} {} event(s) for slow IPC subscriber", event.name()),
            );
        }
    }
}

impl Default for ObserverHub {
    fn default() -> Self {
        Self::new()
    }
}
