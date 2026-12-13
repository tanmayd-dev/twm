//! Native in-memory clipboard history & Unokai picker (`Super+v` / `Super+Shift+v`).

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_HISTORY_ENTRIES: usize = 100;
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const PANEL_WIDTH: i32 = 520;
const HEADER_HEIGHT: i32 = 68;
const ROW_HEIGHT: i32 = 34;
const MAX_VISIBLE_ROWS: usize = 9;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub id: u64,
    pub text: String,
    pub preview: String,
    pub timestamp_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardState {
    pub visible: bool,
    pub delete_mode: bool,
    pub query: String,
    pub selected_index: usize,
    pub geometry: [i32; 4],
    pub entries: Vec<ClipboardEntry>,
    #[serde(skip)]
    pub next_id: u64,
    /// When set by UI selection, `WaylandState` pushes this text as the active seat clipboard.
    #[serde(skip)]
    pub pending_copy: Option<String>,
    /// Current server-owned clipboard text served via `SelectionHandler::send_selection`.
    #[serde(skip)]
    pub server_text: Option<String>,
}

impl Default for ClipboardState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl ClipboardState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let mut s = Self {
            visible: false,
            delete_mode: false,
            query: String::new(),
            selected_index: 0,
            geometry: [0, 0, PANEL_WIDTH, HEADER_HEIGHT + ROW_HEIGHT * 4],
            entries: Vec::new(),
            next_id: 1,
            pending_copy: None,
            server_text: None,
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn push_text(&mut self, raw: String) {
        if raw.is_empty() || raw.len() > MAX_ENTRY_BYTES {
            return;
        }
        // Ignore pure whitespace-only selections shorter than 1 non-ws char
        if raw.trim().is_empty() {
            return;
        }
        // Deduplicate: move existing identical entry to the top
        if let Some(pos) = self.entries.iter().position(|e| e.text == raw) {
            let mut existing = self.entries.remove(pos);
            existing.timestamp_secs = now_secs();
            self.entries.insert(0, existing);
            return;
        }
        let id = self.next_id.max(1);
        self.next_id = id.wrapping_add(1);
        let preview = make_preview(&raw);
        self.entries.insert(
            0,
            ClipboardEntry {
                id,
                text: raw,
                preview,
                timestamp_secs: now_secs(),
            },
        );
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            self.entries.truncate(MAX_HISTORY_ENTRIES);
        }
    }

    pub fn open(&mut self, delete_mode: bool, output_w: i32, output_h: i32) {
        self.visible = true;
        self.delete_mode = delete_mode;
        self.query.clear();
        self.selected_index = 0;
        self.reposition(output_w, output_h);
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn filtered_entries(&self) -> Vec<&ClipboardEntry> {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|e| {
                e.preview.to_ascii_lowercase().contains(&q)
                    || e.text.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let count = self.filtered_entries().len().clamp(1, MAX_VISIBLE_ROWS);
        let w = PANEL_WIDTH.min((output_w - 40).max(280));
        let h = (HEADER_HEIGHT + count as i32 * ROW_HEIGHT + 12).min((output_h - 40).max(180));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
        let total = self.filtered_entries().len();
        if total == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= total {
            self.selected_index = total - 1;
        }
    }

    pub fn input_char(&mut self, c: char, output_w: i32, output_h: i32) {
        self.query.push(c);
        self.selected_index = 0;
        self.reposition(output_w, output_h);
    }

    pub fn backspace(&mut self, output_w: i32, output_h: i32) -> bool {
        if self.query.pop().is_some() {
            self.selected_index = 0;
            self.reposition(output_w, output_h);
            true
        } else {
            false
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered_entries().len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let cur = self.selected_index as isize;
        self.selected_index = (cur + delta).rem_euclid(len as isize) as usize;
    }

    /// Confirm the currently selected entry: copies it in normal mode, or deletes it in delete mode.
    /// Returns `Some(text)` if an entry was copied.
    pub fn confirm(&mut self, output_w: i32, output_h: i32) -> Option<String> {
        let selected_id = self
            .filtered_entries()
            .get(self.selected_index)
            .map(|e| e.id)?;
        if self.delete_mode {
            self.entries.retain(|e| e.id != selected_id);
            self.reposition(output_w, output_h);
            if self.entries.is_empty() {
                self.hide();
            }
            None
        } else if let Some(entry) = self.entries.iter().find(|e| e.id == selected_id).cloned() {
            self.push_text(entry.text.clone());
            self.server_text = Some(entry.text.clone());
            self.pending_copy = Some(entry.text.clone());
            self.hide();
            Some(entry.text)
        } else {
            None
        }
    }

    pub fn hit_test_row(&self, x: f64, y: f64) -> Option<usize> {
        if !self.visible {
            return None;
        }
        let [gx, gy, gw, gh] = self.geometry;
        if x < gx as f64 || x >= (gx + gw) as f64 || y < gy as f64 || y >= (gy + gh) as f64 {
            return None;
        }
        let list_y = gy + HEADER_HEIGHT;
        if (y as i32) < list_y {
            return None;
        }
        let idx = ((y as i32 - list_y) / ROW_HEIGHT) as usize;
        if idx < self.filtered_entries().len().min(MAX_VISIBLE_ROWS) {
            Some(idx)
        } else {
            None
        }
    }
}

fn make_preview(raw: &str) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    let trimmed = single_line.trim();
    if trimmed.chars().count() > 64 {
        let mut s: String = trimmed.chars().take(61).collect();
        s.push_str("...");
        s
    } else {
        trimmed.to_string()
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_deduplicates_and_copies() {
        let mut cb = ClipboardState::new(1920, 1080);
        cb.push_text("first".into());
        cb.push_text("second".into());
        cb.push_text("first".into());
        assert_eq!(cb.entries.len(), 2);
        assert_eq!(cb.entries[0].text, "first");

        cb.open(false, 1920, 1080);
        cb.move_selection(1);
        let copied = cb.confirm(1920, 1080);
        assert_eq!(copied.as_deref(), Some("second"));
        assert_eq!(cb.pending_copy.as_deref(), Some("second"));
        assert!(!cb.visible);
    }

    #[test]
    fn clipboard_delete_mode_removes_selected() {
        let mut cb = ClipboardState::new(1920, 1080);
        cb.push_text("alpha".into());
        cb.push_text("beta".into());
        cb.open(true, 1920, 1080);
        assert!(cb.confirm(1920, 1080).is_none());
        assert_eq!(cb.entries.len(), 1);
        assert_eq!(cb.entries[0].text, "alpha");
    }
}
