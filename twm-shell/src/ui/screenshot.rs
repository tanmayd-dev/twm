//! Native screenshot & frozen region/window/screen capture state for `twm`.

use crate::ui::notifications::NotificationUrgency;
use crate::WindowEntry;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotMode {
    Region,
    Window,
    Screen,
}

impl ScreenshotMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "region" | "area" => Some(Self::Region),
            "window" | "win" => Some(Self::Window),
            "screen" | "full" | "output" => Some(Self::Screen),
            _ => None,
        }
    }
}

pub type ScreenshotCommitJob = (Vec<u8>, u32, u32, [i32; 4], u64);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScreenshotState {
    pub active: bool,
    pub mode: Option<ScreenshotMode>,
    pub dragging: bool,
    pub drag_start: [i32; 2],
    pub drag_current: [i32; 2],
    pub hovered_window_id: Option<u32>,
    pub hovered_rect: Option<[i32; 4]>,
    pub hovered_label: String,
    pub output_w: i32,
    pub output_h: i32,
    pub frozen_w: u32,
    pub frozen_h: u32,
    pub capture_seq: u64,
    #[serde(skip)]
    pub frozen_rgba: Vec<u8>,
    /// Set by keybindings / IPC to request a live GPU frozen-frame capture on the next render pass.
    #[serde(skip)]
    pub open_pending: Option<ScreenshotMode>,
    /// Set when the user confirms a region or window crop to save asynchronously.
    #[serde(skip)]
    pub pending_commit: Option<[i32; 4]>,
}

impl ScreenshotState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        Self {
            output_w: output_w.max(1),
            output_h: output_h.max(1),
            ..Self::default()
        }
    }

    pub fn request(&mut self, mode: ScreenshotMode) {
        self.open_pending = Some(mode);
        self.dragging = false;
        self.pending_commit = None;
    }

    pub fn open_with_frame(
        &mut self,
        mode: ScreenshotMode,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
        windows: &[WindowEntry],
        pointer_pos: (i32, i32),
    ) {
        self.active = true;
        self.mode = Some(mode);
        self.dragging = false;
        self.drag_start = [pointer_pos.0, pointer_pos.1];
        self.drag_current = [pointer_pos.0, pointer_pos.1];
        self.output_w = w.max(1) as i32;
        self.output_h = h.max(1) as i32;
        self.frozen_w = w;
        self.frozen_h = h;
        self.frozen_rgba = rgba;
        self.hovered_window_id = None;
        self.hovered_rect = None;
        self.hovered_label.clear();
        self.capture_seq = self.capture_seq.wrapping_add(1);
        if mode == ScreenshotMode::Window {
            self.update_hover(pointer_pos.0, pointer_pos.1, windows);
        }
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.mode = None;
        self.dragging = false;
        self.hovered_window_id = None;
        self.hovered_rect = None;
        self.hovered_label.clear();
        self.pending_commit = None;
        self.open_pending = None;
        self.frozen_rgba.clear();
        self.frozen_w = 0;
        self.frozen_h = 0;
        self.capture_seq = self.capture_seq.wrapping_add(1);
    }

    pub fn selection_rect(&self) -> Option<[i32; 4]> {
        if !self.dragging && self.mode != Some(ScreenshotMode::Region) {
            return None;
        }
        let x0 = self.drag_start[0].min(self.drag_current[0]).clamp(0, self.output_w);
        let y0 = self.drag_start[1].min(self.drag_current[1]).clamp(0, self.output_h);
        let x1 = self.drag_start[0].max(self.drag_current[0]).clamp(0, self.output_w);
        let y1 = self.drag_start[1].max(self.drag_current[1]).clamp(0, self.output_h);
        let w = x1 - x0;
        let h = y1 - y0;
        if w >= 2 && h >= 2 {
            Some([x0, y0, w, h])
        } else {
            None
        }
    }

    pub fn active_highlight_rect(&self) -> Option<[i32; 4]> {
        match self.mode {
            Some(ScreenshotMode::Region) if self.dragging => self.selection_rect(),
            Some(ScreenshotMode::Window) => self.hovered_rect,
            _ => None,
        }
    }

    pub fn begin_drag(&mut self, x: i32, y: i32) {
        if self.mode == Some(ScreenshotMode::Region) {
            self.dragging = true;
            self.drag_start = [x.clamp(0, self.output_w), y.clamp(0, self.output_h)];
            self.drag_current = self.drag_start;
            self.capture_seq = self.capture_seq.wrapping_add(1);
        }
    }

    pub fn update_pointer(&mut self, x: i32, y: i32, windows: &[WindowEntry]) {
        if !self.active {
            return;
        }
        match self.mode {
            Some(ScreenshotMode::Region) => {
                self.drag_current = [x.clamp(0, self.output_w), y.clamp(0, self.output_h)];
                if self.dragging {
                    self.capture_seq = self.capture_seq.wrapping_add(1);
                }
            }
            Some(ScreenshotMode::Window) => {
                let prev = self.hovered_window_id;
                self.update_hover(x, y, windows);
                if self.hovered_window_id != prev {
                    self.capture_seq = self.capture_seq.wrapping_add(1);
                }
            }
            _ => {}
        }
    }

    pub fn update_hover(&mut self, x: i32, y: i32, windows: &[WindowEntry]) {
        self.hovered_window_id = None;
        self.hovered_rect = None;
        self.hovered_label.clear();
        // Iterate in reverse so topmost/focused windows match first.
        for win in windows.iter().rev() {
            if !win.visible {
                continue;
            }
            let [wx, wy, ww, wh] = win.geometry;
            if ww <= 0 || wh <= 0 {
                continue;
            }
            if x >= wx && x < wx + ww && y >= wy && y < wy + wh {
                let cx0 = wx.clamp(0, self.output_w);
                let cy0 = wy.clamp(0, self.output_h);
                let cx1 = (wx + ww).clamp(0, self.output_w);
                let cy1 = (wy + wh).clamp(0, self.output_h);
                if cx1 > cx0 && cy1 > cy0 {
                    self.hovered_window_id = Some(win.id);
                    self.hovered_rect = Some([cx0, cy0, cx1 - cx0, cy1 - cy0]);
                    let app = if win.app_id.is_empty() {
                        "window"
                    } else {
                        &win.app_id
                    };
                    if win.title.is_empty() {
                        self.hovered_label = format!("{app} ({}x{})", cx1 - cx0, cy1 - cy0);
                    } else {
                        let t: String = win.title.chars().take(40).collect();
                        self.hovered_label = format!("{app} | {t} ({}x{})", cx1 - cx0, cy1 - cy0);
                    }
                    return;
                }
            }
        }
    }

    pub fn confirm_current(&mut self) -> Option<[i32; 4]> {
        if !self.active {
            return None;
        }
        let rect = match self.mode {
            Some(ScreenshotMode::Region) => {
                let r = self.selection_rect();
                self.dragging = false;
                r
            }
            Some(ScreenshotMode::Window) => self.hovered_rect,
            Some(ScreenshotMode::Screen) => Some([0, 0, self.output_w, self.output_h]),
            None => None,
        }?;
        self.pending_commit = Some(rect);
        Some(rect)
    }

    pub fn take_commit_job(&mut self) -> Option<ScreenshotCommitJob> {
        let rect = self.pending_commit.take()?;
        let rgba = std::mem::take(&mut self.frozen_rgba);
        let w = self.frozen_w;
        let h = self.frozen_h;
        let seq = self.capture_seq;
        self.active = false;
        self.mode = None;
        self.dragging = false;
        self.hovered_window_id = None;
        self.hovered_rect = None;
        self.hovered_label.clear();
        self.frozen_w = 0;
        self.frozen_h = 0;
        if rgba.is_empty() || w == 0 || h == 0 {
            return None;
        }
        Some((rgba, w, h, rect, seq))
    }
}

