//! Minimal zero-dependency RGBA PNG encoder & headless screenshot writer.

use anyhow::{Context, Result};
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub fn capture_screenshot(state: &crate::ShellState, output_path: &Path) -> Result<()> {
    let [w, h] = state.output_size;
    let w = w.max(1) as u32;
    let h = h.max(1) as u32;
    let rgba = super::render_frame(state, w, h);
    write_png_rgba(w, h, &rgba, output_path)
}

pub fn write_png_rgba(width: u32, height: u32, rgba_data: &[u8], path: &Path) -> Result<()> {
    let mut file = File::create(path).with_context(|| format!("creating {}", path.display()))?;

    file.write_all(&[137, 80, 78, 71, 13, 10, 26, 10])?;

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8);
    ihdr.push(6);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut file, b"IHDR", &ihdr)?;

    let w_bytes = (width * 4) as usize;
    let mut raw_data = Vec::with_capacity((height as usize) * (1 + w_bytes));
    for y in 0..height as usize {
        raw_data.push(0);
        let row_start = y * w_bytes;
        raw_data.extend_from_slice(&rgba_data[row_start..row_start + w_bytes]);
    }

    let mut zlib_stream = Vec::new();
    zlib_stream.push(0x78);
    zlib_stream.push(0x01);

    let mut offset = 0;
    while offset < raw_data.len() {
        let chunk_size = (raw_data.len() - offset).min(65535);
        let is_final = (offset + chunk_size) == raw_data.len();
        zlib_stream.push(if is_final { 0x01 } else { 0x00 });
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
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        write_png_rgba(2, 2, &rgba, tmp.path()).unwrap();

        let bytes = std::fs::read(tmp.path()).unwrap();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&bytes[12..16], b"IHDR");
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        assert_eq!(w, 2);
        assert_eq!(h, 2);
    }
}
