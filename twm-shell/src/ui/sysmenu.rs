//! Native twm System Menu overlay (`twm-shell/src/ui/sysmenu.rs`)
//!
//! Centered Unokai-themed compositor overlay triggered via `Super+BackSpace`
//! or `twmctl sysmenu show|hide|toggle`, replacing external `dwl` dmenu scripts.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SysMenuItem {
    pub id: String,
    pub label: String,
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysMenuState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub selected_index: usize,
    pub items: Vec<SysMenuItem>,
}

const DEFAULT_WIDTH: i32 = 420;
const HEADER_HEIGHT: i32 = 44;
const ROW_HEIGHT: i32 = 34;
const FOOTER_HEIGHT: i32 = 28;
const PADDING_X: i32 = 14;

impl Default for SysMenuState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl SysMenuState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let items = vec![
            SysMenuItem {
                id: "lock".into(),
                label: "Lock Session".into(),
                hint: "swaylock / loginctl".into(),
            },
            SysMenuItem {
                id: "reload".into(),
                label: "Hot Reload twm".into(),
                hint: "Reload shell & config".into(),
            },
            SysMenuItem {
                id: "screenshot-region".into(),
                label: "Screenshot (Region)".into(),
                hint: "Area capture + copy".into(),
            },
            SysMenuItem {
                id: "screenshot-screen".into(),
                label: "Screenshot (Screen)".into(),
                hint: "Full screen + copy".into(),
            },
            SysMenuItem {
                id: "toggle-bar".into(),
                label: "Toggle Status Bar".into(),
                hint: "Show / hide top bar".into(),
            },
            SysMenuItem {
                id: "toggle-gamemode".into(),
                label: "Toggle Game Mode".into(),
                hint: "Performance profile".into(),
            },
            SysMenuItem {
                id: "clipmenu".into(),
                label: "Clipboard History".into(),
                hint: "cliphist picker".into(),
            },
            SysMenuItem {
                id: "suspend".into(),
                label: "Suspend (Sleep)".into(),
                hint: "Lock & suspend".into(),
            },
            SysMenuItem {
                id: "hibernate".into(),
                label: "Hibernate".into(),
                hint: "Lock & hibernate".into(),
            },
            SysMenuItem {
                id: "reboot".into(),
                label: "Reboot".into(),
                hint: "systemctl reboot".into(),
            },
            SysMenuItem {
                id: "poweroff".into(),
                label: "Power Off".into(),
                hint: "systemctl poweroff".into(),
            },
            SysMenuItem {
                id: "leave".into(),
                label: "Leave twm".into(),
                hint: "Exit compositor".into(),
            },
        ];
        let mut s = Self {
            visible: false,
            geometry: [0, 0, DEFAULT_WIDTH, 400],
            selected_index: 0,
            items,
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let w = DEFAULT_WIDTH.min((output_w - 40).max(280));
        let total_h = HEADER_HEIGHT + (self.items.len() as i32 * ROW_HEIGHT) + FOOTER_HEIGHT + 8;
        let h = total_h.min((output_h - 40).max(200));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
    }

    pub fn show(&mut self) {
        self.visible = true;
        self.selected_index = 0;
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn toggle(&mut self) {
        if self.visible {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn select_next(&mut self) {
        if !self.items.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.items.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.items.is_empty() {
            self.selected_index = (self.selected_index + self.items.len() - 1) % self.items.len();
        }
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.items
            .get(self.selected_index)
            .map(|item| item.id.as_str())
    }

    pub fn item_at(&self, px: f64, py: f64) -> Option<usize> {
        if !self.visible {
            return None;
        }
        let [mx, my, mw, mh] = self.geometry;
        if px < (mx + PADDING_X) as f64
            || px >= (mx + mw - PADDING_X) as f64
            || py < (my + HEADER_HEIGHT) as f64
            || py >= (my + mh - FOOTER_HEIGHT) as f64
        {
            return None;
        }
        let idx = ((py - (my + HEADER_HEIGHT) as f64) / ROW_HEIGHT as f64).floor() as usize;
        (idx < self.items.len()).then_some(idx)
    }

    pub const fn header_height() -> i32 {
        HEADER_HEIGHT
    }

    pub const fn row_height() -> i32 {
        ROW_HEIGHT
    }

    pub const fn footer_height() -> i32 {
        FOOTER_HEIGHT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysmenu_navigation_and_hit_testing() {
        let mut menu = SysMenuState::new(1920, 1080);
        assert!(!menu.visible);
        menu.show();
        assert!(menu.visible);
        assert_eq!(menu.selected_id(), Some("lock"));
        menu.select_next();
        assert_eq!(menu.selected_id(), Some("reload"));
        menu.select_prev();
        assert_eq!(menu.selected_id(), Some("lock"));
        menu.select_prev();
        assert_eq!(menu.selected_id(), Some("leave"));

        let [mx, my, mw, _] = menu.geometry;
        let hit = menu.item_at((mx + mw / 2) as f64, (my + HEADER_HEIGHT + 10) as f64);
        assert_eq!(hit, Some(0));
    }
}
