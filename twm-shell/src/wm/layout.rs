//! dwl / dwm-style layout engine.
//!
//! Implements:
//! - `[]=` (Tile): Master-stack layout. Master window(s) occupy `mfact * width`,
//!   stack windows divide remainder vertically.
//! - `><>` (Float): Floating windows retain arbitrary `[x, y, w, h]` geometry.
//! - `[M]` (Monocle): All visible windows maximized to the output work area (minus status bar).
//! - `###` (Grid): Equal subdivision grid layout for multi-window overview.

use crate::WindowEntry;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Tile,
    Float,
    Monocle,
    Grid,
}

impl std::str::FromStr for LayoutKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "tile" | "[]=" | "tiled" => Ok(LayoutKind::Tile),
            "float" | "><>" | "floating" => Ok(LayoutKind::Float),
            "monocle" | "[m]" => Ok(LayoutKind::Monocle),
            "grid" | "###" => Ok(LayoutKind::Grid),
            other => Err(format!("Unknown layout: {other}")),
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
            LayoutKind::Float => "float",
            LayoutKind::Monocle => "monocle",
            LayoutKind::Grid => "grid",
        }
    }

    pub fn symbol(&self) -> &'static str {
        match self {
            LayoutKind::Tile => "[]=",
            LayoutKind::Float => "><>",
            LayoutKind::Monocle => "[M]",
            LayoutKind::Grid => "###",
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

/// Compute pixel-exact geometries for each visible window.
///
/// Output geometry is `[x, y, width, height]`.
/// Bar reservation starts at `y = output_geometry[1] + bar_height`.
pub fn calculate_geometries(
    layout: LayoutKind,
    windows: &[&WindowEntry],
    output_geometry: [i32; 4],
    bar_height: u32,
    mfact: f32,
    nmaster: u32,
) -> Vec<[i32; 4]> {
    if windows.is_empty() {
        return Vec::new();
    }

    let work = WorkArea::new(output_geometry, bar_height);
    let mut results = vec![[0, 0, 0, 0]; windows.len()];

    // Separate windows that bypass normal tiling:
    // 1. Fullscreen windows cover the whole output area [0, 0, W, H]
    // 2. Floating windows (when layout is NOT Float) keep their floating geometry
    let mut tiled_indices = Vec::new();

    for (i, win) in windows.iter().enumerate() {
        if win.fullscreen {
            results[i] = output_geometry;
        } else if win.floating && layout != LayoutKind::Float {
            results[i] = win.floating_geometry.unwrap_or_else(|| {
                if win.geometry[2] > 0 && win.geometry[3] > 0 {
                    win.geometry
                } else {
                    let w = (work.width * 3 / 5).max(400).min(work.width);
                    let h = (work.height * 3 / 5).max(300).min(work.height);
                    let x = work.x + (work.width - w) / 2;
                    let y = work.y + (work.height - h) / 2;
                    [x, y, w, h]
                }
            });
        } else {
            tiled_indices.push(i);
        }
    }

    if tiled_indices.is_empty() {
        return results;
    }

    let n = tiled_indices.len();

    match layout {
        LayoutKind::Tile => {
            let m_count = (nmaster as usize).max(1);
            if n <= m_count {
                // All visible windows occupy master width (full work area)
                let h_splits = split_dimension(work.height, n);
                for (slot, &idx) in tiled_indices.iter().enumerate() {
                    let (y_off, h) = h_splits[slot];
                    results[idx] = [work.x, work.y + y_off, work.width, h];
                }
            } else {
                // Master-stack split
                let master_w = ((work.width as f32) * mfact).round() as i32;
                let stack_w = work.width - master_w;

                let master_indices = &tiled_indices[..m_count];
                let stack_indices = &tiled_indices[m_count..];

                let master_h_splits = split_dimension(work.height, master_indices.len());
                for (slot, &idx) in master_indices.iter().enumerate() {
                    let (y_off, h) = master_h_splits[slot];
                    results[idx] = [work.x, work.y + y_off, master_w, h];
                }

                let stack_h_splits = split_dimension(work.height, stack_indices.len());
                for (slot, &idx) in stack_indices.iter().enumerate() {
                    let (y_off, h) = stack_h_splits[slot];
                    results[idx] = [work.x + master_w, work.y + y_off, stack_w, h];
                }
            }
        }

        LayoutKind::Monocle => {
            for &idx in &tiled_indices {
                results[idx] = [work.x, work.y, work.width, work.height];
            }
        }

        LayoutKind::Float => {
            for &idx in &tiled_indices {
                let win = windows[idx];
                results[idx] = win.floating_geometry.unwrap_or_else(|| {
                    if win.geometry[2] > 0 && win.geometry[3] > 0 {
                        win.geometry
                    } else {
                        let w = (work.width * 3 / 5).max(400).min(work.width);
                        let h = (work.height * 3 / 5).max(300).min(work.height);
                        let x = work.x + (work.width - w) / 2;
                        let y = work.y + (work.height - h) / 2;
                        [x, y, w, h]
                    }
                });
            }
        }

        LayoutKind::Grid => {
            let cols = (n as f32).sqrt().ceil() as usize;
            let rows = n.div_ceil(cols);
            let row_splits = split_dimension(work.height, rows);

            for (slot, &idx) in tiled_indices.iter().enumerate() {
                let r = slot / cols;
                let c = slot % cols;
                let windows_in_this_row = if r == rows - 1 {
                    n - r * cols
                } else {
                    cols
                };
                let col_splits = split_dimension(work.width, windows_in_this_row);
                let (x_off, w) = col_splits[c];
                let (y_off, h) = row_splits[r];
                results[idx] = [work.x + x_off, work.y + y_off, w, h];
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
        // Master gets 55% of 1920 = 1056 width
        assert_eq!(geoms[0], [0, 24, 1056, 1056]);
        // Stack gets 1920 - 1056 = 864 width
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
    fn test_monocle_layout() {
        let w1 = make_test_window(1);
        let w2 = make_test_window(2);
        let windows = [&w1, &w2];
        let geoms = calculate_geometries(
            LayoutKind::Monocle,
            &windows,
            [0, 0, 1920, 1080],
            24,
            0.55,
            1,
        );
        assert_eq!(geoms.len(), 2);
        assert_eq!(geoms[0], [0, 24, 1920, 1056]);
        assert_eq!(geoms[1], [0, 24, 1920, 1056]);
    }

    #[test]
    fn test_grid_layout_four_windows() {
        let w1 = make_test_window(1);
        let w2 = make_test_window(2);
        let w3 = make_test_window(3);
        let w4 = make_test_window(4);
        let windows = [&w1, &w2, &w3, &w4];
        let geoms = calculate_geometries(
            LayoutKind::Grid,
            &windows,
            [0, 0, 1920, 1080],
            24,
            0.55,
            1,
        );
        assert_eq!(geoms.len(), 4);
        assert_eq!(geoms[0], [0, 24, 960, 528]);
        assert_eq!(geoms[1], [960, 24, 960, 528]);
        assert_eq!(geoms[2], [0, 552, 960, 528]);
        assert_eq!(geoms[3], [960, 552, 960, 528]);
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
