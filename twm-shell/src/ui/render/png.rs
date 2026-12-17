//! Minimal zero-dependency RGBA PNG encoder & headless screenshot writer.

use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

const fn build_crc32_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xedb8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        tables[0][i] = c;
        i += 1;
    }
    let mut t = 1;
    while t < 8 {
        let mut j = 0;
        while j < 256 {
            let prev = tables[t - 1][j];
            tables[t][j] = (prev >> 8) ^ tables[0][(prev & 0xff) as usize];
            j += 1;
        }
        t += 1;
    }
    tables
}

static CRC32_TABLES: [[u32; 256]; 8] = build_crc32_tables();

pub fn capture_screenshot(state: &crate::ShellState, output_path: &Path) -> Result<()> {
    let [w, h] = state.output_size;
    let w = w.max(1) as u32;
    let h = h.max(1) as u32;
    let rgba = super::render_frame(state, w, h);
    write_png_rgba(w, h, &rgba, output_path)
}

pub fn write_png_rgba(width: u32, height: u32, rgba_data: &[u8], path: &Path) -> Result<()> {
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut out = BufWriter::with_capacity(512 * 1024, file);

    out.write_all(&[137, 80, 78, 71, 13, 10, 26, 10])?;

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    write_chunk(&mut out, b"IHDR", &ihdr)?;

    let w_bytes = (width as usize) * 4;
    let h_usize = height as usize;
    let raw_len = h_usize * (1 + w_bytes);
    let num_blocks = raw_len.div_ceil(65535).max(1);
    let idat_len = (2 + raw_len + num_blocks * 5 + 4) as u32;

    out.write_all(&idat_len.to_be_bytes())?;
    out.write_all(b"IDAT")?;
    let mut crc = crc32_update(crc32_init(), b"IDAT");

    let zlib_hdr = [0x78u8, 0x01u8];
    out.write_all(&zlib_hdr)?;
    crc = crc32_update(crc, &zlib_hdr);

    // Stream uncompressed deflate blocks row-by-row without allocating intermediate 8MB+ buffers.
    let mut adler_s1 = 1u32;
    let mut adler_s2 = 0u32;
    let mut remaining_raw = raw_len;
    let mut row = 0usize;
    let mut row_pos = 0usize; // 0 = filter byte, 1..=w_bytes = rgba bytes

    while remaining_raw > 0 {
        let block_size = remaining_raw.min(65535);
        let is_final = block_size == remaining_raw;
        let len = block_size as u16;
        let nlen = !len;
        let mut blk_hdr = [0u8; 5];
        blk_hdr[0] = if is_final { 0x01 } else { 0x00 };
        blk_hdr[1..3].copy_from_slice(&len.to_le_bytes());
        blk_hdr[3..5].copy_from_slice(&nlen.to_le_bytes());
        out.write_all(&blk_hdr)?;
        crc = crc32_update(crc, &blk_hdr);

        let mut left_in_block = block_size;
        while left_in_block > 0 {
            if row_pos == 0 {
                let filter = [0u8];
                out.write_all(&filter)?;
                crc = crc32_update(crc, &filter);
                (adler_s1, adler_s2) = adler32_update(adler_s1, adler_s2, &filter);
                row_pos = 1;
                left_in_block -= 1;
                if left_in_block == 0 {
                    if row_pos > w_bytes {
                        row += 1;
                        row_pos = 0;
                    }
                    break;
                }
            }
            let row_rem = (w_bytes + 1) - row_pos;
            let take = left_in_block.min(row_rem);
            let start = row * w_bytes + (row_pos - 1);
            let slice = &rgba_data[start..start + take];
            out.write_all(slice)?;
            crc = crc32_update(crc, slice);
            (adler_s1, adler_s2) = adler32_update(adler_s1, adler_s2, slice);
            row_pos += take;
            left_in_block -= take;
            if row_pos > w_bytes {
                row += 1;
                row_pos = 0;
            }
        }
        remaining_raw -= block_size;
    }

    let adler = ((adler_s2 << 16) | adler_s1).to_be_bytes();
    out.write_all(&adler)?;
    crc = crc32_update(crc, &adler);
    out.write_all(&crc32_finalize(crc).to_be_bytes())?;

    write_chunk(&mut out, b"IEND", &[])?;
    out.flush()?;
    Ok(())
}

fn write_chunk<W: Write>(out: &mut W, chunk_type: &[u8; 4], data: &[u8]) -> Result<()> {
    let len = data.len() as u32;
    out.write_all(&len.to_be_bytes())?;
    out.write_all(chunk_type)?;
    out.write_all(data)?;

    let mut crc = crc32_init();
    crc = crc32_update(crc, chunk_type);
    crc = crc32_update(crc, data);
    out.write_all(&crc32_finalize(crc).to_be_bytes())?;
    Ok(())
}

#[inline]
fn adler32_update(mut s1: u32, mut s2: u32, data: &[u8]) -> (u32, u32) {
    // 5552 is the largest n such that 255*n*(n+1)/2 + (n+1)*(65521-1) <= 2^32-1.
    for chunk in data.chunks(5552) {
        let mut chunks16 = chunk.chunks_exact(16);
        for c in &mut chunks16 {
            for &b in c {
                s1 += b as u32;
                s2 += s1;
            }
        }
        for &b in chunks16.remainder() {
            s1 += b as u32;
            s2 += s1;
        }
        s1 %= 65521;
        s2 %= 65521;
    }
    (s1, s2)
}

#[inline]
fn crc32_init() -> u32 {
    0xffff_ffff
}

#[inline]
fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        let lo = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) ^ crc;
        let hi = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
        crc = CRC32_TABLES[7][(lo & 0xff) as usize]
            ^ CRC32_TABLES[6][((lo >> 8) & 0xff) as usize]
            ^ CRC32_TABLES[5][((lo >> 16) & 0xff) as usize]
            ^ CRC32_TABLES[4][(lo >> 24) as usize]
            ^ CRC32_TABLES[3][(hi & 0xff) as usize]
            ^ CRC32_TABLES[2][((hi >> 8) & 0xff) as usize]
            ^ CRC32_TABLES[1][((hi >> 16) & 0xff) as usize]
            ^ CRC32_TABLES[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        crc = CRC32_TABLES[0][((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc
}

#[inline]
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