pub fn default_screenshot_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SCREENSHOT_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join("Pictures").join("Screenshots");
    }
    PathBuf::from("/tmp")
}

pub fn make_screenshot_path(dir: &Path, seq: u64) -> PathBuf {
    let ts = format_local_timestamp();
    let suffix = (seq % 100_000).max(1);
    dir.join(format!("{ts}_{suffix}.png"))
}

fn format_local_timestamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ptr = unsafe { libc::localtime_r(&now, &mut tm) };
    if ptr.is_null() {
        return format!("{now}");
    }
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

pub fn crop_rgba(src: &[u8], src_w: u32, src_h: u32, rect: [i32; 4]) -> (u32, u32, Vec<u8>) {
    if src_w == 0 || src_h == 0 || src.len() < (src_w as usize * src_h as usize * 4) {
        return (0, 0, Vec::new());
    }
    let x0 = rect[0].max(0).min(src_w as i32) as u32;
    let y0 = rect[1].max(0).min(src_h as i32) as u32;
    let x1 = (rect[0].saturating_add(rect[2])).max(0).min(src_w as i32) as u32;
    let y1 = (rect[1].saturating_add(rect[3])).max(0).min(src_h as i32) as u32;
    if x1 <= x0 || y1 <= y0 {
        return (0, 0, Vec::new());
    }
    let cw = x1 - x0;
    let ch = y1 - y0;
    let src_stride = src_w as usize * 4;
    let dst_stride = cw as usize * 4;
    let mut out = vec![0u8; dst_stride * ch as usize];
    for row in 0..ch as usize {
        let s_off = (y0 as usize + row) * src_stride + x0 as usize * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&src[s_off..s_off + dst_stride]);
    }
    (cw, ch, out)
}

