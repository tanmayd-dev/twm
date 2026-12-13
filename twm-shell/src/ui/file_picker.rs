//! Native Unokai FileChooser portal modal (`org.freedesktop.impl.portal.FileChooser`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const PANEL_WIDTH: i32 = 620;
const HEADER_HEIGHT: i32 = 82;
const ROW_HEIGHT: i32 = 30;
const MAX_VISIBLE_ROWS: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePickerState {
    pub visible: bool,
    pub save_mode: bool,
    pub directory_mode: bool,
    pub show_hidden: bool,
    pub title: String,
    pub current_dir: String,
    pub filename: String,
    pub query: String,
    pub entries: Vec<FileEntry>,
    pub selected_index: usize,
    pub geometry: [i32; 4],
    #[serde(skip)]
    pub pending_result: Option<Result<Vec<String>, ()>>,
}

impl Default for FilePickerState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl FilePickerState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let mut s = Self {
            visible: false,
            save_mode: false,
            directory_mode: false,
            show_hidden: false,
            title: "Select File".to_string(),
            current_dir: home,
            filename: String::new(),
            query: String::new(),
            entries: Vec::new(),
            selected_index: 0,
            geometry: [0, 0, PANEL_WIDTH, HEADER_HEIGHT + ROW_HEIGHT * 8],
            pending_result: None,
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn open(
        &mut self,
        title: &str,
        save_mode: bool,
        directory_mode: bool,
        initial_dir: Option<&str>,
        initial_name: Option<&str>,
        output_w: i32,
        output_h: i32,
    ) {
        self.visible = true;
        self.save_mode = save_mode;
        self.directory_mode = directory_mode;
        self.title = if title.is_empty() {
            if save_mode {
                "Save File".into()
            } else if directory_mode {
                "Select Directory".into()
            } else {
                "Open File".into()
            }
        } else {
            title.to_string()
        };
        if let Some(dir) = initial_dir {
            if std::path::Path::new(dir).is_dir() {
                self.current_dir = dir.to_string();
            }
        }
        self.filename = initial_name.unwrap_or("").to_string();
        self.query.clear();
        self.selected_index = 0;
        self.pending_result = None;
        self.reload_dir();
        self.reposition(output_w, output_h);
    }

    pub fn cancel(&mut self) {
        self.visible = false;
        self.pending_result = Some(Err(()));
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.reload_dir();
    }

    pub fn jump_root(&mut self) {
        self.current_dir = "/".to_string();
        self.query.clear();
        self.reload_dir();
    }

    pub fn jump_home(&mut self) {
        self.current_dir = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
        self.query.clear();
        self.reload_dir();
    }

    pub fn reload_dir(&mut self) {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.current_dir) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !self.show_hidden && name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                let is_dir = path.is_dir();
                let item = FileEntry {
                    name,
                    path: path.to_string_lossy().to_string(),
                    is_dir,
                };
                if is_dir {
                    dirs.push(item);
                } else if !self.directory_mode {
                    files.push(item);
                }
            }
        }
        dirs.sort_by_key(|a| a.name.to_lowercase());
        files.sort_by_key(|a| a.name.to_lowercase());
        dirs.extend(files);
        self.entries = dirs;
        self.selected_index = 0;
    }

    pub fn filtered_entries(&self) -> Vec<&FileEntry> {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|e| e.name.to_ascii_lowercase().contains(&q))
            .collect()
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let w = PANEL_WIDTH.min((output_w - 40).max(320));
        let h = (HEADER_HEIGHT + MAX_VISIBLE_ROWS as i32 * ROW_HEIGHT + 34).min((output_h - 40).max(240));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
    }

    pub fn navigate_up(&mut self) {
        let cur = PathBuf::from(&self.current_dir);
        if let Some(parent) = cur.parent() {
            self.current_dir = parent.to_string_lossy().to_string();
            self.query.clear();
            self.reload_dir();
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

    pub fn input_char(&mut self, c: char) {
        if self.save_mode && c != '/' {
            self.filename.push(c);
        } else if !self.save_mode && self.query.is_empty() && c == '/' {
            self.jump_root();
        } else if !self.save_mode && self.query.is_empty() && c == '~' {
            self.jump_home();
        } else {
            self.query.push(c);
            self.selected_index = 0;
        }
    }

    pub fn backspace(&mut self) {
        if self.save_mode {
            if self.filename.pop().is_none() {
                self.navigate_up();
            }
        } else if self.query.pop().is_none() {
            self.navigate_up();
        } else {
            self.selected_index = 0;
        }
    }

    /// Explicitly select the highlighted directory (or `current_dir` if a file/nothing is selected).
    pub fn select_directory(&mut self) {
        let chosen = self
            .filtered_entries()
            .get(self.selected_index)
            .filter(|e| e.is_dir)
            .map(|e| e.path.clone())
            .unwrap_or_else(|| self.current_dir.clone());
        let uri = format!("file://{chosen}");
        self.visible = false;
        self.pending_result = Some(Ok(vec![uri]));
    }

    pub fn confirm(&mut self) {
        if self.save_mode && !self.filename.trim().is_empty() {
            let full = PathBuf::from(&self.current_dir).join(self.filename.trim());
            let uri = format!("file://{}", full.to_string_lossy());
            self.visible = false;
            self.pending_result = Some(Ok(vec![uri]));
            return;
        }
        let selected = self.filtered_entries().get(self.selected_index).cloned().cloned();
        if let Some(entry) = selected {
            if entry.is_dir {
                self.current_dir = entry.path;
                self.query.clear();
                self.reload_dir();
            } else {
                let uri = format!("file://{}", entry.path);
                self.visible = false;
                self.pending_result = Some(Ok(vec![uri]));
            }
        } else if self.directory_mode {
            self.select_directory();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_picker_save_mode_and_directory_selection() {
        let mut fp = FilePickerState::new(1920, 1080);
        fp.open("Save As", true, false, Some("/tmp"), Some("out.txt"), 1920, 1080);
        assert!(fp.visible);
        fp.confirm();
        assert!(!fp.visible);
        assert_eq!(fp.pending_result, Some(Ok(vec!["file:///tmp/out.txt".to_string()])));

        fp.open("Pick Dir", false, true, Some("/tmp"), None, 1920, 1080);
        fp.jump_root();
        assert_eq!(fp.current_dir, "/");
        fp.select_directory();
        assert!(!fp.visible);
        assert!(fp.pending_result.as_ref().unwrap().as_ref().unwrap()[0].starts_with("file:///"));
    }
}
