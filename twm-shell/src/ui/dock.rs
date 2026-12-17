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
        let mut dock = DockState {
            manual_override: Some(false),
            geometry: [0, 0, 240, DOCK_HEIGHT],
            items: Vec::new(),
        };
        dock.reposition(screen_w, screen_h);
        dock
    }

    /// Recompute centered dock geometry for `tray_count` tray items.
    pub fn reposition_for_tray(&mut self, tray_count: usize, screen_w: i32, screen_h: i32) {
        let slots = tray_count.max(1) as i32;
        let ideal_width = DOCK_PAD_X * 2 + slots * 152;
        let width = ideal_width.clamp(180, screen_w.max(1));
        let height = 56.min(screen_h.max(1));
        let x = ((screen_w - width) / 2).max(0);
        let y = (screen_h - height - DOCK_BOTTOM_MARGIN).max(0);
        self.geometry = [x, y, width, height];
    }

    pub fn tray_slot_rect(&self, index: usize, tray_count: usize) -> Option<[i32; 4]> {
        if index >= tray_count {
            return None;
        }
        let [x, y, width, height] = self.geometry;
        let avail_w = (width - DOCK_PAD_X * 2).max(1);
        let slot_w = (avail_w / tray_count.max(1) as i32).max(1);
        Some([
            x + DOCK_PAD_X + index as i32 * slot_w + 4,
            y + 8,
            (slot_w - 8).max(1),
            (height - 16).max(1),
        ])
    }

    pub fn hit_test_tray(&self, x: f64, y: f64, tray_count: usize) -> Option<usize> {
        (0..tray_count).find(|&idx| {
            let Some([rx, ry, rw, rh]) = self.tray_slot_rect(idx, tray_count) else {
                return false;
            };
            x >= rx as f64 && x < (rx + rw) as f64 && y >= ry as f64 && y < (ry + rh) as f64
        })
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
    fn dock_hidden_by_default_and_layouts_tray_slots() {
        let mut dock = DockState::new(1920, 1080);
        assert!(dock.items.is_empty());
        assert!(!dock.is_visible(0));
        dock.show();
        assert!(dock.is_visible(0));
        dock.reposition_for_tray(2, 1920, 1080);
        let r0 = dock.tray_slot_rect(0, 2).unwrap();
        let r1 = dock.tray_slot_rect(1, 2).unwrap();
        assert!(r0[0] + r0[2] < r1[0]);
        assert_eq!(dock.hit_test_tray((r0[0] + 5) as f64, (r0[1] + 5) as f64, 2), Some(0));
        assert_eq!(dock.hit_test_tray((r1[0] + 5) as f64, (r1[1] + 5) as f64, 2), Some(1));
    }
}
