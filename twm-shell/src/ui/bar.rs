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
    #[serde(default = "default_close_rect")]
    pub close_button_rect: [i32; 4],
}

fn default_close_rect() -> [i32; 4] {
    [240, 2, 20, 20]
}

impl Default for BarState {
    fn default() -> Self {
        Self::new(1920)
    }
}

impl BarState {
    pub fn new(width: i32) -> Self {
        BarState {
            visible: true,
            geometry: [0, 0, width, crate::config::BAR_HEIGHT as i32],
            widgets: Vec::new(),
            close_button_rect: [width - 25, 2, 22, 20],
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

    /// Return tag indicators 1..9 with active & occupied states.
    pub fn tag_indicators(
        &self,
        active_tags: u32,
        windows: &[crate::WindowEntry],
    ) -> Vec<TagIndicator> {
        (1u32..=crate::config::NUM_TAGS as u32)
            .map(|t| {
                let bit = 1u32 << (t - 1);
                TagIndicator {
                    tag: t,
                    active: (active_tags & bit) != 0,
                    occupied: windows.iter().any(|w| (w.tag & bit) != 0),
                    urgent: false,
                }
            })
            .collect()
    }

    /// Return the dwl layout symbol for a given layout name.
    pub fn layout_symbol(layout_name: &str) -> &'static str {
        match layout_name.trim().to_lowercase().as_str() {
            "tile" | "tiled" | "[]=" => "[]=",
            "float" | "floating" | "><>" => "><>",
            "monocle" | "[m]" => "[M]",
            "grid" | "###" => "###",
            _ => "[]=",
        }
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

/// Right-align bar widgets before the close button.
pub fn widgets_start_x(width: i32, widgets: &[BarWidget]) -> i32 {
    let total_width: i32 = widgets
        .iter()
        .map(|widget| (widget_label(widget).chars().count() as i32 * 6 + 12).max(30))
        .sum();
    (width - 190 - total_width).max(300)
}
