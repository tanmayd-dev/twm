//! dwl / dwm-style master-stack tiling layout engine with configurable gaps.
//!
//! Implements `[]=` (Tile): Master window(s) occupy `mfact * width`,
//! stack windows divide remainder vertically.

use crate::WindowEntry;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Tile,
}

impl std::str::FromStr for LayoutKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        if t.eq_ignore_ascii_case("tile") || t == "[]=" || t.eq_ignore_ascii_case("tiled") {
            Ok(LayoutKind::Tile)
        } else {
            Err(format!("Unknown layout: {t}"))
        }
    }
}

impl std::fmt::Display for LayoutKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

impl LayoutKind {
    pub fn name(&self) -> &'static str {
        match self {
            LayoutKind::Tile => "tile",
        }
    }

    pub fn symbol(&self) -> &'static str {
        match self {
            LayoutKind::Tile => "[]=",
        }
    }
}

/// Usable screen area excluding status bar and margins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WorkArea {
    pub fn new(output_geometry: [i32; 4], bar_height: u32) -> Self {
        let x = output_geometry[0];
        let y = output_geometry[1] + bar_height as i32;
        let width = output_geometry[2].max(1);
        let height = (output_geometry[3] - bar_height as i32).max(1);
        WorkArea {
            x,
            y,
            width,
            height,
        }
    }

    pub fn inset(self, pad: i32) -> Self {
        if pad <= 0 {
            return self;
        }
        let p = pad.min((self.width - 1) / 2).min((self.height - 1) / 2).max(0);
        WorkArea {
            x: self.x + p,
            y: self.y + p,
            width: (self.width - 2 * p).max(1),
            height: (self.height - 2 * p).max(1),
        }
    }
}

/// Helper: evenly distribute `total` pixels across `count` partitions without rounding drift.
pub fn split_dimension(total: i32, count: usize) -> Vec<(i32, i32)> {
    if count == 0 {
        return Vec::new();
    }
    let mut res = Vec::with_capacity(count);
    let mut rem_total = total;
    let mut offset = 0;
    for i in 0..count {
        let rem_count = (count - i) as i32;
        let size = rem_total / rem_count;
        res.push((offset, size));
        offset += size;
        rem_total -= size;
    }
    res
}

fn default_floating_rect(work: WorkArea) -> [i32; 4] {
    let w = (work.width * 3 / 5).max(400).min(work.width);
    let h = (work.height * 3 / 5).max(300).min(work.height);
    let x = work.x + (work.width - w) / 2;
    let y = work.y + (work.height - h) / 2;
    [x, y, w, h]
}

/// Apply inner gap inset to a tiled cell.
#[inline]
fn apply_cell_gap(rect: [i32; 4], gap: i32) -> [i32; 4] {
    if gap <= 0 {
        return rect;
    }
    let half = gap / 2;
    let g2 = half * 2;
    [
        rect[0] + half,
        rect[1] + half,
        (rect[2] - g2).max(40),
        (rect[3] - g2).max(40),
    ]
}

/// Compute pixel-exact geometries for each visible window (zero gaps).
pub fn calculate_geometries(
    layout: LayoutKind,
    windows: &[&WindowEntry],
    output_geometry: [i32; 4],
    bar_height: u32,
    mfact: f32,
    nmaster: u32,
) -> Vec<[i32; 4]> {
    calculate_geometries_with_gaps(
        layout,
        windows,
        output_geometry,
        bar_height,
        mfact,
        nmaster,
        0,
        0,
    )
}

/// Assign a column of `indices` across `total_height` without intermediate allocations.
#[inline]
fn assign_tile_column(
    results: &mut [[i32; 4]],
    indices: &[usize],
    x: i32,
    y: i32,
    width: i32,
    total_height: i32,
    cell_gap: i32,
) {
    let count = indices.len();
    let mut rem_total = total_height;
    let mut offset = 0;
    for (i, &idx) in indices.iter().enumerate() {
        let rem_count = (count - i) as i32;
        let size = rem_total / rem_count;
        results[idx] = apply_cell_gap([x, y + offset, width, size], cell_gap);
        offset += size;
        rem_total -= size;
    }
}

