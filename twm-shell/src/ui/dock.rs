//! Empty-Workspace Dock (`twm-shell/src/ui/dock.rs`)
//!
//! Automatically visible when the active tag has 0 visible client windows.
//! Displays quick-launch application icons and labels (e.g. Foot Terminal, Zen Browser, Files).
//! Hides or fades when a window is mapped to the tag.
//! Also manually controllable via IPC: `twmctl dock show|hide`.

use serde::{Deserialize, Serialize};

/// Quick-launch item displayed in the dock.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DockItem {
    pub name: String,
    pub icon: String,
    pub exec: String,
}

/// State of the empty-workspace dock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockState {
    /// Manual override: Some(true) = forced show, Some(false) = forced hide, None = automatic
    pub manual_override: Option<bool>,
    /// Centered rectangular geometry [x, y, width, height]
    pub geometry: [i32; 4],
    /// Quick-launch applications
    pub items: Vec<DockItem>,
}

impl Default for DockState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl DockState {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        let width = 560;
        let height = 80;
        let x = (screen_w - width) / 2;
        let y = screen_h - height - 48; // Centered near bottom

        let default_items = vec![
            DockItem {
                name: "Foot Terminal".to_string(),
                icon: "💻".to_string(),
                exec: "footclient".to_string(),
            },
            DockItem {
                name: "Zen Browser".to_string(),
                icon: "🌐".to_string(),
                exec: "zen-browser".to_string(),
            },
            DockItem {
                name: "Files".to_string(),
                icon: "📁".to_string(),
                exec: "nautilus".to_string(),
            },
        ];

        DockState {
            manual_override: None,
            geometry: [x, y, width, height],
            items: default_items,
        }
    }

    /// Whether the dock is currently visible given the number of visible windows.
    pub fn is_visible(&self, visible_windows_count: usize) -> bool {
        match self.manual_override {
            Some(forced) => forced,
            None => visible_windows_count == 0,
        }
    }

    /// Force dock visibility via IPC.
    pub fn show(&mut self) {
        self.manual_override = Some(true);
    }

    /// Force dock hidden via IPC.
    pub fn hide(&mut self) {
        self.manual_override = Some(false);
    }

    /// Toggle dock visibility.
    pub fn toggle(&mut self, visible_windows_count: usize) {
        if self.is_visible(visible_windows_count) {
            self.hide();
        } else {
            self.show();
        }
    }

    /// Reset to automatic visibility based on window count.
    pub fn reset_auto(&mut self) {
        self.manual_override = None;
    }

    /// Return the rendered item card under a pointer location.
    pub fn item_at(&self, x: f64, y: f64) -> Option<&DockItem> {
        self.items.iter().enumerate().find_map(|(index, item)| {
            let [x0, y0, width, height] = self.item_rect(index)?;
            (x >= x0 as f64
                && x < (x0 + width) as f64
                && y >= y0 as f64
                && y < (y0 + height) as f64)
                .then_some(item)
        })
    }

    /// Geometry of the visible card for a dock item.
    pub fn item_rect(&self, index: usize) -> Option<[i32; 4]> {
        if index >= self.items.len() {
            return None;
        }
        let [x, y, width, height] = self.geometry;
        let slots = self.items.len().max(1) as i32;
        let slot_width = (width - 20).max(slots) / slots;
        Some([
            x + 10 + index as i32 * slot_width + 4,
            y + 10,
            (slot_width - 8).max(1),
            (height - 20).max(1),
        ])
    }
}
