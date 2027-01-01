use crate::compress::compress_rgba8;
use crate::meta::{ColorSpace, CookPlatform, TextureMeta, TextureSettings};
use falx_runtime::{
    fileloader::cooked::{CookedPixelFormat, CookedTextureDimension, TextureAsset, TextureMip},
    foundation::{Error, Result, ensure},
};
use std::io::Cursor;

pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

pub fn decode_image_rgba8(path: &str, bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") || bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png_rgba8(bytes)
    } else if lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || bytes.starts_with(&[0xFF, 0xD8])
    {
        decode_jpeg_rgba8(bytes)
    } else {
        Err(Error(format!("unsupported 2D image format for {path}")))
    }
}

pub fn decode_png_rgba8(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits {
        bytes: MAX_IMAGE_BYTES,
    });
    let mut reader = decoder
        .read_info()
        .map_err(|e| Error(format!("PNG decode error: {e}")))?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    ensure(
        w > 0 && h > 0 && w <= 8192 && h <= 8192,
        "invalid PNG dimensions",
    )?;
    let mut buffer = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| Error("invalid PNG buffer size".into()))?
    ];
    let frame = reader
        .next_frame(&mut buffer)
        .map_err(|e| Error(format!("PNG frame error: {e}")))?;
    let raw = &buffer[..frame.buffer_size()];
    let mut rgba = Vec::new();
    match frame.color_type {
        png::ColorType::Rgba => {
            buffer.truncate(frame.buffer_size());
            return Ok((w, h, buffer));
        }
        png::ColorType::Rgb => {
            rgba.reserve_exact(raw.len() / 3 * 4);
            for px in raw.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in raw {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        png::ColorType::Indexed => return Err(Error("indexed PNG could not be normalized".into())),
    }
    Ok((w, h, rgba))
}

/// Pure-Rust baseline DCT JPEG decoder (SOF0, 1 or 3 components, 4:4:4 / 4:2:2 / 4:2:0).
pub fn decode_jpeg_rgba8(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    ensure(
        bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8,
        "invalid JPEG header",
    )?;
    let mut pos = 2_usize;
    let mut qtables = [[0_u16; 64]; 4];
    let mut dc_tables: [Option<HuffTable>; 4] = [None, None, None, None];
    let mut ac_tables: [Option<HuffTable>; 4] = [None, None, None, None];
    let mut width = 0_u32;
    let mut height = 0_u32;
    let mut comps = Vec::<JpegComp>::new();
    let mut restart_interval = 0_u16;

    while pos + 2 <= bytes.len() {
        while pos < bytes.len() && bytes[pos] != 0xFF {
            pos += 1;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xD9 {
            break;
        }
        if marker == 0x00 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        ensure(pos + 2 <= bytes.len(), "truncated JPEG segment")?;
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        ensure(
            seg_len >= 2 && pos + seg_len <= bytes.len(),
            "invalid JPEG segment length",
        )?;
        let seg = &bytes[pos + 2..pos + seg_len];
        pos += seg_len;

        match marker {
            0xDB => {
                let mut i = 0;
                while i < seg.len() {
                    let info = seg[i];
                    i += 1;
                    let prec = info >> 4;
                    let id = (info & 0x0F) as usize;
                    ensure(id < 4, "invalid JPEG DQT id")?;
                    if prec == 0 {
                        ensure(i + 64 <= seg.len(), "truncated JPEG DQT")?;
                        for k in 0..64 {
                            qtables[id][ZIGZAG[k]] = seg[i + k] as u16;
                        }
                        i += 64;
                    } else {
                        ensure(i + 128 <= seg.len(), "truncated JPEG 16-bit DQT")?;
                        for k in 0..64 {
                            qtables[id][ZIGZAG[k]] =
                                u16::from_be_bytes([seg[i + k * 2], seg[i + k * 2 + 1]]);
                        }
                        i += 128;
                    }
                }
            }
            0xC4 => {
                let mut i = 0;
                while i < seg.len() {
                    let info = seg[i];
                    i += 1;
                    let class = info >> 4;
                    let id = (info & 0x0F) as usize;
                    ensure(id < 4 && i + 16 <= seg.len(), "invalid JPEG DHT")?;
                    let counts = &seg[i..i + 16];
                    i += 16;
                    let total: usize = counts.iter().map(|&c| c as usize).sum();
                    ensure(i + total <= seg.len(), "truncated JPEG DHT symbols")?;
                    let syms = &seg[i..i + total];
                    i += total;
                    let table = HuffTable::build(counts, syms)?;
                    if class == 0 {
                        dc_tables[id] = Some(table);
                    } else {
                        ac_tables[id] = Some(table);
                    }
                }
            }
            0xC0 => {
                ensure(seg.len() >= 6, "truncated JPEG SOF0")?;
                ensure(seg[0] == 8, "only 8-bit baseline JPEG is supported")?;
                height = u16::from_be_bytes([seg[1], seg[2]]) as u32;
                width = u16::from_be_bytes([seg[3], seg[4]]) as u32;
                let nc = seg[5] as usize;
                ensure(
                    matches!(nc, 1 | 3) && seg.len() >= 6 + nc * 3,
                    "unsupported JPEG component count",
                )?;
                comps.clear();
                for c in 0..nc {
                    let id = seg[6 + c * 3];
                    let sf = seg[7 + c * 3];
                    let qt = seg[8 + c * 3] as usize;
                    ensure(qt < 4, "invalid JPEG component DQT")?;
                    comps.push(JpegComp {
                        id,
                        h: (sf >> 4).max(1),
                        v: (sf & 0x0F).max(1),
                        qt,
                        dc_id: 0,
                        ac_id: 0,
                        dc_pred: 0,
                    });
                }
            }
            0xDD => {
                ensure(seg.len() >= 2, "truncated JPEG DRI")?;
                restart_interval = u16::from_be_bytes([seg[0], seg[1]]);
            }
            0xDA => {
                ensure(
                    !comps.is_empty() && width > 0 && height > 0,
                    "JPEG SOS before SOF0",
                )?;
                let ns = seg[0] as usize;
                ensure(ns == comps.len() && seg.len() > ns * 2, "invalid JPEG SOS")?;
                for i in 0..ns {
                    let cid = seg[1 + i * 2];
                    let td_ta = seg[2 + i * 2];
                    if let Some(comp) = comps.iter_mut().find(|c| c.id == cid) {
                        comp.dc_id = (td_ta >> 4) as usize;
                        comp.ac_id = (td_ta & 0x0F) as usize;
                    }
                }
                let max_h = comps.iter().map(|c| c.h).max().unwrap_or(1) as usize;
                let max_v = comps.iter().map(|c| c.v).max().unwrap_or(1) as usize;
                let mcu_w = max_h * 8;
                let mcu_h = max_v * 8;
                let mcus_x = (width as usize).div_ceil(mcu_w);
                let mcus_y = (height as usize).div_ceil(mcu_h);
                let mut reader = JpegBitReader::new(&bytes[pos..]);
                let mut rgba = vec![255_u8; width as usize * height as usize * 4];
                let mut mcu_idx = 0_usize;

                for my in 0..mcus_y {
                    for mx in 0..mcus_x {
                        if restart_interval > 0
                            && mcu_idx > 0
                            && mcu_idx.is_multiple_of(restart_interval as usize)
                        {
                            reader.align_restart();
                            for c in &mut comps {
                                c.dc_pred = 0;
                            }
                        }
                        mcu_idx += 1;
                        let mut planes = Vec::with_capacity(comps.len());
                        for c in &mut comps {
                            let dc = dc_tables[c.dc_id]
                                .as_ref()
                                .ok_or_else(|| Error("missing JPEG DC table".into()))?;
                            let ac = ac_tables[c.ac_id]
                                .as_ref()
                                .ok_or_else(|| Error("missing JPEG AC table".into()))?;
                            let qt = &qtables[c.qt];
                            let mut blocks = Vec::with_capacity((c.h * c.v) as usize);
                            for _ in 0..(c.h * c.v) {
                                let mut coeff = [0_i32; 64];
                                let s = dc.decode(&mut reader)?;
                                let diff = reader.receive_extend(s)?;
                                c.dc_pred += diff;
                                coeff[0] = c.dc_pred * qt[0] as i32;
                                let mut k = 1_usize;
                                while k < 64 {
                                    let rs = ac.decode(&mut reader)?;
                                    if rs == 0 {
                                        break;
                                    }
                                    let run = (rs >> 4) as usize;
                                    let size = rs & 0x0F;
                                    if size == 0 {
                                        if run == 15 {
                                            k += 16;
                                        } else {
                                            break;
                                        }
                                    } else {
                                        k += run;
                                        if k >= 64 {
                                            break;
                                        }
                                        let v = reader.receive_extend(size)?;
                                        let zz = ZIGZAG[k];
                                        coeff[zz] = v * qt[zz] as i32;
                                        k += 1;
                                    }
                                }
                                blocks.push(idct_8x8(&coeff));
                            }
                            planes.push((c.h as usize, c.v as usize, blocks));
                        }
                        for py in 0..mcu_h {
                            let dy = my * mcu_h + py;
                            if dy >= height as usize {
                                continue;
                            }
                            for px in 0..mcu_w {
                                let dx = mx * mcu_w + px;
                                if dx >= width as usize {
                                    continue;
                                }
                                let sample = |plane_idx: usize| -> f32 {
                                    let (ch, cv, ref blks) = planes[plane_idx];
                                    let sx = px * ch / max_h;
                                    let sy = py * cv / max_v;
                                    let bx = sx / 8;
                                    let by = sy / 8;
                                    blks[by * ch + bx][(sy % 8) * 8 + (sx % 8)] as f32
                                };
                                let dst = (dy * width as usize + dx) * 4;
                                if comps.len() == 1 {
                                    let yv = sample(0).clamp(0.0, 255.0) as u8;
                                    rgba[dst] = yv;
                                    rgba[dst + 1] = yv;
                                    rgba[dst + 2] = yv;
                                } else {
                                    let yv = sample(0);
                                    let cb = sample(1) - 128.0;
                                    let cr = sample(2) - 128.0;
                                    rgba[dst] = (yv + 1.402 * cr).clamp(0.0, 255.0).round() as u8;
                                    rgba[dst + 1] = (yv - 0.344136 * cb - 0.714136 * cr)
                                        .clamp(0.0, 255.0)
                                        .round()
                                        as u8;
                                    rgba[dst + 2] =
                                        (yv + 1.772 * cb).clamp(0.0, 255.0).round() as u8;
                                }
                                rgba[dst + 3] = 255;
                            }
                        }
                    }
                }
                return Ok((width, height, rgba));
            }
            _ => {}
        }
    }
    Err(Error("JPEG image missing scan data".into()))
}

struct JpegComp {
    id: u8,
    h: u8,
    v: u8,
    qt: usize,
    dc_id: usize,
    ac_id: usize,
    dc_pred: i32,
}

#[derive(Clone)]
struct HuffTable {
    codes: Vec<(u32, u8, u8)>, // (code, len, symbol)
}

impl HuffTable {
    fn build(counts: &[u8], syms: &[u8]) -> Result<Self> {
        let mut codes = Vec::with_capacity(syms.len());
        let mut code = 0_u32;
        let mut idx = 0_usize;
        for (len_minus_1, &count) in counts.iter().enumerate() {
            let len = (len_minus_1 + 1) as u8;
            for _ in 0..count {
                codes.push((code, len, syms[idx]));
                code += 1;
                idx += 1;
            }
            code <<= 1;
        }
        Ok(Self { codes })
    }

    fn decode(&self, r: &mut JpegBitReader<'_>) -> Result<u8> {
        let mut code = 0_u32;
        for len in 1..=16_u8 {
            code = (code << 1) | r.read_bit()?;
            for &(c, l, sym) in &self.codes {
                if l == len && c == code {
                    return Ok(sym);
                }
            }
        }
        Err(Error("invalid JPEG Huffman code".into()))
    }
}

struct JpegBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    bits: u8,
}

impl<'a> JpegBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32> {
        if self.bits == 0 {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let b = self.data[self.pos];
            self.pos += 1;
            if b == 0xFF && self.pos < self.data.len() {
                let next = self.data[self.pos];
                if next == 0x00 {
                    self.pos += 1;
                }
            }
            self.buf = b as u32;
            self.bits = 8;
        }
        self.bits -= 1;
        Ok((self.buf >> self.bits) & 1)
    }

    fn receive_extend(&mut self, n: u8) -> Result<i32> {
        if n == 0 {
            return Ok(0);
        }
        let mut v = 0_i32;
        for _ in 0..n {
            v = (v << 1) | (self.read_bit()? as i32);
        }
        let half = 1 << (n - 1);
        if v < half {
            v -= (1 << n) - 1;
        }
        Ok(v)
    }

    fn align_restart(&mut self) {
        self.bits = 0;
        if self.pos + 1 < self.data.len() && self.data[self.pos] == 0xFF {
            let m = self.data[self.pos + 1];
            if (0xD0..=0xD7).contains(&m) {
                self.pos += 2;
            }
        }
    }
}

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