/// Compute pixel-exact geometries for each visible window with inner/outer gaps.
#[allow(clippy::too_many_arguments)]
pub fn calculate_geometries_with_gaps(
    layout: LayoutKind,
    windows: &[&WindowEntry],
    output_geometry: [i32; 4],
    bar_height: u32,
    mfact: f32,
    nmaster: u32,
    gaps_inner: i32,
    gaps_outer: i32,
) -> Vec<[i32; 4]> {
    if windows.is_empty() {
        return Vec::new();
    }

    let raw_work = WorkArea::new(output_geometry, bar_height);
    let work = raw_work.inset(gaps_outer);
    let mut results = vec![[0, 0, 0, 0]; windows.len()];

    let mut stack_buf = [0usize; 32];
    let mut heap_buf: Vec<usize> = Vec::new();
    let mut tiled_len = 0usize;

    for (i, win) in windows.iter().enumerate() {
        if win.fullscreen {
            results[i] = output_geometry;
        } else if win.floating {
            results[i] = win.floating_geometry.unwrap_or_else(|| {
                if win.geometry[2] > 0 && win.geometry[3] > 0 {
                    win.geometry
                } else {
                    default_floating_rect(raw_work)
                }
            });
        } else if tiled_len < stack_buf.len() && heap_buf.is_empty() {
            stack_buf[tiled_len] = i;
            tiled_len += 1;
        } else {
            if heap_buf.is_empty() {
                heap_buf.reserve(windows.len());
                heap_buf.extend_from_slice(&stack_buf[..tiled_len]);
            }
            heap_buf.push(i);
        }
    }

    let tiled_indices: &[usize] = if heap_buf.is_empty() {
        &stack_buf[..tiled_len]
    } else {
        &heap_buf
    };

    if tiled_indices.is_empty() {
        return results;
    }

    let n = tiled_indices.len();
    let cell_gap = if n <= 1 { 0 } else { gaps_inner };

    match layout {
        LayoutKind::Tile => {
            let m_count = (nmaster as usize).max(1);
            if n <= m_count {
                assign_tile_column(
                    &mut results,
                    tiled_indices,
                    work.x,
                    work.y,
                    work.width,
                    work.height,
                    cell_gap,
                );
            } else {
                let master_w = ((work.width as f32) * mfact).round() as i32;
                let stack_w = work.width - master_w;

                assign_tile_column(
                    &mut results,
                    &tiled_indices[..m_count],
                    work.x,
                    work.y,
                    master_w,
                    work.height,
                    cell_gap,
                );
                assign_tile_column(
                    &mut results,
                    &tiled_indices[m_count..],
                    work.x + master_w,
                    work.y,
                    stack_w,
                    work.height,
                    cell_gap,
                );
            }
        }
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_window(id: u32) -> WindowEntry {
        WindowEntry {
            id,
            title: format!("Window {id}"),
            app_id: "test".to_string(),
            tag: 1,
            geometry: [0, 0, 0, 0],
            floating: false,
            fullscreen: false,
            focused: false,
            visible: true,
            floating_geometry: None,
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        }
    }

    #[test]
    fn test_single_window_tile_full_work_area() {
        let w1 = make_test_window(1);
        let windows = [&w1];
        let geoms = calculate_geometries(
            LayoutKind::Tile,
            &windows,
            [0, 0, 1920, 1080],
            24,
            0.55,
            1,
        );
        assert_eq!(geoms.len(), 1);
        assert_eq!(geoms[0], [0, 24, 1920, 1056]);
    }

    #[test]
    fn test_two_windows_tile_master_stack_split() {
        let w1 = make_test_window(1);
        let w2 = make_test_window(2);
        let windows = [&w1, &w2];
        let geoms = calculate_geometries(
            LayoutKind::Tile,
            &windows,
            [0, 0, 1920, 1080],
            24,
            0.55,
            1,
        );
        assert_eq!(geoms.len(), 2);
        assert_eq!(geoms[0], [0, 24, 1056, 1056]);
        assert_eq!(geoms[1], [1056, 24, 864, 1056]);
    }

    #[test]
    fn test_three_windows_tile_stack_split_vertically() {
        let w1 = make_test_window(1);
        let w2 = make_test_window(2);
        let w3 = make_test_window(3);
        let windows = [&w1, &w2, &w3];
        let geoms = calculate_geometries(
            LayoutKind::Tile,
            &windows,
            [0, 0, 1920, 1080],
            24,
            0.55,
            1,
        );
        assert_eq!(geoms.len(), 3);
        assert_eq!(geoms[0], [0, 24, 1056, 1056]);
        assert_eq!(geoms[1], [1056, 24, 864, 528]);
        assert_eq!(geoms[2], [1056, 552, 864, 528]);
    }

    #[test]
    fn test_fullscreen_window_overrides_layout() {
        let mut w1 = make_test_window(1);
        w1.fullscreen = true;
        let w2 = make_test_window(2);
        let windows = [&w1, &w2];
        let geoms = calculate_geometries(
            LayoutKind::Tile,
            &windows,
            [0, 0, 1920, 1080],
            24,
            0.55,
            1,
        );
        assert_eq!(geoms[0], [0, 0, 1920, 1080]);
        assert_eq!(geoms[1], [0, 24, 1920, 1056]);
    }
}
