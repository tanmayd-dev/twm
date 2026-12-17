//! Minimal zero-dependency PNG decoder & RGBA thumbnailer for clipboard image previews.

/// Decode a PNG byte slice into `(width, height, straight_rgba)`.
/// Supports 8-bit Grayscale (0), RGB (2), Indexed/PLTE (3), Gray+Alpha (4), and RGBA (6).
pub fn decode_png_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if data.len() < 33 || data[..8] != SIG {
        return None;
    }

    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut idat = Vec::new();

    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let ctype = &data[pos + 4..pos + 8];
        let cstart = pos + 8;
        let cend = cstart.checked_add(len)?;
        if cend + 4 > data.len() {
            return None;
        }
        let chunk = &data[cstart..cend];
        match ctype {
            b"IHDR" => {
                if chunk.len() < 13 {
                    return None;
                }
                width = u32::from_be_bytes(chunk[0..4].try_into().ok()?);
                height = u32::from_be_bytes(chunk[4..8].try_into().ok()?);
                let bit_depth = chunk[8];
                color_type = chunk[9];
                if chunk[10] != 0 || chunk[11] != 0 {
                    return None;
                }
                let interlace = chunk[12];
                if width == 0 || height == 0 || width > 16384 || height > 16384 || bit_depth != 8 || interlace != 0 {
                    return None;
                }
            }
            b"PLTE" => {
                palette.clear();
                for rgb in chunk.chunks_exact(3) {
                    palette.push([rgb[0], rgb[1], rgb[2], 255]);
                }
            }
            b"tRNS" => {
                if color_type == 3 {
                    for (i, &a) in chunk.iter().enumerate() {
                        if let Some(entry) = palette.get_mut(i) {
                            entry[3] = a;
                        }
                    }
                }
            }
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
        pos = cend + 4;
    }

    if width == 0 || height == 0 || idat.is_empty() {
        return None;
    }

    let bpp = match color_type {
        0 | 3 => 1usize,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let row_bytes = (width as usize).checked_mul(bpp)?;
    let expected_raw = (height as usize).checked_mul(1 + row_bytes)?;
    let raw = inflate_zlib(&idat, expected_raw)?;
    if raw.len() < expected_raw {
        return None;
    }

    let mut unfilt = vec![0u8; (height as usize) * row_bytes];
    for y in 0..height as usize {
        let src_row = &raw[y * (1 + row_bytes)..(y + 1) * (1 + row_bytes)];
        let filter = src_row[0];
        let src = &src_row[1..];
        let dst_off = y * row_bytes;
        for x in 0..row_bytes {
            let a = if x >= bpp { unfilt[dst_off + x - bpp] } else { 0 };
            let b = if y > 0 { unfilt[(y - 1) * row_bytes + x] } else { 0 };
            let c = if x >= bpp && y > 0 {
                unfilt[(y - 1) * row_bytes + x - bpp]
            } else {
                0
            };
            let recon = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((a as u16 + b as u16) >> 1) as u8),
                4 => src[x].wrapping_add(paeth(a, b, c)),
                _ => return None,
            };
            unfilt[dst_off + x] = recon;
        }
    }

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    match color_type {
        0 => {
            for &g in &unfilt {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        2 => {
            for rgb in unfilt.chunks_exact(3) {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        3 => {
            for &idx in &unfilt {
                let c = palette.get(idx as usize).copied().unwrap_or([0, 0, 0, 255]);
                rgba.extend_from_slice(&c);
            }
        }
        4 => {
            for ga in unfilt.chunks_exact(2) {
                rgba.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
        }
        6 => rgba = unfilt,
        _ => return None,
    }

    Some((width, height, rgba))
}

/// Downsample straight RGBA into a premultiplied-alpha thumbnail fitting within `(max_w, max_h)`.
pub fn downsample_rgba_premul(
    src: &[u8],
    sw: u32,
    sh: u32,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    if sw == 0 || sh == 0 || max_w == 0 || max_h == 0 || src.len() < (sw * sh * 4) as usize {
        return (0, 0, Vec::new());
    }
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32).min(1.0);
    let tw = ((sw as f32 * scale).round() as u32).max(1);
    let th = ((sh as f32 * scale).round() as u32).max(1);
    let mut out = Vec::with_capacity((tw * th * 4) as usize);

    for ty in 0..th {
        let sy0 = ((ty as u64 * sh as u64) / th as u64) as u32;
        let sy1 = (((ty as u64 + 1) * sh as u64) / th as u64).max(sy0 as u64 + 1).min(sh as u64) as u32;
        for tx in 0..tw {
            let sx0 = ((tx as u64 * sw as u64) / tw as u64) as u32;
            let sx1 = (((tx as u64 + 1) * sw as u64) / tw as u64).max(sx0 as u64 + 1).min(sw as u64) as u32;
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut a = 0u32;
            let mut cnt = 0u32;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let off = ((sy * sw + sx) * 4) as usize;
                    let pa = src[off + 3] as u32;
                    r += (src[off] as u32 * pa + 127) / 255;
                    g += (src[off + 1] as u32 * pa + 127) / 255;
                    b += (src[off + 2] as u32 * pa + 127) / 255;
                    a += pa;
                    cnt += 1;
                }
            }
            let c = cnt.max(1);
            out.push((r / c) as u8);
            out.push((g / c) as u8);
            out.push((b / c) as u8);
            out.push((a / c) as u8);
        }
    }
    (tw, th, out)
}

#[inline]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, byte: 0, bit: 0 }
    }

    #[inline]
    fn read_bit(&mut self) -> Option<u32> {
        if self.byte >= self.data.len() {
            return None;
        }
        let b = (self.data[self.byte] >> self.bit) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Some(b as u32)
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        let mut val = 0u32;
        for i in 0..n {
            val |= self.read_bit()? << i;
        }
        Some(val)
    }

    fn align_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.byte += 1;
        }
    }

    fn read_u16_le(&mut self) -> Option<u16> {
        self.align_byte();
        if self.byte + 2 > self.data.len() {
            return None;
        }
        let v = u16::from_le_bytes([self.data[self.byte], self.data[self.byte + 1]]);
        self.byte += 2;
        Some(v)
    }
}