fn idct_8x8(c: &[i32; 64]) -> [u8; 64] {
    const PI_16: f32 = std::f32::consts::PI / 16.0;
    let mut cos_tbl = [[0.0_f32; 8]; 8];
    for (x, row) in cos_tbl.iter_mut().enumerate() {
        for (u, slot) in row.iter_mut().enumerate() {
            let cu = if u == 0 {
                std::f32::consts::FRAC_1_SQRT_2
            } else {
                1.0
            };
            *slot = cu * (((2 * x + 1) * u) as f32 * PI_16).cos();
        }
    }
    let mut tmp = [0.0_f32; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0.0_f32;
            for u in 0..8 {
                sum += c[y * 8 + u] as f32 * cos_tbl[x][u];
            }
            tmp[y * 8 + x] = sum;
        }
    }
    let mut out = [0_u8; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0.0_f32;
            for v in 0..8 {
                sum += tmp[v * 8 + x] * cos_tbl[y][v];
            }
            out[y * 8 + x] = (sum * 0.25 + 128.0).clamp(0.0, 255.0).round() as u8;
        }
    }
    out
}

/// Decodes a Radiance RGBE `.hdr` image into linear RGBA32F pixels.
pub fn decode_hdr_rgba32f(bytes: &[u8]) -> Result<(u32, u32, Vec<[f32; 4]>)> {
    let mut pos = 0_usize;
    let read_line = |pos: &mut usize| -> Result<String> {
        let start = *pos;
        while *pos < bytes.len() && bytes[*pos] != b'\n' {
            *pos += 1;
        }
        ensure(*pos < bytes.len(), "truncated HDR header")?;
        let line = std::str::from_utf8(&bytes[start..*pos])
            .map_err(|_| Error("invalid UTF-8 in HDR header".into()))?
            .trim_end_matches('\r')
            .to_owned();
        *pos += 1;
        Ok(line)
    };
    let magic = read_line(&mut pos)?;
    ensure(
        magic.starts_with("#?RADIANCE") || magic.starts_with("#?RGBE"),
        "invalid HDR signature",
    )?;
    loop {
        let line = read_line(&mut pos)?;
        if line.is_empty() {
            break;
        }
    }
    let res = read_line(&mut pos)?;
    let parts: Vec<&str> = res.split_whitespace().collect();
    ensure(parts.len() == 4, "invalid HDR resolution line")?;
    let height: u32 = parts[1]
        .parse()
        .map_err(|_| Error("invalid HDR height".into()))?;
    let width: u32 = parts[3]
        .parse()
        .map_err(|_| Error("invalid HDR width".into()))?;
    ensure(
        width > 0 && height > 0 && width <= 8192 && height <= 4096,
        "HDR size out of bounds",
    )?;

    let mut pixels = vec![[0.0_f32; 4]; width as usize * height as usize];
    let mut scanline = vec![0_u8; width as usize * 4];
    for y in 0..height as usize {
        ensure(pos + 4 <= bytes.len(), "truncated HDR scanline")?;
        if bytes[pos] == 2
            && bytes[pos + 1] == 2
            && ((bytes[pos + 2] as u32) << 8 | bytes[pos + 3] as u32) == width
        {
            pos += 4;
            for ch in 0..4 {
                let mut x = 0_usize;
                while x < width as usize {
                    ensure(pos < bytes.len(), "truncated HDR RLE")?;
                    let code = bytes[pos];
                    pos += 1;
                    if code > 128 {
                        let count = (code - 128) as usize;
                        ensure(
                            pos < bytes.len() && x + count <= width as usize,
                            "invalid HDR RLE run",
                        )?;
                        let val = bytes[pos];
                        pos += 1;
                        for k in 0..count {
                            scanline[(x + k) * 4 + ch] = val;
                        }
                        x += count;
                    } else {
                        let count = code as usize;
                        ensure(
                            pos + count <= bytes.len() && x + count <= width as usize,
                            "invalid HDR RLE literal",
                        )?;
                        for k in 0..count {
                            scanline[(x + k) * 4 + ch] = bytes[pos + k];
                        }
                        pos += count;
                        x += count;
                    }
                }
            }
        } else {
            let need = width as usize * 4;
            ensure(
                pos + need <= bytes.len(),
                "truncated uncompressed HDR scanline",
            )?;
            scanline.copy_from_slice(&bytes[pos..pos + need]);
            pos += need;
        }
        for x in 0..width as usize {
            let r = scanline[x * 4];
            let g = scanline[x * 4 + 1];
            let b = scanline[x * 4 + 2];
            let e = scanline[x * 4 + 3];
            let rgb = if e == 0 {
                [0.0, 0.0, 0.0]
            } else {
                let scale = 2.0_f32.powi(e as i32 - 128 - 8);
                [
                    (r as f32 + 0.5) * scale,
                    (g as f32 + 0.5) * scale,
                    (b as f32 + 0.5) * scale,
                ]
            };
            pixels[y * width as usize + x] = [rgb[0], rgb[1], rgb[2], 1.0];
        }
    }
    Ok((width, height, pixels))
}

