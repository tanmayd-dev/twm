//! Tag Grid Switcher overlay (5 free tags + 4 dedicated app tags, keyboard & gamepad navigable).

use serde::{Deserialize, Serialize};

const CELL_W: i32 = 104;
const CELL_H: i32 = 58;
const CELL_GAP: i32 = 10;
const PAD_X: i32 = 18;
const HEADER_H: i32 = 42;
const FOOTER_H: i32 = 28;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagGridState {
    pub visible: bool,
    pub selected_index: usize,
    pub geometry: [i32; 4],
}

impl Default for TagGridState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl TagGridState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let mut s = Self {
            visible: false,
            selected_index: 0,
            geometry: [0, 0, 586, 200],
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn open(&mut self, active_tags: u32, output_w: i32, output_h: i32) {
        self.visible = true;
        // Focus the first currently active tag
        self.selected_index = (0..crate::config::NUM_TAGS)
            .find(|i| (active_tags & (1u32 << i)) != 0)
            .unwrap_or(0);
        self.reposition(output_w, output_h);
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn toggle(&mut self, active_tags: u32, output_w: i32, output_h: i32) {
        if self.visible {
            self.hide();
        } else {
            self.open(active_tags, output_w, output_h);
        }
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let w = PAD_X * 2 + CELL_W * 5 + CELL_GAP * 4;
        let h = HEADER_H + CELL_H * 2 + CELL_GAP + FOOTER_H;
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
    }

    /// Move selection in the 5-top + 4-bottom grid.
    pub fn move_dir(&mut self, dx: i32, dy: i32) {
        let idx = self.selected_index;
        let (mut row, mut col) = if idx < 5 { (0i32, idx as i32) } else { (1i32, (idx - 5) as i32) };
        if dy != 0 {
            row = (row + dy).rem_euclid(2);
            if row == 1 && col > 3 {
                col = 3;
            }
        }
        if dx != 0 {
            let row_len = if row == 0 { 5 } else { 4 };
            col = (col + dx).rem_euclid(row_len);
        }
        self.selected_index = if row == 0 { col as usize } else { (5 + col) as usize };
    }

    pub fn selected_tag_mask(&self) -> u32 {
        1u32 << (self.selected_index.min(crate::config::NUM_TAGS - 1))
    }

    pub fn cell_rect(&self, idx: usize) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        let (row, col) = if idx < 5 { (0, idx as i32) } else { (1, (idx - 5) as i32) };
        let x = gx + PAD_X + col * (CELL_W + CELL_GAP);
        let y = gy + HEADER_H + row * (CELL_H + CELL_GAP);
        [x, y, CELL_W, CELL_H]
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<usize> {
        if !self.visible {
            return None;
        }
        for idx in 0..crate::config::NUM_TAGS {
            let [cx, cy, cw, ch] = self.cell_rect(idx);
            if x >= cx as f64 && x < (cx + cw) as f64 && y >= cy as f64 && y < (cy + ch) as f64 {
                return Some(idx);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_grid_navigation_handles_5_plus_4_layout() {
        let mut grid = TagGridState::new(1920, 1080);
        grid.open(1 << 4, 1920, 1080); // tag 5 (index 4)
        assert_eq!(grid.selected_index, 4);
        grid.move_dir(0, 1); // down from col 4 clamps to col 3 of row 1 (tag 9, index 8)
        assert_eq!(grid.selected_index, 8);
        grid.move_dir(1, 0); // wraps to tag 6 (index 5)
        assert_eq!(grid.selected_index, 5);
        assert_eq!(grid.selected_tag_mask(), 1 << 5);
    }
}
