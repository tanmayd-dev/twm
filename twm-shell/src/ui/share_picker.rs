//! Native Unokai Screen-Share / Capture Target Picker overlay.

use serde::{Deserialize, Serialize};

const PANEL_WIDTH: i32 = 460;
const HEADER_HEIGHT: i32 = 46;
const ROW_HEIGHT: i32 = 34;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareTarget {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharePickerState {
    pub visible: bool,
    pub targets: Vec<ShareTarget>,
    pub selected_index: usize,
    pub geometry: [i32; 4],
    pub last_selected: Option<ShareTarget>,
}

impl Default for SharePickerState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl SharePickerState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let mut s = Self {
            visible: false,
            targets: Vec::new(),
            selected_index: 0,
            geometry: [0, 0, PANEL_WIDTH, 200],
            last_selected: None,
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn open(&mut self, output_name: &str, windows: &[crate::WindowEntry], output_w: i32, output_h: i32) {
        let mut targets = vec![ShareTarget {
            id: format!("output:{output_name}"),
            label: format!("Entire Screen ({output_name})"),
            kind: "output".to_string(),
        }];
        for w in windows {
            let label = if w.title.is_empty() {
                w.app_id.clone()
            } else {
                format!("{} - {}", w.app_id, w.title)
            };
            targets.push(ShareTarget {
                id: format!("window:{}", w.id),
                label,
                kind: "window".to_string(),
            });
        }
        self.targets = targets;
        self.selected_index = 0;
        self.visible = true;
        self.reposition(output_w, output_h);
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let rows = self.targets.len().clamp(1, 8) as i32;
        let w = PANEL_WIDTH.min((output_w - 40).max(280));
        let h = (HEADER_HEIGHT + rows * ROW_HEIGHT + 16).min((output_h - 40).max(160));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.targets.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let cur = self.selected_index as isize;
        self.selected_index = (cur + delta).rem_euclid(len as isize) as usize;
    }

    pub fn confirm(&mut self) -> Option<ShareTarget> {
        let target = self.targets.get(self.selected_index).cloned()?;
        self.last_selected = Some(target.clone());
        self.visible = false;
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_picker_lists_screen_and_windows() {
        let mut sp = SharePickerState::new(1920, 1080);
        let wins = vec![crate::WindowEntry {
            id: 7,
            title: "OBS".into(),
            app_id: "com.obsproject.Studio".into(),
            tag: 1 << 6,
            ..Default::default()
        }];
        sp.open("eDP-1", &wins, 1920, 1080);
        assert_eq!(sp.targets.len(), 2);
        sp.move_selection(1);
        let chosen = sp.confirm().unwrap();
        assert_eq!(chosen.id, "window:7");
    }
}