/// Encodes linear RGBA32F pixels into a Radiance RGBE `.hdr` byte stream.
pub fn encode_hdr_rgba32f(width: u32, height: u32, pixels: &[[f32; 4]]) -> Vec<u8> {
    let mut out =
        format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n").into_bytes();
    out.reserve(pixels.len() * 4);
    for p in pixels {
        let max_v = p[0].max(p[1]).max(p[2]);
        if max_v < 1e-32 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let exp = max_v.log2().floor() as i32 + 1;
            let scale = 2.0_f32.powi(8 - exp);
            out.push((p[0] * scale).clamp(0.0, 255.0) as u8);
            out.push((p[1] * scale).clamp(0.0, 255.0) as u8);
            out.push((p[2] * scale).clamp(0.0, 255.0) as u8);
            out.push((exp + 128).clamp(0, 255) as u8);
        }
    }
    out
}

// Decoding a 4K sRGB mip pyramid used to call powf more than 80 million
// times. The coarse inverse lookup is at most one code value from the
// answer. Test the exact sRGB half-code boundaries to retain 8-bit rounding.
struct SrgbFilter {
    linear: [f32; 256],
    threshold: [f32; 256],
    inverse: [u8; 4097],
}

impl SrgbFilter {
    fn new() -> Self {
        let decode = |x: f32| {
            let v = x / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let threshold = std::array::from_fn(|i| decode(i as f32 + 0.5));
        let inverse =
            std::array::from_fn(|i| threshold.partition_point(|&t| t <= i as f32 / 4096.) as u8);
        Self {
            linear: std::array::from_fn(|i| decode(i as f32)),
            threshold,
            inverse,
        }
    }

    #[inline]
    fn encode(&self, v: f32) -> u8 {
        let index = ((v * 4096.) as usize).min(4096);
        let lo = self.inverse[index];
        lo + u8::from(v >= self.threshold[lo as usize])
    }
}

static SRGB_FILTER: std::sync::LazyLock<SrgbFilter> = std::sync::LazyLock::new(SrgbFilter::new);

fn half_mip(src: &[u8], width: usize, dst: &mut [u8], srgb: bool) {
    let lut = &*SRGB_FILTER;
    for (rows, out) in src
        .chunks_exact(8 * width)
        .zip(dst.chunks_exact_mut(2 * width))
    {
        let (a, b) = rows.split_at(4 * width);
        for ((top, bottom), result) in a
            .as_chunks::<8>()
            .0
            .iter()
            .zip(b.as_chunks::<8>().0)
            .zip(out.as_chunks_mut::<4>().0)
        {
            let average = |c| {
                let s = u16::from(top[c])
                    + u16::from(top[c + 4])
                    + u16::from(bottom[c])
                    + u16::from(bottom[c + 4]);
                ((s + 2) >> 2) as u8
            };
            if srgb {
                for c in 0..3 {
                    let s = lut.linear[top[c] as usize]
                        + lut.linear[top[c + 4] as usize]
                        + lut.linear[bottom[c] as usize]
                        + lut.linear[bottom[c + 4] as usize];
                    result[c] = lut.encode(s * 0.25);
                }
            } else {
                result[0] = average(0);
                result[1] = average(1);
                result[2] = average(2);
            }
            result[3] = average(3);
        }
    }
}

pub fn downsample_rgba8(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, srgb: bool) -> Vec<u8> {
    let mut dst = vec![0_u8; dw as usize * dh as usize * 4];
    if dw > 0 && sw == 2 * dw && sh == 2 * dh {
        half_mip(src, sw as usize, &mut dst, srgb);
        return dst;
    }
    let lut = &*SRGB_FILTER;
    for y in 0..dh as usize {
        let sy0 = (y * sh as usize / dh as usize).min(sh as usize - 1);
        let sy1 = (((y + 1) * sh as usize).div_ceil(dh as usize)).min(sh as usize);
        let sy1 = sy1.max(sy0 + 1);
        for x in 0..dw as usize {
            let sx0 = (x * sw as usize / dw as usize).min(sw as usize - 1);
            let sx1 = (((x + 1) * sw as usize).div_ceil(dw as usize)).min(sw as usize);
            let sx1 = sx1.max(sx0 + 1);
            let mut acc = [0.0_f32; 4];
            let mut cnt = 0.0_f32;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let i = (sy * sw as usize + sx) * 4;
                    if srgb {
                        acc[0] += lut.linear[src[i] as usize];
                        acc[1] += lut.linear[src[i + 1] as usize];
                        acc[2] += lut.linear[src[i + 2] as usize];
                    } else {
                        acc[0] += src[i] as f32 / 255.0;
                        acc[1] += src[i + 1] as f32 / 255.0;
                        acc[2] += src[i + 2] as f32 / 255.0;
                    }
                    acc[3] += src[i + 3] as f32 / 255.0;
                    cnt += 1.0;
                }
            }
            let di = (y * dw as usize + x) * 4;
            if srgb {
                dst[di] = lut.encode(acc[0] / cnt);
                dst[di + 1] = lut.encode(acc[1] / cnt);
                dst[di + 2] = lut.encode(acc[2] / cnt);
            } else {
                dst[di] = ((acc[0] / cnt).clamp(0.0, 1.0) * 255.0).round() as u8;
                dst[di + 1] = ((acc[1] / cnt).clamp(0.0, 1.0) * 255.0).round() as u8;
                dst[di + 2] = ((acc[2] / cnt).clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            dst[di + 3] = ((acc[3] / cnt).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    dst
}

/// Convert a grayscale height tile or a macro scan to tangent-space slopes
/// and zero-mean contrast. Filter the signed values in linear space. This lets
/// a single extra texture lookup drive grain, bump and roughness at any LOD.
fn pack_detail(rgba: &mut [u8], width: usize, height: usize) {
    let luma: Vec<u8> = rgba
        .chunks_exact(4)
        .map(|p| ((54 * p[0] as u32 + 183 * p[1] as u32 + 19 * p[2] as u32 + 128) >> 8) as u8)
        .collect();
    let mean = luma.iter().map(|&c| u64::from(c)).sum::<u64>() as f32 / luma.len() as f32;
    let encode = |delta: f32| (128.0 + 4.0 * delta).round().clamp(0.0, 255.0) as u8;
    for (i, p) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % width, i / width);
        let left = if x == 0 { width - 1 } else { x - 1 };
        let up = if y == 0 { height - 1 } else { y - 1 };
        let right = if x + 1 == width { 0 } else { x + 1 };
        let down = if y + 1 == height { 0 } else { y + 1 };
        let du = luma[y * width + left] as f32 - luma[y * width + right] as f32;
        let dv = luma[up * width + x] as f32 - luma[down * width + x] as f32;
        p.copy_from_slice(&[
            encode(du * 0.5),
            encode(dv * 0.5),
            encode(luma[i] as f32 - mean),
            255,
        ]);
    }
}

pub fn cook_texture_2d(
    path: &str,
    source_bytes: &[u8],
    meta: &TextureMeta,
    platform: CookPlatform,
) -> Result<TextureAsset> {
    cook_texture_with_settings(
        path,
        source_bytes,
        meta,
        platform,
        &TextureSettings::default(),
    )
}

pub(crate) fn cook_texture_with_settings(
    path: &str,
    source_bytes: &[u8],
    meta: &TextureMeta,
    platform: CookPlatform,
    settings: &TextureSettings,
) -> Result<TextureAsset> {
    meta.validate()?;
    let rule = meta.rule_with_settings(platform, settings);
    let (format, max_size) = (rule.format, rule.max_size);
    let srgb = meta.effective_color_space() == ColorSpace::Srgb;
    let (mut w, mut h, mut rgba) = decode_image_rgba8(path, source_bytes)?;
    if let Some(layers) = meta.array_layers {
        return cook_texture_2d_array_slices(
            path,
            w,
            h,
            &rgba,
            layers,
            meta,
            format,
            max_size,
            srgb,
        );
    }
    if max_size > 0 && (w > max_size || h > max_size) {
        let scale = (max_size as f32 / w.max(h) as f32).min(1.0);
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        rgba = downsample_rgba8(&rgba, w, h, nw, nh, srgb);
        w = nw;
        h = nh;
    }
    let (bw, bh) = format.block_dimensions();
    if (bw > 1 || bh > 1) && (!w.is_multiple_of(bw) || !h.is_multiple_of(bh)) {
        let aw = (w / bw).max(1) * bw;
        let ah = (h / bh).max(1) * bh;
        rgba = downsample_rgba8(&rgba, w, h, aw, ah, srgb);
        w = aw;
        h = ah;
    }
    if meta.detail_from_height {
        ensure(
            !srgb
                && !matches!(
                    format,
                    CookedPixelFormat::Bc5RgUnorm | CookedPixelFormat::Bc4RUnorm
                ),
            "height detail requires a linear RGB or RGBA texture format",
        )?;
        pack_detail(&mut rgba, w as usize, h as usize);
    }
    let mut base = TextureMip {
        width: w,
        height: h,
        data: rgba,
    };
    let mut encoded_base = match rule.min_psnr_db {
        Some(db) => crate::texture_auto_size::select(&mut base, format, srgb, db)?,
        None => None,
    };
    let (w, h) = (base.width, base.height);
    let mut mips = Vec::new();
    let (mut cw, mut ch) = (w, h);
    let mut current = base.data;
    loop {
        let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
        let next = (meta.effective_mips() && (cw > 1 || ch > 1))
            .then(|| downsample_rgba8(&current, cw, ch, nw, nh, srgb));
        let data = match encoded_base.take() {
            Some(data) => data,
            None if matches!(
                format,
                CookedPixelFormat::Rgba8Unorm | CookedPixelFormat::Rgba8UnormSrgb
            ) =>
            {
                current
            }
            None => compress_rgba8(&current, cw, ch, format)?,
        };
        mips.push(TextureMip {
            width: cw,
            height: ch,
            data,
        });
        let Some(level) = next else {
            break;
        };
        current = level;
        (cw, ch) = (nw, nh);
    }
    let tex = TextureAsset {
        width: w,
        height: h,
        layers: 1,
        dimension: CookedTextureDimension::D2,
        format,
        sampler: meta.sampler,
        mips,
    };
    tex.validate()?;
    Ok(tex)
}

#[allow(clippy::too_many_arguments)]
fn cook_texture_2d_array_slices(
    path: &str,
    src_w: u32,
    src_h: u32,
    src_rgba: &[u8],
    layers: u32,
    meta: &TextureMeta,
    format: CookedPixelFormat,
    max_size: u32,
    srgb: bool,
) -> Result<TextureAsset> {
    ensure(
        (2..=2048).contains(&layers),
        "2D texture array layer count must be in 2..=2048",
    )?;
    ensure(
        src_h >= layers && src_h.is_multiple_of(layers),
        &format!(
            "texture array '{path}' height ({src_h}) must be evenly divisible by array_layers ({layers})"
        ),
    )?;
    let slice_src_h = src_h / layers;
    let slice_stride = (src_w as usize)
        .checked_mul(slice_src_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| Error("texture array slice byte size overflow".into()))?;
    ensure(
        src_rgba.len() == slice_stride * layers as usize,
        "decoded texture array pixel buffer length mismatch",
    )?;

    let (mut w, mut h) = (src_w, slice_src_h);
    if max_size > 0 && (w > max_size || h > max_size) {
        let scale = (max_size as f32 / w.max(h) as f32).min(1.0);
        w = ((w as f32 * scale).round() as u32).max(1);
        h = ((h as f32 * scale).round() as u32).max(1);
    }
    let (bw, bh) = format.block_dimensions();
    if (bw > 1 || bh > 1) && (!w.is_multiple_of(bw) || !h.is_multiple_of(bh)) {
        w = (w / bw).max(1) * bw;
        h = (h / bh).max(1) * bh;
    }

    let mut current_slices: Vec<Vec<u8>> = (0..layers as usize)
        .map(|layer| {
            let raw = &src_rgba[layer * slice_stride..(layer + 1) * slice_stride];
            if (w, h) != (src_w, slice_src_h) {
                downsample_rgba8(raw, src_w, slice_src_h, w, h, srgb)
            } else {
                raw.to_vec()
            }
        })
        .collect();

    let mut mips = Vec::new();
    let (mut cw, mut ch) = (w, h);
    loop {
        let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
        let want_next = meta.effective_mips() && (cw > 1 || ch > 1);
        let next_slices = want_next.then(|| {
            current_slices
                .iter()
                .map(|slice| downsample_rgba8(slice, cw, ch, nw, nh, srgb))
                .collect::<Vec<_>>()
        });
        let per_layer = format.layer_byte_len(cw, ch)?;
        let mut mip_data = Vec::with_capacity(per_layer * layers as usize);
        for slice in &current_slices {
            if matches!(
                format,
                CookedPixelFormat::Rgba8Unorm | CookedPixelFormat::Rgba8UnormSrgb
            ) {
                mip_data.extend_from_slice(slice);
            } else {
                let compressed = compress_rgba8(slice, cw, ch, format)?;
                mip_data.extend_from_slice(&compressed);
            }
        }
        mips.push(TextureMip {
            width: cw,
            height: ch,
            data: mip_data,
        });
        let Some(next) = next_slices else {
            break;
        };
        current_slices = next;
        (cw, ch) = (nw, nh);
    }

    let tex = TextureAsset {
        width: w,
        height: h,
        layers,
        dimension: CookedTextureDimension::D2Array,
        format,
        sampler: meta.sampler,
        mips,
    };
    tex.validate()?;
    Ok(tex)
}

#[cfg(test)]
mod texture_filter_tests {
    use super::*;

    #[test]
    fn srgb_lookup_retains_byte_rounding_and_linear_alpha() {
        let lut = &*SRGB_FILTER;
        for code in 0..=255u8 {
            assert_eq!(lut.encode(lut.linear[usize::from(code)]), code);
        }
        for i in 0..=65536 {
            let v = i as f32 / 65536.;
            let direct = lut.threshold.partition_point(|&edge| edge <= v);
            assert_eq!(usize::from(lut.encode(v)), direct);
        }
        let src = [
            0, 255, 33, 0, 255, 255, 33, 255, 255, 255, 33, 0, 0, 255, 33, 255,
        ];
        assert_eq!(
            downsample_rgba8(&src, 2, 2, 1, 1, true),
            [188, 255, 33, 128]
        );
        assert_eq!(
            downsample_rgba8(&src, 2, 2, 1, 1, false),
            [128, 255, 33, 128]
        );
    }

    #[test]
    fn detail_has_a_neutral_flat_and_repeatable_slopes() {
        let mut flat = [62, 91, 71, 35];
        pack_detail(&mut flat, 1, 1);
        assert_eq!(flat, [128, 128, 128, 255]);
        let src = [100, 100, 100, 0, 110, 110, 110, 0, 120, 120, 120, 0];
        let mut row = src;
        pack_detail(&mut row, 3, 1);
        assert_eq!(
            row,
            [148, 128, 88, 255, 88, 128, 128, 255, 148, 128, 168, 255]
        );
        let mut column = src;
        pack_detail(&mut column, 1, 3);
        assert_eq!(
            column,
            [128, 148, 88, 255, 128, 88, 128, 255, 128, 148, 168, 255]
        );
    }

    fn test_png(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let pixels = vec![180_u8; (w * h * 4) as usize];
            writer.write_image_data(&pixels).unwrap();
        }
        buf
    }

    #[test]
    fn texture_size_inherits_by_platform_before_mip_generation() {
        let path = "assets/landscape.png";
        let png = test_png(1536, 384);
        let mut meta = TextureMeta::default_for_name(path);
        let default = cook_texture_2d(path, &png, &meta, CookPlatform::Web).unwrap();
        assert_eq!(
            (default.width, default.height, default.mips.len()),
            (64, 16, 7)
        );
        meta.max_size = Some(768);
        meta.platforms.insert(
            "web".into(),
            crate::meta::TexturePlatformRule {
                max_size: Some(512),
                ..Default::default()
            },
        );
        let web = cook_texture_2d(path, &png, &meta, CookPlatform::Web).unwrap();
        assert_eq!((web.width, web.height, web.mips.len()), (512, 128, 10));
        assert_eq!(web.format, default.format);
        assert_eq!(meta.effective_rule(CookPlatform::Pc).1, 768);
        assert_eq!(meta.effective_rule(CookPlatform::Android).1, 768);
        meta.platforms.get_mut("web").unwrap().max_size = Some(0);
        let full = cook_texture_2d(path, &png, &meta, CookPlatform::Web).unwrap();
        assert_eq!((full.width, full.height), (1536, 384));
    }

    #[test]
    fn compressed_textures_align_to_block_multiples_and_explicit_rgba8_is_honored() {
        let png = test_png(13, 11);
        let default_meta = TextureMeta::default_for_name("assets/textures/atrium.png");
        let cooked = cook_texture_2d(
            "assets/textures/atrium.png",
            &png,
            &default_meta,
            CookPlatform::Web,
        )
        .unwrap();
        assert_eq!(cooked.format, CookedPixelFormat::Bc3RgbaUnormSrgb);
        assert_eq!(cooked.width % 4, 0);
        assert_eq!(cooked.height % 4, 0);

        let mut explicit = default_meta;
        explicit.platforms.insert(
            "web".into(),
            crate::meta::TexturePlatformRule {
                format: Some(CookedPixelFormat::Rgba8UnormSrgb),
                ..Default::default()
            },
        );
        let rgba = cook_texture_2d(
            "assets/textures/atrium.png",
            &png,
            &explicit,
            CookPlatform::Web,
        )
        .unwrap();
        assert_eq!(rgba.format, CookedPixelFormat::Rgba8UnormSrgb);
        assert_eq!((rgba.width, rgba.height), (13, 11));
    }

    #[test]
    fn texture_2d_array_cooks_vertical_strip_slices_and_rejects_bad_height() {
        let strip = test_png(16, 64);
        let mut meta = TextureMeta::default_for_name("assets/textures/terrain_albedo_array.png");
        meta.array_layers = Some(4);
        let cooked = cook_texture_2d(
            "assets/textures/terrain_albedo_array.png",
            &strip,
            &meta,
            CookPlatform::Web,
        )
        .expect("cook 4-layer vertical strip as D2Array");
        assert_eq!(cooked.dimension, CookedTextureDimension::D2Array);
        assert_eq!(cooked.layers, 4);
        assert_eq!((cooked.width, cooked.height), (16, 16));
        assert_eq!(cooked.mips.len(), 5);
        cooked.validate().unwrap();

        meta.array_layers = Some(3);
        let err = cook_texture_2d(
            "assets/textures/terrain_albedo_array.png",
            &strip,
            &meta,
            CookPlatform::Web,
        )
        .unwrap_err();
        assert!(err.to_string().contains("evenly divisible"), "{err}");
    }
}
