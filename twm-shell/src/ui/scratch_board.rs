//! Right-side persisted Notes & Sketch card (`twm-shell/src/ui/scratch_board.rs`)
//!
//! Mirrors Wordle on the left: starts hidden off-screen to the right and slides in
//! on `Left Arrow` on a blank wallpaper. Two tabs switched via `Tab`:
//! 1. `NOTES` — keyboard-first markdown scratchpad persisted to `~/.local/share/twm/notes.md`
//!    (`Ctrl+O` opens the same file in `tim`).
//! 2. `SKETCH` — fixed-size freehand / rect / line canvas persisted as a single PNG
//!    at `~/.local/share/twm/sketch.png` (bounded disk size, zero DB).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Instant;

pub const BOARD_WIDTH: i32 = 380;
pub const BOARD_HEIGHT: i32 = 524;
pub const BOARD_MARGIN_RIGHT: i32 = 56;
pub const REVEAL_ANIM_MS: f32 = 260.0;

pub const CANVAS_PAD_X: i32 = 20;
pub const CANVAS_TOP: i32 = 72;
pub const CANVAS_W: usize = (BOARD_WIDTH - CANVAS_PAD_X * 2) as usize; // 340
pub const CANVAS_H: usize = (BOARD_HEIGHT - CANVAS_TOP - 40) as usize; // 412

