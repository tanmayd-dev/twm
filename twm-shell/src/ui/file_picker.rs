//! Native Unokai FileChooser portal modal (`org.freedesktop.impl.portal.FileChooser`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const PANEL_WIDTH: i32 = 680;
const HEADER_HEIGHT: i32 = 112;
const ROW_HEIGHT: i32 = 30;
const MAX_VISIBLE_ROWS: usize = 10;
const FOOTER_HEIGHT: i32 = 76;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PickerFocus {
    #[default]
    List,
    Filename,
    NewFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePickerHit {
    Breadcrumb(String),
    NewFolderBtn,
    UpBtn,
    HomeBtn,
    HiddenBtn,
    FilterBar,
    FilenameBar,
    NewFolderBar,
    CreateFolderBtn,
    CancelNewFolderBtn,
    Row(usize),
    CancelBtn,
    ConfirmBtn,
    Inside,
}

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
    #[serde(default)]
    pub focus: PickerFocus,
    pub title: String,
    pub current_dir: String,
    pub filename: String,
    #[serde(default)]
    pub new_folder_name: String,
    #[serde(default)]
    pub new_folder_error: Option<String>,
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
            focus: PickerFocus::List,
            title: "Select File".to_string(),
            current_dir: home,
            filename: String::new(),
            new_folder_name: String::new(),
            new_folder_error: None,
            query: String::new(),
            entries: Vec::new(),
            selected_index: 0,
            geometry: [0, 0, PANEL_WIDTH, HEADER_HEIGHT + ROW_HEIGHT * 8],
            pending_result: None,
        };
        s.reposition(output_w, output_h);
        s
    }

    #[allow(clippy::too_many_arguments)]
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
        self.directory_mode = !save_mode && directory_mode;
        self.focus = if save_mode {
            PickerFocus::Filename
        } else {
            PickerFocus::List
        };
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
        self.new_folder_name.clear();
        self.new_folder_error = None;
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
        let w = PANEL_WIDTH.min((output_w - 40).max(360));
        let h = (HEADER_HEIGHT + MAX_VISIBLE_ROWS as i32 * ROW_HEIGHT + FOOTER_HEIGHT)
            .min((output_h - 40).max(280));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
    }

    pub fn navigate_to(&mut self, dir: &str) {
        if std::path::Path::new(dir).is_dir() {
            self.current_dir = dir.to_string();
            self.query.clear();
            self.reload_dir();
        }
    }

    pub fn navigate_up(&mut self) {
        let cur = PathBuf::from(&self.current_dir);
        if let Some(parent) = cur.parent() {
            self.current_dir = parent.to_string_lossy().to_string();
            self.query.clear();
            self.reload_dir();
        }
    }

    pub fn toggle_focus(&mut self) {
        if self.focus == PickerFocus::NewFolder {
            return;
        }
        if self.save_mode {
            self.focus = match self.focus {
                PickerFocus::Filename => PickerFocus::List,
                PickerFocus::List => PickerFocus::Filename,
                PickerFocus::NewFolder => PickerFocus::NewFolder,
            };
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.focus == PickerFocus::NewFolder {
            return;
        }
        if self.save_mode {
            self.focus = PickerFocus::List;
        }
        let len = self.filtered_entries().len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let cur = self.selected_index as isize;
        self.selected_index = (cur + delta).rem_euclid(len as isize) as usize;
    }

    pub fn input_char(&mut self, c: char) {
        if self.focus == PickerFocus::NewFolder {
            if c != '/' && c != '\0' {
                self.new_folder_name.push(c);
                self.new_folder_error = None;
            }
        } else if self.save_mode && self.focus == PickerFocus::Filename {
            if c != '/' {
                self.filename.push(c);
            }
        } else if self.query.is_empty() && c == '/' {
            self.jump_root();
        } else if self.query.is_empty() && c == '~' {
            self.jump_home();
        } else {
            self.query.push(c);
            self.selected_index = 0;
        }
    }

    pub fn backspace(&mut self) {
        if self.focus == PickerFocus::NewFolder {
            self.new_folder_name.pop();
            self.new_folder_error = None;
        } else if self.save_mode && self.focus == PickerFocus::Filename {
            self.filename.pop();
        } else if self.query.pop().is_none() {
            self.navigate_up();
        } else {
            self.selected_index = 0;
        }
    }

    pub fn start_new_folder(&mut self) {
        if self.focus == PickerFocus::NewFolder {
            self.cancel_new_folder();
        } else {
            self.focus = PickerFocus::NewFolder;
            self.new_folder_name.clear();
            self.new_folder_error = None;
        }
    }

    pub fn cancel_new_folder(&mut self) {
        self.new_folder_name.clear();
        self.new_folder_error = None;
        self.focus = if self.save_mode {
            PickerFocus::Filename
        } else {
            PickerFocus::List
        };
    }

    pub fn escape(&mut self) {
        if self.focus == PickerFocus::NewFolder {
            self.cancel_new_folder();
        } else {
            self.cancel();
        }
    }

    pub fn can_create_folder(&self) -> bool {
        let trimmed = self.new_folder_name.trim();
        !trimmed.is_empty()
            && trimmed != "."
            && trimmed != ".."
            && !trimmed.contains('/')
            && !trimmed.contains('\0')
    }

    pub fn create_new_folder(&mut self) -> bool {
        let trimmed = self.new_folder_name.trim().to_string();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains('/')
            || trimmed.contains('\0')
        {
            self.new_folder_error = Some("Invalid folder name".to_string());
            return false;
        }
        let target = PathBuf::from(&self.current_dir).join(&trimmed);
        if target.exists() {
            self.new_folder_error = Some(if target.is_dir() {
                "Folder already exists".to_string()
            } else {
                "A file with that name exists".to_string()
            });
            return false;
        }
        match std::fs::create_dir(&target) {
            Ok(()) => {
                if trimmed.starts_with('.') && !self.show_hidden {
                    self.show_hidden = true;
                }
                self.query.clear();
                self.new_folder_name.clear();
                self.new_folder_error = None;
                self.focus = PickerFocus::List;
                self.reload_dir();
                if let Some(idx) = self.entries.iter().position(|e| e.is_dir && e.name == trimmed) {
                    self.selected_index = idx;
                }
                true
            }
            Err(e) => {
                self.new_folder_error = Some(format!("Create failed: {e}"));
                false
            }
        }
    }

    pub fn can_confirm_save(&self) -> bool {
        let trimmed = self.filename.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return false;
        }
        !PathBuf::from(&self.current_dir).join(trimmed).is_dir()
    }

    fn try_finish_save(&mut self) -> bool {
        let trimmed = self.filename.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            self.focus = PickerFocus::Filename;
            return false;
        }
        let full = PathBuf::from(&self.current_dir).join(trimmed);
        if full.is_dir() {
            self.focus = PickerFocus::Filename;
            return false;
        }
        let uri = format!("file://{}", full.to_string_lossy());
        self.visible = false;
        self.pending_result = Some(Ok(vec![uri]));
        true
    }

    /// Explicitly select the highlighted directory (or `current_dir` if a file/nothing is selected).
    /// In `save_mode`, never returns a bare directory URI.
    pub fn select_directory(&mut self) {
        if self.save_mode {
            return;
        }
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

    /// Primary action button / Ctrl+Enter / Ctrl+S:
    /// - In `save_mode`: saves `current_dir/filename` (focuses Filename if empty).
    /// - In `directory_mode`: selects the directory.
    /// - In `open_mode`: confirms the selected entry.
    pub fn confirm_primary_action(&mut self) {
        if self.save_mode {
            self.try_finish_save();
        } else if self.directory_mode {
            self.select_directory();
        } else {
            self.confirm();
        }
    }

    pub fn confirm(&mut self) {
        if self.focus == PickerFocus::NewFolder {
            self.create_new_folder();
            return;
        }
        if self.save_mode && self.focus == PickerFocus::Filename {
            self.try_finish_save();
            return;
        }
        let selected = self.filtered_entries().get(self.selected_index).cloned().cloned();
        if let Some(entry) = selected {
            if entry.is_dir {
                self.current_dir = entry.path;
                self.query.clear();
                self.reload_dir();
            } else if self.save_mode {
                self.filename = entry.name;
                self.try_finish_save();
            } else {
                let uri = format!("file://{}", entry.path);
                self.visible = false;
                self.pending_result = Some(Ok(vec![uri]));
            }
        } else if self.save_mode {
            self.try_finish_save();
        } else if self.directory_mode {
            self.select_directory();
        }
    }

    /// Breadcrumb segments `(label, full_path)` for the current directory.
    pub fn breadcrumbs(&self) -> Vec<(String, String)> {
        let mut out = vec![("/".to_string(), "/".to_string())];
        let mut accum = PathBuf::from("/");
        for comp in PathBuf::from(&self.current_dir).components() {
            if let std::path::Component::Normal(os) = comp {
                let name = os.to_string_lossy().to_string();
                accum.push(&name);
                out.push((name, accum.to_string_lossy().to_string()));
            }
        }
        out
    }

    /// Visible row window `[start .. start + count)` for the file list.
    pub fn visible_window(&self) -> (usize, usize) {
        let total = self.filtered_entries().len();
        let start = if self.selected_index >= MAX_VISIBLE_ROWS {
            self.selected_index + 1 - MAX_VISIBLE_ROWS
        } else {
            0
        };
        let count = total.saturating_sub(start).min(MAX_VISIBLE_ROWS);
        (start, count)
    }

    pub fn header_height(&self) -> i32 {
        HEADER_HEIGHT
    }

    pub fn row_height(&self) -> i32 {
        ROW_HEIGHT
    }

    pub fn max_visible_rows(&self) -> usize {
        MAX_VISIBLE_ROWS
    }

    pub fn footer_height(&self) -> i32 {
        FOOTER_HEIGHT
    }

    /// Quick-action button rects `[x, y, w, h]` in panel-local coordinates: `(new_dir, up, home, hidden)`.
    pub fn header_button_rects(&self) -> ([i32; 4], [i32; 4], [i32; 4], [i32; 4]) {
        let w = self.geometry[2];
        let btn_y = 10;
        let btn_h = 22;
        let hid_w = 64;
        let home_w = 48;
        let up_w = 38;
        let new_w = 60;
        let hid_x = w - 14 - hid_w;
        let home_x = hid_x - 6 - home_w;
        let up_x = home_x - 6 - up_w;
        let new_x = up_x - 6 - new_w;
        (
            [new_x, btn_y, new_w, btn_h],
            [up_x, btn_y, up_w, btn_h],
            [home_x, btn_y, home_w, btn_h],
            [hid_x, btn_y, hid_w, btn_h],
        )
    }

    /// New-folder input bar rects `[x, y, w, h]` in panel-local coordinates: `(input, create_btn, cancel_btn)`.
    pub fn new_folder_bar_rects(&self) -> ([i32; 4], [i32; 4], [i32; 4]) {
        let w = self.geometry[2];
        let h = self.geometry[3];
        let y = h - FOOTER_HEIGHT + 6;
        let bh = 26;
        let cancel_w = 26;
        let create_w = 64;
        let cancel_x = w - 14 - cancel_w;
        let create_x = cancel_x - 6 - create_w;
        let input_w = (create_x - 6 - 14).max(120);
        (
            [14, y, input_w, bh],
            [create_x, y, create_w, bh],
            [cancel_x, y, cancel_w, bh],
        )
    }

    /// Footer action button rects `[x, y, w, h]` in panel-local coordinates: `(cancel, confirm)`.
    pub fn footer_button_rects(&self) -> ([i32; 4], [i32; 4]) {
        let w = self.geometry[2];
        let h = self.geometry[3];
        let btn_y = h - 38;
        let btn_h = 26;
        let confirm_w = if self.directory_mode { 116 } else { 88 };
        let cancel_w = 78;
        let confirm_x = w - 14 - confirm_w;
        let cancel_x = confirm_x - 8 - cancel_w;
        (
            [cancel_x, btn_y, cancel_w, btn_h],
            [confirm_x, btn_y, confirm_w, btn_h],
        )
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<FilePickerHit> {
        let [px, py, pw, ph] = self.geometry;
        let lx = x as i32 - px;
        let ly = y as i32 - py;
        if lx < 0 || ly < 0 || lx >= pw || ly >= ph {
            return None;
        }
        let in_r = |r: [i32; 4]| lx >= r[0] && lx < r[0] + r[2] && ly >= r[1] && ly < r[1] + r[3];

        let (new_r, up_r, home_r, hid_r) = self.header_button_rects();
        if in_r(new_r) {
            return Some(FilePickerHit::NewFolderBtn);
        }
        if in_r(up_r) {
            return Some(FilePickerHit::UpBtn);
        }
        if in_r(home_r) {
            return Some(FilePickerHit::HomeBtn);
        }
        if in_r(hid_r) {
            return Some(FilePickerHit::HiddenBtn);
        }

        // Breadcrumb bar: y in [38, 62)
        if (38..62).contains(&ly) && lx >= 14 && lx < pw - 14 {
            let mut cx = 18;
            let crumbs = self.breadcrumbs();
            let skip = crumbs.len().saturating_sub(5);
            for (i, (label, path)) in crumbs.iter().skip(skip).enumerate() {
                if i > 0 {
                    cx += 14;
                }
                let seg_w = (label.chars().count().min(16) as i32) * 6 + 12;
                if lx >= cx && lx < cx + seg_w {
                    return Some(FilePickerHit::Breadcrumb(path.clone()));
                }
                cx += seg_w;
            }
        }

        // Filter bar: y in [68, 96)
        if (68..96).contains(&ly) && lx >= 14 && lx < pw - 14 {
            return Some(FilePickerHit::FilterBar);
        }

        // File list rows
        let list_y = HEADER_HEIGHT;
        let (start, count) = self.visible_window();
        if ly >= list_y && ly < list_y + (count as i32) * ROW_HEIGHT && lx >= 12 && lx < pw - 12 {
            let rel = ((ly - list_y) / ROW_HEIGHT) as usize;
            if rel < count {
                return Some(FilePickerHit::Row(start + rel));
            }
        }

        let (cancel_r, confirm_r) = self.footer_button_rects();
        if in_r(cancel_r) {
            return Some(FilePickerHit::CancelBtn);
        }
        if in_r(confirm_r) {
            return Some(FilePickerHit::ConfirmBtn);
        }

        if self.focus == PickerFocus::NewFolder {
            let (input_r, create_r, cancel_nf_r) = self.new_folder_bar_rects();
            if in_r(create_r) {
                return Some(FilePickerHit::CreateFolderBtn);
            }
            if in_r(cancel_nf_r) {
                return Some(FilePickerHit::CancelNewFolderBtn);
            }
            if in_r(input_r) {
                return Some(FilePickerHit::NewFolderBar);
            }
        } else if self.save_mode && ly >= ph - FOOTER_HEIGHT && ly < ph - 42 && lx >= 14 && lx < pw - 14 {
            return Some(FilePickerHit::FilenameBar);
        }

        Some(FilePickerHit::Inside)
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

    #[test]
    fn save_mode_empty_filename_never_returns_bare_directory() {
        let mut fp = FilePickerState::new(1920, 1080);
        // Even if directory_mode was somehow set alongside save_mode, empty filename must not return a dir.
        fp.open("Save As", true, true, Some("/tmp"), None, 1920, 1080);
        fp.entries.clear();
        fp.confirm();
        assert!(fp.visible);
        assert!(fp.pending_result.is_none());

        fp.select_directory();
        assert!(fp.visible);
        assert!(fp.pending_result.is_none());
    }

    #[test]
    fn save_mode_navigation_preserves_filename_and_separates_list_vs_save_focus() {
        let mut fp = FilePickerState::new(1920, 1080);
        fp.open("Save As", true, false, Some("/tmp"), Some("sonic.bin"), 1920, 1080);
        assert_eq!(fp.focus, PickerFocus::Filename);

        // Moving selection switches focus to List so Enter on a dir navigates instead of saving.
        fp.move_selection(0);
        assert_eq!(fp.focus, PickerFocus::List);

        // Toggle back to Filename and confirm saves /tmp/sonic.bin.
        fp.toggle_focus();
        assert_eq!(fp.focus, PickerFocus::Filename);
        fp.confirm();
        assert!(!fp.visible);
        assert_eq!(fp.pending_result, Some(Ok(vec!["file:///tmp/sonic.bin".to_string()])));
    }

    #[test]
    fn directory_mode_create_new_folder_and_select_it() {
        let base = std::env::temp_dir().join(format!(
            "twm_fp_new_dir_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("aaa_existing")).unwrap();

        let mut fp = FilePickerState::new(1920, 1080);
        fp.open(
            "Select Folder",
            false,
            true,
            Some(&base.to_string_lossy()),
            None,
            1920,
            1080,
        );
        assert!(fp.directory_mode);
        assert_eq!(fp.focus, PickerFocus::List);

        // Start new folder creation, type name, and confirm
        fp.start_new_folder();
        assert_eq!(fp.focus, PickerFocus::NewFolder);
        for ch in "zzz_created".chars() {
            fp.input_char(ch);
        }
        assert!(fp.can_create_folder());
        fp.confirm();

        let created_path = base.join("zzz_created");
        assert!(created_path.is_dir());
        assert_eq!(fp.focus, PickerFocus::List);
        assert_eq!(
            fp.filtered_entries().get(fp.selected_index).map(|e| e.name.as_str()),
            Some("zzz_created")
        );

        // Selecting directory now picks the newly created folder
        fp.confirm_primary_action();
        assert!(!fp.visible);
        assert_eq!(
            fp.pending_result,
            Some(Ok(vec![format!("file://{}", created_path.to_string_lossy())]))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn new_folder_escape_and_validation() {
        let base = std::env::temp_dir().join(format!(
            "twm_fp_new_dir_err_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("dup")).unwrap();

        let mut fp = FilePickerState::new(1920, 1080);
        fp.open(
            "Select Folder",
            false,
            true,
            Some(&base.to_string_lossy()),
            None,
            1920,
            1080,
        );

        // Escape during NewFolder only cancels NewFolder, not the whole picker
        fp.start_new_folder();
        assert_eq!(fp.focus, PickerFocus::NewFolder);
        fp.escape();
        assert!(fp.visible);
        assert_eq!(fp.focus, PickerFocus::List);

        // Duplicate folder name shows error and keeps NewFolder focus
        fp.start_new_folder();
        for ch in "dup".chars() {
            fp.input_char(ch);
        }
        assert!(!fp.create_new_folder());
        assert!(fp.new_folder_error.is_some());
        assert_eq!(fp.focus, PickerFocus::NewFolder);

        // Backspace clears error
        fp.backspace();
        assert!(fp.new_folder_error.is_none());

        // Hit-testing header "+ Dir" and footer "Create" / "x"
        let [px, py, _, _] = fp.geometry;
        let (new_r, _, _, _) = fp.header_button_rects();
        assert_eq!(
            fp.hit_test((px + new_r[0] + 2) as f64, (py + new_r[1] + 2) as f64),
            Some(FilePickerHit::NewFolderBtn)
        );
        let (_, create_r, cancel_nf_r) = fp.new_folder_bar_rects();
        assert_eq!(
            fp.hit_test((px + create_r[0] + 2) as f64, (py + create_r[1] + 2) as f64),
            Some(FilePickerHit::CreateFolderBtn)
        );
        assert_eq!(
            fp.hit_test((px + cancel_nf_r[0] + 2) as f64, (py + cancel_nf_r[1] + 2) as f64),
            Some(FilePickerHit::CancelNewFolderBtn)
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