/// Crop `rgba`, write PNG to `SCREENSHOT_DIR` (or `~/Pictures/Screenshots`), copy it to the
/// native clipboard, and show an Unokai toast notification.
pub fn commit_capture_async(
    shell_state: Arc<Mutex<crate::ShellState>>,
    rgba: Vec<u8>,
    src_w: u32,
    src_h: u32,
    rect: [i32; 4],
    seq: u64,
) {
    std::thread::spawn(move || {
        let (cw, ch, cropped) = crop_rgba(&rgba, src_w, src_h, rect);
        if cw == 0 || ch == 0 {
            if let Ok(mut s) = shell_state.lock() {
                s.notifications.push(
                    "twm Screenshot".into(),
                    0,
                    "Screenshot Failed".into(),
                    "Empty capture region".into(),
                    NotificationUrgency::Critical,
                    3500,
                    Instant::now(),
                );
                s.wake_compositor();
            }
            return;
        }
        let dir = default_screenshot_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            if let Ok(mut s) = shell_state.lock() {
                s.notifications.push(
                    "twm Screenshot".into(),
                    0,
                    "Screenshot Failed".into(),
                    format!("Cannot create directory: {e}"),
                    NotificationUrgency::Critical,
                    4000,
                    Instant::now(),
                );
                s.wake_compositor();
            }
            return;
        }
        let path = make_screenshot_path(&dir, seq);
        if let Err(e) = crate::ui::render::write_png_rgba(cw, ch, &cropped, &path) {
            if let Ok(mut s) = shell_state.lock() {
                s.notifications.push(
                    "twm Screenshot".into(),
                    0,
                    "Screenshot Failed".into(),
                    format!("PNG write failed: {e}"),
                    NotificationUrgency::Critical,
                    4000,
                    Instant::now(),
                );
                s.wake_compositor();
            }
            return;
        }
        let png_bytes = std::fs::read(&path).unwrap_or_default();
        if let Ok(mut s) = shell_state.lock() {
            if !png_bytes.is_empty() {
                s.clipboard
                    .push_image("image/png".into(), png_bytes.clone());
                let copy = crate::ui::clipboard::ClipboardCopy::Image {
                    mime: "image/png".into(),
                    bytes: png_bytes,
                };
                s.clipboard.server_copy = Some(copy.clone());
                s.clipboard.pending_copy = Some(copy);
            }
            let display_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            s.notifications.push(
                "twm Screenshot".into(),
                0,
                format!("Saved {cw}x{ch}"),
                format!("{display_name} (copied)"),
                NotificationUrgency::Normal,
                3500,
                Instant::now(),
            );
            s.wake_compositor();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_rgba_extracts_subrect_accurately() {
        // 4x2 image where each pixel is [x, y, 100, 255]
        let mut src = Vec::new();
        for y in 0..2u8 {
            for x in 0..4u8 {
                src.extend_from_slice(&[x, y, 100, 255]);
            }
        }
        let (cw, ch, out) = crop_rgba(&src, 4, 2, [1, 0, 2, 2]);
        assert_eq!((cw, ch), (2, 2));
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(&out[0..4], &[1, 0, 100, 255]);
        assert_eq!(&out[4..8], &[2, 0, 100, 255]);
        assert_eq!(&out[8..12], &[1, 1, 100, 255]);
        assert_eq!(&out[12..16], &[2, 1, 100, 255]);
    }

    #[test]
    fn selection_rect_normalizes_reverse_drag() {
        let mut st = ScreenshotState::new(1920, 1080);
        st.open_with_frame(ScreenshotMode::Region, 1920, 1080, vec![0; 4], &[], (0, 0));
        st.begin_drag(500, 400);
        st.update_pointer(200, 150, &[]);
        assert_eq!(st.selection_rect(), Some([200, 150, 300, 250]));
    }

    #[test]
    fn window_hover_picks_topmost_visible_window() {
        let mut st = ScreenshotState::new(1920, 1080);
        let wins = vec![
            WindowEntry {
                id: 1,
                title: "bg".into(),
                app_id: "foot".into(),
                tag: 1,
                geometry: [100, 100, 800, 600],
                floating: false,
                fullscreen: false,
                focused: false,
                visible: true,
                floating_geometry: None,
                output_name: String::new(),
                scratchpad: false,
                swallowed_by: None,
                pid: None,
            },
            WindowEntry {
                id: 2,
                title: "top".into(),
                app_id: "firefox".into(),
                tag: 1,
                geometry: [200, 200, 400, 300],
                floating: true,
                fullscreen: false,
                focused: true,
                visible: true,
                floating_geometry: None,
                output_name: String::new(),
                scratchpad: false,
                swallowed_by: None,
                pid: None,
            },
        ];
        st.open_with_frame(ScreenshotMode::Window, 1920, 1080, vec![0; 4], &wins, (250, 250));
        assert_eq!(st.hovered_window_id, Some(2));
        assert_eq!(st.hovered_rect, Some([200, 200, 400, 300]));
        assert!(st.hovered_label.contains("firefox"));
        assert_eq!(st.confirm_current(), Some([200, 200, 400, 300]));
    }
}
