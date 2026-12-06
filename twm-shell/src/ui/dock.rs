//! Empty-Workspace Dock (`twm-shell/src/ui/dock.rs`)
//!
//! Automatically visible when the active tag has 0 visible client windows.
//! Displays a left-side Menu button (opening the System Menu) and pinned
//! quick-launch applications (Foot Terminal, Zen Browser).
//! Hides smoothly when a window is mapped to the tag.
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

const DOCK_PAD_X: i32 = 10;
const DOCK_PAD_Y: i32 = 10;
const MENU_BUTTON_WIDTH: i32 = 82;
const DIVIDER_GAP: i32 = 14;
const DEFAULT_ITEM_SLOT_WIDTH: i32 = 148;
const DOCK_HEIGHT: i32 = 74;
const DOCK_BOTTOM_MARGIN: i32 = 44;

impl Default for DockState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl DockState {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        let default_items = vec![
            DockItem {
                name: "Foot Terminal".to_string(),
                icon: "💻".to_string(),
                exec: "foot".to_string(),
            },
            DockItem {
                name: "Zen Browser".to_string(),
                icon: "🌐".to_string(),
                exec: "zen-browser".to_string(),
            },
        ];

        let mut dock = DockState {
            manual_override: None,
            geometry: [0, 0, 420, DOCK_HEIGHT],
            items: default_items,
        };
        dock.reposition(screen_w, screen_h);
        dock
    }

    /// Recompute centered dock geometry for the given output size.
    pub fn reposition(&mut self, screen_w: i32, screen_h: i32) {
        let item_count = self.items.len() as i32;
        let ideal_width = DOCK_PAD_X * 2
            + MENU_BUTTON_WIDTH
            + if item_count > 0 {
                DIVIDER_GAP + item_count * DEFAULT_ITEM_SLOT_WIDTH
            } else {
                0
            };
        let width = ideal_width.clamp(120, screen_w.max(1));
        let height = DOCK_HEIGHT.min(screen_h.max(1));
        let x = ((screen_w - width) / 2).max(0);
        let y = (screen_h - height - DOCK_BOTTOM_MARGIN).max(0);
        self.geometry = [x, y, width, height];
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

    /// Geometry of the left-side Menu button `[x, y, w, h]`.
    pub fn menu_button_rect(&self) -> [i32; 4] {
        let [x, y, width, height] = self.geometry;
        let inner_w = (width - DOCK_PAD_X * 2).max(1);
        let menu_w = if self.items.is_empty() {
            inner_w
        } else {
            MENU_BUTTON_WIDTH.min((inner_w / 3).max(48)).min(inner_w)
        };
        [
            x + DOCK_PAD_X,
            y + DOCK_PAD_Y,
            menu_w.max(1),
            (height - DOCK_PAD_Y * 2).max(1),
        ]
    }

    /// X coordinate (in screen space) of the subtle divider between the Menu button and pinned apps.
    pub fn divider_x(&self) -> Option<i32> {
        if self.items.is_empty() {
            return None;
        }
        let [mx, _, mw, _] = self.menu_button_rect();
        Some(mx + mw + DIVIDER_GAP / 2)
    }

    /// Check if pointer coordinates hit the left-side Menu button.
    pub fn is_menu_button_hit(&self, x: f64, y: f64) -> bool {
        let [bx, by, bw, bh] = self.menu_button_rect();
        x >= bx as f64 && x < (bx + bw) as f64 && y >= by as f64 && y < (by + bh) as f64
    }

    /// Return the rendered item index under a pointer location.
    pub fn item_index_at(&self, x: f64, y: f64) -> Option<usize> {
        self.items.iter().enumerate().find_map(|(index, _)| {
            let [x0, y0, width, height] = self.item_rect(index)?;
            (x >= x0 as f64
                && x < (x0 + width) as f64
                && y >= y0 as f64
                && y < (y0 + height) as f64)
                .then_some(index)
        })
    }

    /// Return the rendered item card under a pointer location.
    pub fn item_at(&self, x: f64, y: f64) -> Option<&DockItem> {
        let idx = self.item_index_at(x, y)?;
        self.items.get(idx)
    }

    /// Geometry of the visible card for a pinned dock item.
    pub fn item_rect(&self, index: usize) -> Option<[i32; 4]> {
        if index >= self.items.len() {
            return None;
        }
        let [x, y, width, height] = self.geometry;
        let [_, _, menu_w, _] = self.menu_button_rect();
        let items_start_x = x + DOCK_PAD_X + menu_w + DIVIDER_GAP;
        let avail_w = (x + width - DOCK_PAD_X - items_start_x).max(self.items.len() as i32);
        let slots = self.items.len().max(1) as i32;
        let slot_width = (avail_w / slots).max(1);
        Some([
            items_start_x + index as i32 * slot_width + 4,
            y + DOCK_PAD_Y,
            (slot_width - 8).max(1),
            (height - DOCK_PAD_Y * 2).max(1),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_has_menu_left_and_no_files_pinned() {
        let dock = DockState::new(1920, 1080);
        assert_eq!(dock.items.len(), 2);
        assert_eq!(dock.items[0].exec, "foot");
        assert_eq!(dock.items[1].exec, "zen-browser");
        assert!(!dock.items.iter().any(|i| i.name == "Files" || i.exec == "nautilus"));

        let menu = dock.menu_button_rect();
        let first = dock.item_rect(0).unwrap();
        let second = dock.item_rect(1).unwrap();
        assert!(menu[0] + menu[2] < first[0], "menu button must sit cleanly to the left of pinned items");
        assert!(first[0] + first[2] < second[0]);

        assert!(dock.is_menu_button_hit((menu[0] + 10) as f64, (menu[1] + 10) as f64));
        assert!(!dock.is_menu_button_hit((first[0] + 10) as f64, (first[1] + 10) as f64));
        assert_eq!(
            dock.item_at((first[0] + 10) as f64, (first[1] + 10) as f64)
                .map(|i| i.exec.as_str()),
            Some("foot")
        );
    }
}