pub const PALETTE: [[u8; 4]; 4] = [
    [0xf8, 0xf8, 0xf2, 0xff], // cream
    [0x8b, 0xe9, 0xfd, 0xff], // cyan
    [0x50, 0xfa, 0x7b, 0xff], // green
    [0xff, 0x79, 0xc6, 0xff], // pink
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoardTab {
    Notes,
    Sketch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SketchTool {
    Pen,
    Rect,
    Arrow,
}

impl SketchTool {
    pub fn label(self) -> &'static str {
        match self {
            SketchTool::Pen => "PEN",
            SketchTool::Rect => "BOX",
            SketchTool::Arrow => "ARR",
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("twm")
}

pub fn notes_path() -> PathBuf {
    data_dir().join("notes.md")
}

pub fn sketch_path() -> PathBuf {
    data_dir().join("sketch.png")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScratchBoardState {
    pub visible: bool,
    pub focused: bool,
    pub geometry: [i32; 4],
    pub tab: BoardTab,
    pub tool: SketchTool,
    pub color_idx: usize,
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub notes_dirty: bool,
    pub sketch_dirty: bool,
    /// Bumped every time the canvas pixels change so the renderer cache invalidates.
    pub sketch_version: u64,
    #[serde(skip)]
    pub loaded: bool,
    #[serde(skip)]
    pub canvas: Vec<u8>,
    #[serde(skip)]
    pub undo_canvas: Option<Vec<u8>>,
    #[serde(skip)]
    pub drawing: bool,
    #[serde(skip)]
    pub drag_start: Option<(i32, i32)>,
    #[serde(skip)]
    pub drag_last: Option<(i32, i32)>,
    #[serde(skip)]
    pub preview_base: Option<Vec<u8>>,
    #[serde(skip)]
    pub reveal_started_at: Option<Instant>,
}

impl Default for ScratchBoardState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl ScratchBoardState {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        let mut s = Self {
            visible: false,
            focused: false,
            geometry: [0, 0, BOARD_WIDTH, BOARD_HEIGHT],
            tab: BoardTab::Notes,
            tool: SketchTool::Pen,
            color_idx: 0,
            lines: vec![String::new()],
            cursor_row: 0,
            cursor_col: 0,
            notes_dirty: false,
            sketch_dirty: false,
            sketch_version: 1,
            loaded: false,
            canvas: Vec::new(),
            undo_canvas: None,
            drawing: false,
            drag_start: None,
            drag_last: None,
            preview_base: None,
            reveal_started_at: None,
        };
        s.reposition(screen_w, screen_h);
        s
    }

    pub fn reposition(&mut self, screen_w: i32, screen_h: i32) {
        let bar_h = crate::config::BAR_HEIGHT as i32;
        let usable_h = (screen_h - bar_h).max(1);
        let x = (screen_w - BOARD_WIDTH - BOARD_MARGIN_RIGHT).max(0);
        let y = (bar_h + (usable_h - BOARD_HEIGHT) / 2).max(bar_h + 8);
        self.geometry = [x, y, BOARD_WIDTH, BOARD_HEIGHT];
    }

    pub fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        // Load notes.md
        if let Ok(text) = std::fs::read_to_string(notes_path()) {
            let loaded_lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
            self.lines = if loaded_lines.is_empty() {
                vec![String::new()]
            } else {
                loaded_lines
            };
            self.cursor_row = self.lines.len().saturating_sub(1);
            self.cursor_col = self.lines[self.cursor_row].len();
        }
        // Load sketch.png or initialize transparent canvas
        self.canvas = vec![0u8; CANVAS_W * CANVAS_H * 4];
        if let Ok(bytes) = std::fs::read(sketch_path()) {
            if let Some((dw, dh, rgba)) = crate::ui::render::png_decode::decode_png_rgba(&bytes) {
                if dw as usize == CANVAS_W && dh as usize == CANVAS_H && rgba.len() == self.canvas.len() {
                    self.canvas = rgba;
                }
            }
        }
        self.sketch_version = self.sketch_version.wrapping_add(1);
    }

    pub fn save_notes(&mut self) {
        if !self.notes_dirty {
            return;
        }
        let path = notes_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let content = self.lines.join("\n");
        if std::fs::write(&path, content).is_ok() {
            self.notes_dirty = false;
        }
    }

    pub fn save_sketch(&mut self) {
        if !self.sketch_dirty || self.canvas.len() != CANVAS_W * CANVAS_H * 4 {
            return;
        }
        let path = sketch_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if crate::ui::render::png::write_png_rgba(
            CANVAS_W as u32,
            CANVAS_H as u32,
            &self.canvas,
            &path,
        )
        .is_ok()
        {
            self.sketch_dirty = false;
        }
    }

    pub fn save_all(&mut self) {
        self.save_notes();
        self.save_sketch();
    }

    pub fn show(&mut self) {
        self.ensure_loaded();
        if !self.visible {
            self.visible = true;
            self.reveal_started_at = Some(Instant::now());
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.save_all();
            self.drawing = false;
            self.drag_start = None;
            self.drag_last = None;
            self.preview_base = None;
            self.visible = false;
            self.focused = false;
            self.reveal_started_at = Some(Instant::now());
        }
    }

    pub fn toggle(&mut self) {
        if self.visible {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn reveal_and_focus(&mut self) {
        self.show();
        self.focused = true;
    }

    pub fn reveal_progress(&self, now: Instant) -> f32 {
        let Some(start) = self.reveal_started_at else {
            return if self.visible { 1.0 } else { 0.0 };
        };
        let elapsed_ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        let t = (elapsed_ms / REVEAL_ANIM_MS).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        if self.visible {
            eased
        } else {
            1.0 - eased
        }
    }

    pub fn should_draw(&self, now: Instant) -> bool {
        self.visible || self.reveal_progress(now) > 0.001
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        if let Some(start) = self.reveal_started_at {
            if now.saturating_duration_since(start).as_secs_f32() * 1000.0 < REVEAL_ANIM_MS {
                return true;
            }
        }
        false
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        if !self.visible {
            return false;
        }
        let [gx, gy, gw, gh] = self.geometry;
        x >= gx as f64 && x < (gx + gw) as f64 && y >= gy as f64 && y < (gy + gh) as f64
    }

    pub fn canvas_rect(&self) -> [i32; 4] {
        let [gx, gy, _, _] = self.geometry;
        [gx + CANVAS_PAD_X, gy + CANVAS_TOP, CANVAS_W as i32, CANVAS_H as i32]
    }

    pub fn switch_tab(&mut self) {
        self.save_all();
        self.tab = match self.tab {
            BoardTab::Notes => BoardTab::Sketch,
            BoardTab::Sketch => BoardTab::Notes,
        };
    }

    /// Spawn `tim` on `~/.local/share/twm/notes.md`.
    pub fn open_in_tim(&mut self) {
        self.ensure_loaded();
        self.notes_dirty = true;
        self.save_notes();
        let path = notes_path();
        let mut cmd = std::process::Command::new("foot");
        cmd.arg("tim").arg(path);
        crate::ui::spawn_command_bg(cmd);
    }

    /// Spawn `traw` on `~/.local/share/twm/sketch.png`.
    pub fn open_in_traw(&mut self) {
        self.ensure_loaded();
        let path = sketch_path();
        if self.sketch_dirty || !path.exists() {
            self.sketch_dirty = true;
            self.save_sketch();
        }
        let mut cmd = std::process::Command::new("traw");
        cmd.arg(path);
        crate::ui::spawn_command_bg(cmd);
    }

    // --- Notes editing ---

    fn clamp_cursor(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.cursor_row = self.cursor_row.min(self.lines.len() - 1);
        let len = self.lines[self.cursor_row].len();
        self.cursor_col = self.cursor_col.min(len);
    }

    pub fn notes_insert_char(&mut self, ch: char) {
        if !ch.is_ascii() || ch.is_ascii_control() {
            return;
        }
        self.clamp_cursor();
        self.lines[self.cursor_row].insert(self.cursor_col, ch);
        self.cursor_col += 1;
        self.notes_dirty = true;
    }

    pub fn notes_newline(&mut self) {
        self.clamp_cursor();
        let rest = self.lines[self.cursor_row].split_off(self.cursor_col);
        self.cursor_row += 1;
        self.lines.insert(self.cursor_row, rest);
        self.cursor_col = 0;
        self.notes_dirty = true;
    }

    pub fn notes_backspace(&mut self) {
        self.clamp_cursor();
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
            self.lines[self.cursor_row].remove(self.cursor_col);
            self.notes_dirty = true;
        } else if self.cursor_row > 0 {
            let cur = self.lines.remove(self.cursor_row);
            self.cursor_row -= 1;
            self.cursor_col = self.lines[self.cursor_row].len();
            self.lines[self.cursor_row].push_str(&cur);
            self.notes_dirty = true;
        }
    }

    pub fn notes_move_up(&mut self) {
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.clamp_cursor();
        }
    }

    pub fn notes_move_down(&mut self) {
        if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.clamp_cursor();
        }
    }

    pub fn notes_move_left(&mut self) {
        self.clamp_cursor();
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.lines[self.cursor_row].len();
        }
    }

    pub fn notes_move_right(&mut self) {
        self.clamp_cursor();
        if self.cursor_col < self.lines[self.cursor_row].len() {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
    }

    // --- Sketch drawing ---

    pub fn clear_sketch(&mut self) {
        self.ensure_loaded();
        self.undo_canvas = Some(self.canvas.clone());
        self.canvas.fill(0);
        self.sketch_dirty = true;
        self.sketch_version = self.sketch_version.wrapping_add(1);
    }

    pub fn undo_sketch(&mut self) {
        if let Some(prev) = self.undo_canvas.take() {
            self.canvas = prev;
            self.sketch_dirty = true;
            self.sketch_version = self.sketch_version.wrapping_add(1);
        }
    }

    pub fn cycle_color(&mut self) {
        self.color_idx = (self.color_idx + 1) % PALETTE.len();
    }

    pub fn pointer_down(&mut self, x: f64, y: f64) -> bool {
        if !self.visible || self.tab != BoardTab::Sketch {
            return false;
        }
        let [cx, cy, cw, ch] = self.canvas_rect();
        if x < cx as f64 || x >= (cx + cw) as f64 || y < cy as f64 || y >= (cy + ch) as f64 {
            return false;
        }
        self.ensure_loaded();
        let lx = (x as i32 - cx).clamp(0, cw - 1);
        let ly = (y as i32 - cy).clamp(0, ch - 1);
        self.undo_canvas = Some(self.canvas.clone());
        self.drawing = true;
        self.drag_start = Some((lx, ly));
        self.drag_last = Some((lx, ly));
        match self.tool {
            SketchTool::Pen => {
                self.draw_dot(lx, ly, 2, PALETTE[self.color_idx]);
                self.preview_base = None;
            }
            SketchTool::Rect | SketchTool::Arrow => {
                self.preview_base = Some(self.canvas.clone());
            }
        }
        self.sketch_dirty = true;
        self.sketch_version = self.sketch_version.wrapping_add(1);
        true
    }

    pub fn pointer_move(&mut self, x: f64, y: f64) -> bool {
        if !self.drawing || self.tab != BoardTab::Sketch {
            return false;
        }
        let [cx, cy, cw, ch] = self.canvas_rect();
        let lx = (x as i32 - cx).clamp(0, cw - 1);
        let ly = (y as i32 - cy).clamp(0, ch - 1);
        let color = PALETTE[self.color_idx];
        match self.tool {
            SketchTool::Pen => {
                if let Some((px, py)) = self.drag_last {
                    self.draw_line(px, py, lx, ly, 2, color);
                } else {
                    self.draw_dot(lx, ly, 2, color);
                }
            }
            SketchTool::Rect => {
                if let (Some(base), Some((sx, sy))) = (self.preview_base.clone(), self.drag_start) {
                    self.canvas = base;
                    self.draw_rect_outline(sx, sy, lx, ly, color);
                }
            }
            SketchTool::Arrow => {
                if let (Some(base), Some((sx, sy))) = (self.preview_base.clone(), self.drag_start) {
                    self.canvas = base;
                    self.draw_arrow(sx, sy, lx, ly, color);
                }
            }
        }
        self.drag_last = Some((lx, ly));
        self.sketch_dirty = true;
        self.sketch_version = self.sketch_version.wrapping_add(1);
        true
    }

    pub fn pointer_up(&mut self) {
        if self.drawing {
            self.drawing = false;
            self.drag_start = None;
            self.drag_last = None;
            self.preview_base = None;
            self.save_sketch();
        }
    }

    fn draw_dot(&mut self, cx: i32, cy: i32, radius: i32, color: [u8; 4]) {
        let r2 = radius * radius;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= r2 {
                    let px = cx + dx;
                    let py = cy + dy;
                    if px >= 0 && py >= 0 && (px as usize) < CANVAS_W && (py as usize) < CANVAS_H {
                        let off = (py as usize * CANVAS_W + px as usize) * 4;
                        self.canvas[off..off + 4].copy_from_slice(&color);
                    }
                }
            }
        }
    }

    fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, radius: i32, color: [u8; 4]) {
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let steps = dx.max(dy).max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
            let py = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
            self.draw_dot(px, py, radius, color);
        }
    }

    fn draw_rect_outline(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
        let min_x = x0.min(x1);
        let max_x = x0.max(x1);
        let min_y = y0.min(y1);
        let max_y = y0.max(y1);
        self.draw_line(min_x, min_y, max_x, min_y, 1, color);
        self.draw_line(min_x, max_y, max_x, max_y, 1, color);
        self.draw_line(min_x, min_y, min_x, max_y, 1, color);
        self.draw_line(max_x, min_y, max_x, max_y, 1, color);
    }

    fn draw_arrow(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
        self.draw_line(x0, y0, x1, y1, 1, color);
        let dx = (x1 - x0) as f32;
        let dy = (y1 - y0) as f32;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 4.0 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let head = 10.0f32;
        let spread = 0.45f32;
        let (sin_a, cos_a) = spread.sin_cos();
        let ax = x1 as f32 - head * (ux * cos_a - uy * sin_a);
        let ay = y1 as f32 - head * (ux * sin_a + uy * cos_a);
        let bx = x1 as f32 - head * (ux * cos_a + uy * sin_a);
        let by = y1 as f32 - head * (-ux * sin_a + uy * cos_a);
        self.draw_line(x1, y1, ax.round() as i32, ay.round() as i32, 1, color);
        self.draw_line(x1, y1, bx.round() as i32, by.round() as i32, 1, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_editing_and_cursor_navigation() {
        let mut b = ScratchBoardState::new(1920, 1080);
        b.notes_insert_char('h');
        b.notes_insert_char('i');
        b.notes_newline();
        b.notes_insert_char('!');
        assert_eq!(b.lines, vec!["hi", "!"]);
        b.notes_backspace();
        b.notes_backspace();
        assert_eq!(b.lines, vec!["hi"]);
    }

    #[test]
    fn sketch_drawing_and_undo_work() {
        let mut b = ScratchBoardState::new(1920, 1080);
        b.loaded = true;
        b.canvas = vec![0u8; CANVAS_W * CANVAS_H * 4];
        b.visible = true;
        b.tab = BoardTab::Sketch;
        let [cx, cy, _, _] = b.canvas_rect();
        assert!(b.pointer_down((cx + 10) as f64, (cy + 10) as f64));
        assert!(b.pointer_move((cx + 40) as f64, (cy + 20) as f64));
        assert!(b.canvas.iter().any(|&v| v != 0));
        b.undo_sketch();
        assert!(b.canvas.iter().all(|&v| v == 0));
    }

    #[test]
    fn starts_hidden_and_switches_tabs() {
        let mut b = ScratchBoardState::new(1920, 1080);
        assert!(!b.visible);
        b.tab = BoardTab::Notes;
        b.switch_tab();
        assert_eq!(b.tab, BoardTab::Sketch);
        b.switch_tab();
        assert_eq!(b.tab, BoardTab::Notes);
    }
}
