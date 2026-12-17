//! Native in-memory clipboard history & Unokai picker (`Super+v` / `Super+Shift+v`).

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_HISTORY_ENTRIES: usize = 100;
const MAX_IMAGE_ENTRIES: usize = 16;
const MAX_ENTRY_BYTES: usize = 64 * 1024;
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const PANEL_WIDTH: i32 = 520;
const HEADER_HEIGHT: i32 = 68;
const ROW_HEIGHT: i32 = 34;
const MAX_VISIBLE_ROWS: usize = 9;
pub const PREVIEW_PANE_HEIGHT: i32 = 132;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardCopy {
    Text(String),
    Image { mime: String, bytes: Vec<u8> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardImage {
    pub mime: String,
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    #[serde(skip)]
    pub thumb_w: u32,
    #[serde(skip)]
    pub thumb_h: u32,
    #[serde(skip)]
    pub thumb_rgba: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub id: u64,
    pub text: String,
    pub preview: String,
    pub timestamp_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ClipboardImage>,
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
    /// When set by UI selection, `WaylandState` pushes this item as the active seat clipboard.
    #[serde(skip)]
    pub pending_copy: Option<ClipboardCopy>,
    /// Current server-owned clipboard item served via `SelectionHandler::send_selection`.
    #[serde(skip)]
    pub server_copy: Option<ClipboardCopy>,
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
            server_copy: None,
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn set_copy_text(&mut self, text: String) {
        self.server_copy = Some(ClipboardCopy::Text(text.clone()));
        self.pending_copy = Some(ClipboardCopy::Text(text));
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
        if let Some(pos) = self.entries.iter().position(|e| e.image.is_none() && e.text == raw) {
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
                image: None,
            },
        );
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            self.entries.truncate(MAX_HISTORY_ENTRIES);
        }
    }

    pub fn push_image(&mut self, mime: String, bytes: Vec<u8>) {
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|e| {
            e.image
                .as_ref()
                .is_some_and(|img| img.mime == mime && img.bytes == bytes)
        }) {
            let mut existing = self.entries.remove(pos);
            existing.timestamp_secs = now_secs();
            self.entries.insert(0, existing);
            return;
        }

        let (width, height, thumb_w, thumb_h, thumb_rgba) = if mime == "image/png" {
            if let Some((w, h, rgba)) = crate::ui::render::decode_png_rgba(&bytes) {
                let (tw, th, thumb) = crate::ui::render::downsample_rgba_premul(&rgba, w, h, 220, 108);
                (w, h, tw, th, thumb)
            } else {
                (0, 0, 0, 0, Vec::new())
            }
        } else {
            (0, 0, 0, 0, Vec::new())
        };

        let short_fmt = mime
            .strip_prefix("image/")
            .unwrap_or(&mime)
            .to_ascii_uppercase();
        let kb = bytes.len().div_ceil(1024);
        let preview = if width > 0 && height > 0 {
            format!("[IMG] {width}x{height} {short_fmt} ({kb} KB)")
        } else {
            format!("[IMG] {short_fmt} ({kb} KB)")
        };

        let id = self.next_id.max(1);
        self.next_id = id.wrapping_add(1);
        self.entries.insert(
            0,
            ClipboardEntry {
                id,
                text: String::new(),
                preview,
                timestamp_secs: now_secs(),
                image: Some(ClipboardImage {
                    mime,
                    bytes,
                    width,
                    height,
                    thumb_w,
                    thumb_h,
                    thumb_rgba,
                }),
            },
        );

        let mut img_count = 0usize;
        self.entries.retain(|e| {
            if e.image.is_some() {
                img_count += 1;
                img_count <= MAX_IMAGE_ENTRIES
            } else {
                true
            }
        });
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

    pub fn selected_has_image_preview(&self) -> bool {
        self.filtered_entries()
            .get(self.selected_index)
            .and_then(|e| e.image.as_ref())
            .is_some_and(|img| !img.thumb_rgba.is_empty())
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let total = self.filtered_entries().len();
        if total == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= total {
            self.selected_index = total - 1;
        }
        let has_preview = self.selected_has_image_preview();
        let count = total.clamp(1, MAX_VISIBLE_ROWS);
        let extra_h = if has_preview { PREVIEW_PANE_HEIGHT } else { 0 };
        let w = PANEL_WIDTH.min((output_w - 40).max(280));
        let h = (HEADER_HEIGHT + count as i32 * ROW_HEIGHT + extra_h + 12)
            .min((output_h - 40).max(180));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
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
    /// Returns `Some(ClipboardCopy)` if an entry was copied.
    pub fn confirm(&mut self, output_w: i32, output_h: i32) -> Option<ClipboardCopy> {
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
            let copy = if let Some(img) = entry.image {
                self.push_image(img.mime.clone(), img.bytes.clone());
                ClipboardCopy::Image {
                    mime: img.mime,
                    bytes: img.bytes,
                }
            } else {
                self.push_text(entry.text.clone());
                ClipboardCopy::Text(entry.text)
            };
            self.server_copy = Some(copy.clone());
            self.pending_copy = Some(copy.clone());
            self.hide();
            Some(copy)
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
        assert_eq!(copied, Some(ClipboardCopy::Text("second".into())));
        assert_eq!(cb.pending_copy, Some(ClipboardCopy::Text("second".into())));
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

    #[test]
    fn clipboard_stores_png_image_with_thumbnail_and_copies() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255,
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        crate::ui::render::write_png_rgba(2, 2, &rgba, tmp.path()).unwrap();
        let png_bytes = std::fs::read(tmp.path()).unwrap();

        let mut cb = ClipboardState::new(1920, 1080);
        cb.push_image("image/png".into(), png_bytes.clone());
        assert_eq!(cb.entries.len(), 1);
        let img = cb.entries[0].image.as_ref().expect("image entry");
        assert_eq!((img.width, img.height), (2, 2));
        assert!(!img.thumb_rgba.is_empty());
        assert!(cb.entries[0].preview.contains("2x2 PNG"));

        cb.open(false, 1920, 1080);
        assert!(cb.selected_has_image_preview());
        let copied = cb.confirm(1920, 1080);
        assert_eq!(
            copied,
            Some(ClipboardCopy::Image {
                mime: "image/png".into(),
                bytes: png_bytes,
            })
        );
    }
}