struct HuffTable {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffTable {
    fn from_lengths(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize > 15 {
                return None;
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for len in 1..16 {
            offsets[len] = total;
            total += counts[len];
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let idx = offsets[l as usize] as usize;
                offsets[l as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Some(Self { counts, symbols })
    }

    #[inline]
    fn decode(&self, br: &mut BitReader<'_>) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=15 {
            code |= br.read_bit()? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return self.symbols.get((index + (code - first)) as usize).copied();
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        None
    }
}

fn inflate_zlib(data: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    if data.len() < 6 {
        return None;
    }
    let cmf = data[0];
    let flg = data[1];
    if (cmf & 0x0f) != 8 || ((cmf as u16 * 256 + flg as u16) % 31) != 0 {
        return None;
    }
    let fdict = (flg & 0x20) != 0;
    let start = if fdict { 6 } else { 2 };
    let mut br = BitReader::new(&data[start..]);
    let mut out = Vec::with_capacity(expected_len.min(32 * 1024 * 1024));

    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    loop {
        let bfinal = br.read_bit()?;
        let btype = br.read_bits(2)?;
        if btype == 0 {
            let len = br.read_u16_le()? as usize;
            let nlen = br.read_u16_le()?;
            if len as u16 != !nlen || br.byte + len > br.data.len() {
                return None;
            }
            out.extend_from_slice(&br.data[br.byte..br.byte + len]);
            br.byte += len;
        } else if btype == 1 || btype == 2 {
            let (lit_tbl, dist_tbl) = if btype == 1 {
                let mut lit_lens = [8u8; 288];
                lit_lens[144..256].fill(9);
                lit_lens[256..280].fill(7);
                let dist_lens = [5u8; 32];
                (HuffTable::from_lengths(&lit_lens)?, HuffTable::from_lengths(&dist_lens)?)
            } else {
                let hlit = br.read_bits(5)? as usize + 257;
                let hdist = br.read_bits(5)? as usize + 1;
                let hclen = br.read_bits(4)? as usize + 4;
                let mut cl_lens = [0u8; 19];
                for i in 0..hclen {
                    cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                }
                let cl_tbl = HuffTable::from_lengths(&cl_lens)?;
                let mut all_lens = Vec::with_capacity(hlit + hdist);
                while all_lens.len() < hlit + hdist {
                    let sym = cl_tbl.decode(&mut br)?;
                    match sym {
                        0..=15 => all_lens.push(sym as u8),
                        16 => {
                            let prev = *all_lens.last()?;
                            let rep = br.read_bits(2)? as usize + 3;
                            all_lens.resize(all_lens.len() + rep, prev);
                        }
                        17 => {
                            let rep = br.read_bits(3)? as usize + 3;
                            all_lens.resize(all_lens.len() + rep, 0);
                        }
                        18 => {
                            let rep = br.read_bits(7)? as usize + 11;
                            all_lens.resize(all_lens.len() + rep, 0);
                        }
                        _ => return None,
                    }
                }
                if all_lens.len() != hlit + hdist {
                    return None;
                }
                (
                    HuffTable::from_lengths(&all_lens[..hlit])?,
                    HuffTable::from_lengths(&all_lens[hlit..])?,
                )
            };

            loop {
                let sym = lit_tbl.decode(&mut br)?;
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let li = (sym - 257) as usize;
                    if li >= LEN_BASE.len() {
                        return None;
                    }
                    let len = LEN_BASE[li] as usize + br.read_bits(LEN_EXTRA[li])? as usize;
                    let di = dist_tbl.decode(&mut br)? as usize;
                    if di >= DIST_BASE.len() {
                        return None;
                    }
                    let dist = DIST_BASE[di] as usize + br.read_bits(DIST_EXTRA[di])? as usize;
                    if dist == 0 || dist > out.len() {
                        return None;
                    }
                    for _ in 0..len {
                        let b = out[out.len() - dist];
                        out.push(b);
                    }
                }
            }
        } else {
            return None;
        }
        if bfinal == 1 {
            break;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_png_encode_decode_and_thumbnail() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255,
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        crate::ui::render::write_png_rgba(2, 2, &rgba, tmp.path()).unwrap();
        let encoded = std::fs::read(tmp.path()).unwrap();
        let (w, h, decoded) = decode_png_rgba(&encoded).expect("decode png");
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, rgba);

        let (tw, th, thumb) = downsample_rgba_premul(&decoded, w, h, 2, 2);
        assert_eq!((tw, th), (2, 2));
        assert_eq!(thumb.len(), 16);
    }
}
