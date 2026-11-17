//! Headless Framebuffer Compositing and Screenshot Capture (`twm-shell/src/ui/render.rs`)
//!
//! Renders the compositor frame (background, windows, status bar, dock, spotlight,
//! and battery perimeter border) into an in-memory RGBA framebuffer and saves to PNG.

use anyhow::{Context, Result};
use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Render the complete scene graph to an RGBA pixel buffer (1920x1080).
pub fn render_frame(state: &crate::ShellState, width: u32, height: u32) -> Vec<u8> {
    let mut buffer = vec![0u8; (width * height * 4) as usize];

    // 1. Fill desktop background (#1e1e2e)
    fill_rect(&mut buffer, (width, height), [0, 0, width as i32, height as i32], [0x1e, 0x1e, 0x2e, 0xff]);

    // 2. Visible Windows
    for w in &state.windows {
        if crate::wm::is_window_visible(w.tag, state.active_tags) {
            let [wx, wy, ww, wh] = w.geometry;
            // Interior
            fill_rect(&mut buffer, (width, height), [wx, wy, ww, wh], [0x28, 0x28, 0x38, 0xff]);

            // Border
            let border_color = if w.focused {
                [0x88, 0xaa, 0xff, 0xff] // COLOR_BORDER_FOCUSED
            } else {
                [0x44, 0x44, 0x55, 0xff] // COLOR_BORDER_NORMAL
            };
            draw_border(&mut buffer, (width, height), [wx, wy, ww, wh], crate::config::BORDER_WIDTH as i32, border_color);
        }
    }

    // 3. Status Bar
    if state.bar.visible {
        let [bx, by, bw, bh] = state.bar.geometry;
        fill_rect(&mut buffer, (width, height), [bx, by, bw, bh], [0x18, 0x18, 0x25, 0xff]);
        // Bottom divider
        fill_rect(&mut buffer, (width, height), [bx, by + bh - 1, bw, 1], [0x31, 0x32, 0x44, 0xff]);

        // Native close button [X]
        let [cx, cy, cw, ch] = state.bar.close_button_rect;
        fill_rect(&mut buffer, (width, height), [cx, cy, cw, ch], [0x45, 0x47, 0x5a, 0xff]);
        draw_border(&mut buffer, (width, height), [cx, cy, cw, ch], 1, [0x6c, 0x70, 0x86, 0xff]);
    }

    // 4. Empty-Workspace Dock
    let visible_windows_count = state
        .windows
        .iter()
        .filter(|w| crate::wm::is_window_visible(w.tag, state.active_tags))
        .count();

    if state.dock.is_visible(visible_windows_count) {
        let [dx, dy, dw, dh] = state.dock.geometry;
        fill_rect(&mut buffer, (width, height), [dx, dy, dw, dh], [0x24, 0x27, 0x3a, 0xf0]);
        draw_border(&mut buffer, (width, height), [dx, dy, dw, dh], 2, [0x5b, 0x60, 0x78, 0xff]);
    }

    // 5. Spotlight HUD
    if state.spotlight.visible {
        let [sx, sy, sw, sh] = state.spotlight.geometry;
        fill_rect(&mut buffer, (width, height), [sx, sy, sw, sh], [0x1e, 0x1e, 0x2e, 0xf8]);
        draw_border(&mut buffer, (width, height), [sx, sy, sw, sh], 2, [0xcb, 0xa6, 0xf7, 0xff]);
    }

    // 6. Low-Battery Perimeter Alert (#FF2020)
    if state.battery.perimeter_border.active {
        let thickness = state.battery.perimeter_border.thickness_px as i32;
        let red = [0xff, 0x20, 0x20, 0xff];
        // Perimeter border along the entire screen edge
        draw_border(&mut buffer, (width, height), [0, 0, width as i32, height as i32], thickness, red);
    }

    // 7. Radial Pie Menu
    if state.radial_menu.visible {
        let [cx, cy] = state.radial_menu.center;
        let r = state.radial_menu.radius as i32;
        let rx = cx - r;
        let ry = cy - r;
        let rw = r * 2;
        let rh = r * 2;
        fill_rect(&mut buffer, (width, height), [rx, ry, rw, rh], [0x18, 0x18, 0x25, 0xe0]);
        draw_border(&mut buffer, (width, height), [rx, ry, rw, rh], 3, [0x89, 0xb4, 0xfa, 0xff]);
    }

    // 8. Virtual On-Screen Keyboard
    if state.osk.visible {
        let [ox, oy, ow, oh] = state.osk.geometry;
        fill_rect(&mut buffer, (width, height), [ox, oy, ow, oh], [0x1e, 0x1e, 0x2e, 0xf0]);
        draw_border(&mut buffer, (width, height), [ox, oy, ow, oh], 2, [0xf5, 0xc2, 0xe7, 0xff]);
    }

    buffer
}

/// Capture screenshot to PNG file.
pub fn capture_screenshot(state: &crate::ShellState, output_path: &Path) -> Result<()> {
    let width = 1920;
    let height = 1080;
    let buffer = render_frame(state, width, height);

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating directory {}", parent.display()))?;
    }

    write_png_rgba(width, height, &buffer, output_path)
}

