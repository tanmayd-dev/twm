//! Integrated status bar (`twm-shell/src/ui/bar.rs`)
//!
//! Rendered at the top of the output (`geometry: [0, 0, width, 24]`).
//! Displays:
//! - Tag indicators (1..9): visual distinction for active tags and occupied tags.
//! - Current layout symbol (`[]=`, `><>`, `[M]`, `###`).
//! - Focused window title with native `[X]` close button.
//! - Dynamic custom widgets pushed via IPC (`bar_push_widget`).
//! - System status area (clock, battery, power-mode).

use serde::{Deserialize, Serialize};

/// Custom widget pushed dynamically to the status bar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BarWidget {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click: Option<String>,
}

/// Tag indicator state for the bar
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TagIndicator {
    pub tag: u32,
    pub active: bool,
    pub occupied: bool,
    pub urgent: bool,
}

/// State of the integrated status bar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarState {
    pub visible: bool,
    pub geometry: [i32; 4], // [x, y, w, h]
    pub widgets: Vec<BarWidget>,
    #[serde(default)]
    pub tray_items: Vec<crate::wayland::tray_dbus::TrayItem>,
    #[serde(default = "default_close_rect")]
    pub close_button_rect: [i32; 4],
}

fn default_close_rect() -> [i32; 4] {
    [240, 0, 25, crate::config::BAR_HEIGHT as i32]
}

impl Default for BarState {
    fn default() -> Self {
        Self::new(1920)
    }
}

impl BarState {
    pub fn close_button_rect_for(width: i32, bar_height: i32) -> [i32; 4] {
        [width - 25, 0, 25, bar_height]
    }

    pub fn new(width: i32) -> Self {
        let bar_height = crate::config::BAR_HEIGHT as i32;
        BarState {
            visible: true,
            geometry: [0, 0, width, bar_height],
            widgets: Vec::new(),
            tray_items: Vec::new(),
            close_button_rect: Self::close_button_rect_for(width, bar_height),
        }
    }

    /// Push or update a custom widget in the right status area.
    pub fn push_widget(&mut self, widget: BarWidget) {
        if let Some(existing) = self.widgets.iter_mut().find(|w| w.id == widget.id) {
            *existing = widget;
        } else {
            self.widgets.push(widget);
        }
    }

    /// Remove a widget by id.
    pub fn remove_widget(&mut self, id: &str) -> bool {
        let initial_len = self.widgets.len();
        self.widgets.retain(|w| w.id != id);
        self.widgets.len() != initial_len
    }

    /// Return tag indicators 1..9 with active & occupied states (single pass over windows).
    pub fn tag_indicators(
        &self,
        active_tags: u32,
        windows: &[crate::WindowEntry],
    ) -> Vec<TagIndicator> {
        let occupied_mask = windows.iter().fold(0u32, |acc, w| acc | w.tag);
        (1u32..=crate::config::NUM_TAGS as u32)
            .map(|t| {
                let bit = 1u32 << (t - 1);
                TagIndicator {
                    tag: t,
                    active: (active_tags & bit) != 0,
                    occupied: (occupied_mask & bit) != 0,
                    urgent: false,
                }
            })
            .collect()
    }

    /// Return tag indicators visible in the bar: only free tags (1..=5) are
    /// displayed in the bar; tags 6..=9 are hidden from the bar and accessed via bindings.
    pub fn visible_tag_indicators(
        &self,
        active_tags: u32,
        windows: &[crate::WindowEntry],
    ) -> Vec<TagIndicator> {
        let occupied_mask = windows.iter().fold(0u32, |acc, w| acc | w.tag);
        (1u32..=crate::config::FREE_TAGS)
            .map(|t| {
                let bit = 1u32 << (t - 1);
                TagIndicator {
                    tag: t,
                    active: (active_tags & bit) != 0,
                    occupied: (occupied_mask & bit) != 0,
                    urgent: false,
                }
            })
            .collect()
    }

    /// Return the dwl layout symbol for a given layout name.
    pub fn layout_symbol(_layout_name: &str) -> &'static str {
        "[]="
    }

    /// Check if coordinates (e.g. from mouse click) hit the native [X] close button.
    pub fn is_close_button_hit(&self, x: f64, y: f64) -> bool {
        let [bx, by, bw, bh] = self.close_button_rect;
        x >= bx as f64 && x < (bx + bw) as f64 && y >= by as f64 && y < (by + bh) as f64
    }
}

/// The exact label shown for a bar widget.
pub fn widget_label(widget: &BarWidget) -> String {
    widget.icon.as_deref().unwrap_or("").to_owned() + &widget.text
}

/// Character count of the exact label shown for a bar widget (zero allocations).
#[inline]
pub fn widget_label_char_len(widget: &BarWidget) -> usize {
    widget.icon.as_deref().map_or(0, |s| s.chars().count()) + widget.text.chars().count()
}

/// Right-align bar widgets before the close button.
pub fn widgets_start_x(width: i32, widgets: &[BarWidget]) -> i32 {
    let total_width: i32 = widgets
        .iter()
        .map(|widget| {
            let box_w = (widget_label_char_len(widget) as i32 * 6 + 12).max(28);
            box_w + 4
        })
        .sum();
    (width - 34 - total_width).max(300)
}

/// Geometry of a bar tag pill `[x, y, w, h]` for 0-based `index` (`0..9`).
pub fn tag_pill_rect(bar_height: i32, index: usize) -> [i32; 4] {
    let tag_y = ((bar_height - 18) / 2).max(1);
    [6 + index as i32 * 24, tag_y, 20, 18]
}

/// Geometry of the bar layout symbol pill `[x, y, w, h]`.
pub fn layout_pill_rect(bar_height: i32) -> [i32; 4] {
    let tag_y = ((bar_height - 18) / 2).max(1);
    [132, tag_y, 38, 18]
}

/// Exact pixel rectangles `[x, y, w, h]` for each visible status widget in the bar.
pub fn widget_rects(width: i32, bar_height: i32, widgets: &[BarWidget]) -> Vec<(usize, [i32; 4])> {
    let tag_y = ((bar_height - 18) / 2).max(1);
    let mut x = widgets_start_x(width, widgets);
    let mut out = Vec::with_capacity(widgets.len());
    for (idx, widget) in widgets.iter().enumerate() {
        let label_len = widget_label_char_len(widget) as i32;
        let box_w = (label_len * 6 + 12).max(28);
        if x + box_w > width - 32 {
            break;
        }
        out.push((idx, [x, tag_y, box_w, 18]));
        x += box_w + 4;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_button_is_flush_with_top_right_screen_corner() {
        let bar = BarState::new(1920);
        assert_eq!(bar.close_button_rect, [1920 - 25, 0, 25, 24]);
        assert!(bar.is_close_button_hit(1919.0, 0.0));
        assert!(bar.is_close_button_hit(1919.9, 0.0));
        assert!(bar.is_close_button_hit(1895.0, 23.0));
        assert!(!bar.is_close_button_hit(1894.0, 0.0));
        assert!(!bar.is_close_button_hit(1919.0, 24.0));
    }
}