// ---------------------------------------------------------------------------
// Drawing Primitives
// ---------------------------------------------------------------------------

fn fill_rect(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    color: [u8; 4],
) {
    let (screen_w, screen_h) = screen_size;
    let [x, y, w, h] = rect;
    let x0 = x.clamp(0, screen_w as i32) as usize;
    let x1 = (x + w).clamp(0, screen_w as i32) as usize;
    let y0 = y.clamp(0, screen_h as i32) as usize;
    let y1 = (y + h).clamp(0, screen_h as i32) as usize;

    for py in y0..y1 {
        let row_start = (py * screen_w as usize) * 4;
        for px in x0..x1 {
            let offset = row_start + px * 4;
            buffer[offset..offset + 4].copy_from_slice(&color);
        }
    }
}

fn draw_border(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    thickness: i32,
    color: [u8; 4],
) {
    if thickness <= 0 {
        return;
    }
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 {
        return;
    }
    // Top
    fill_rect(buffer, screen_size, [x, y, w, thickness], color);
    // Bottom
    fill_rect(buffer, screen_size, [x, y + h - thickness, w, thickness], color);
    // Left
    fill_rect(buffer, screen_size, [x, y, thickness, h], color);
    // Right
    fill_rect(buffer, screen_size, [x + w - thickness, y, thickness, h], color);
}

// ---------------------------------------------------------------------------
// Pure-Rust Standards-Compliant PNG Encoder (0 extra dependencies)
// ---------------------------------------------------------------------------

/// Encode raw RGBA pixels into standard PNG format.
pub fn write_png_rgba(width: u32, height: u32, rgba_data: &[u8], path: &Path) -> Result<()> {
    let mut file = File::create(path).with_context(|| format!("creating {}", path.display()))?;

    // 1. PNG Signature
    file.write_all(&[137, 80, 78, 71, 13, 10, 26, 10])?;

    // 2. IHDR Chunk
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // Bit depth
    ihdr.push(6); // Color type: 6 = RGBA
    ihdr.push(0); // Compression method: 0 = deflate
    ihdr.push(0); // Filter method: 0 = standard
    ihdr.push(0); // Interlace method: 0 = non-interlaced
    write_chunk(&mut file, b"IHDR", &ihdr)?;

    // 3. IDAT Chunk (Zlib uncompressed stream)
    let w_bytes = (width * 4) as usize;
    let mut raw_data = Vec::with_capacity((height as usize) * (1 + w_bytes));
    for y in 0..height as usize {
        raw_data.push(0); // Filter byte: 0 = None
        let row_start = y * w_bytes;
        raw_data.extend_from_slice(&rgba_data[row_start..row_start + w_bytes]);
    }

    let mut zlib_stream = Vec::new();
    zlib_stream.push(0x78); // Zlib CM=8, CINFO=7
    zlib_stream.push(0x01); // FCHECK

    let mut offset = 0;
    while offset < raw_data.len() {
        let chunk_size = (raw_data.len() - offset).min(65535);
        let is_final = (offset + chunk_size) == raw_data.len();
        zlib_stream.push(if is_final { 0x01 } else { 0x00 }); // BFINAL and BTYPE=00 (uncompressed)
        let len = chunk_size as u16;
        let nlen = !len;
        zlib_stream.extend_from_slice(&len.to_le_bytes());
        zlib_stream.extend_from_slice(&nlen.to_le_bytes());
        zlib_stream.extend_from_slice(&raw_data[offset..offset + chunk_size]);
        offset += chunk_size;
    }

    let adler = adler32(&raw_data);
    zlib_stream.extend_from_slice(&adler.to_be_bytes());
    write_chunk(&mut file, b"IDAT", &zlib_stream)?;

    // 4. IEND Chunk
    write_chunk(&mut file, b"IEND", &[])?;
    file.flush()?;

    Ok(())
}

fn write_chunk(file: &mut File, chunk_type: &[u8; 4], data: &[u8]) -> Result<()> {
    let len = data.len() as u32;
    file.write_all(&len.to_be_bytes())?;
    file.write_all(chunk_type)?;
    file.write_all(data)?;

    let mut crc = crc32_init();
    crc = crc32_update(crc, chunk_type);
    crc = crc32_update(crc, data);
    let crc_val = crc32_finalize(crc);
    file.write_all(&crc_val.to_be_bytes())?;
    Ok(())
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn crc32_init() -> u32 {
    0xffff_ffff
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn crc32_finalize(crc: u32) -> u32 {
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_png_encoder_produces_valid_png() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        write_png_rgba(2, 2, &rgba, tmp.path()).unwrap();

        let bytes = std::fs::read(tmp.path()).unwrap();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        // Verify IHDR width and height
        assert_eq!(&bytes[12..16], b"IHDR");
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        assert_eq!(w, 2);
        assert_eq!(h, 2);
    }
}
