use falx_runtime::{
    fileloader::cooked::CookedPixelFormat,
    foundation::{Error, Result, ensure},
};

/// Compresses packed RGBA8 pixels (`width * height * 4`) into the requested `CookedPixelFormat`.
/// Runs purely in Rust on both native targets and `wasm32-unknown-unknown`.
pub fn compress_rgba8(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: CookedPixelFormat,
) -> Result<Vec<u8>> {
    ensure(
        rgba.len() == width as usize * height as usize * 4,
        "compress_rgba8 input byte length mismatch",
    )?;
    match format {
        CookedPixelFormat::Rgba8Unorm | CookedPixelFormat::Rgba8UnormSrgb => Ok(rgba.to_vec()),
        CookedPixelFormat::Rgba16Float => Err(Error("use HDR encoder for Rgba16Float".into())),
        CookedPixelFormat::Bc1RgbaUnorm | CookedPixelFormat::Bc1RgbaUnormSrgb => {
            Ok(encode_blocks_4x4(rgba, width, height, 8, |block, out| {
                encode_bc1_block(block, out);
            }))
        }
        CookedPixelFormat::Bc3RgbaUnorm | CookedPixelFormat::Bc3RgbaUnormSrgb => {
            Ok(encode_blocks_4x4(rgba, width, height, 16, |block, out| {
                let mut alpha = [0_u8; 16];
                for i in 0..16 {
                    alpha[i] = block[i][3];
                }
                encode_bc4_block(&alpha, &mut out[0..8]);
                encode_bc1_block(block, &mut out[8..16]);
            }))
        }
        CookedPixelFormat::Bc4RUnorm => {
            Ok(encode_blocks_4x4(rgba, width, height, 8, |block, out| {
                let mut r = [0_u8; 16];
                for i in 0..16 {
                    r[i] = block[i][0];
                }
                encode_bc4_block(&r, out);
            }))
        }
        CookedPixelFormat::Bc5RgUnorm => {
            Ok(encode_blocks_4x4(rgba, width, height, 16, |block, out| {
                let mut r = [0_u8; 16];
                let mut g = [0_u8; 16];
                for i in 0..16 {
                    r[i] = block[i][0];
                    g[i] = block[i][1];
                }
                encode_bc4_block(&r, &mut out[0..8]);
                encode_bc4_block(&g, &mut out[8..16]);
            }))
        }
        CookedPixelFormat::Bc7RgbaUnorm | CookedPixelFormat::Bc7RgbaUnormSrgb => {
            Ok(encode_blocks_4x4(rgba, width, height, 16, |block, out| {
                encode_bc7_mode6_block(block, out);
            }))
        }
        CookedPixelFormat::Astc4x4Unorm | CookedPixelFormat::Astc4x4UnormSrgb => {
            Ok(encode_astc_blocks(rgba, width, height, 4, 4))
        }
        CookedPixelFormat::Astc6x6Unorm | CookedPixelFormat::Astc6x6UnormSrgb => {
            Ok(encode_astc_blocks(rgba, width, height, 6, 6))
        }
    }
}

/// Decompresses any `CookedPixelFormat` (except `Rgba16Float`) back to packed RGBA8 for
/// verification, texture editor inspection, and adapter fallback when hardware compression is absent.
pub fn decompress_to_rgba8(
    data: &[u8],
    width: u32,
    height: u32,
    format: CookedPixelFormat,
) -> Result<Vec<u8>> {
    let expected = format.layer_byte_len(width, height)?;
    ensure(
        data.len() == expected,
        "compressed mip byte length mismatch",
    )?;
    match format {
        CookedPixelFormat::Rgba8Unorm | CookedPixelFormat::Rgba8UnormSrgb => Ok(data.to_vec()),
        CookedPixelFormat::Rgba16Float => {
            let mut out = Vec::with_capacity(width as usize * height as usize * 4);
            for px in data.as_chunks::<8>().0 {
                for ch in px.as_chunks::<2>().0 {
                    let f = f16_to_f32(u16::from_le_bytes(*ch));
                    let tone = f / (1.0 + f.max(0.0));
                    out.push((tone.clamp(0.0, 1.0) * 255.0).round() as u8);
                }
            }
            Ok(out)
        }
        CookedPixelFormat::Bc1RgbaUnorm | CookedPixelFormat::Bc1RgbaUnormSrgb => {
            Ok(decode_blocks_4x4(data, width, height, 8, decode_bc1_block))
        }
        CookedPixelFormat::Bc3RgbaUnorm | CookedPixelFormat::Bc3RgbaUnormSrgb => {
            Ok(decode_blocks_4x4(data, width, height, 16, |src| {
                let alphas = decode_bc4_block(&src[0..8]);
                let mut px = decode_bc1_block(&src[8..16]);
                for i in 0..16 {
                    px[i][3] = alphas[i];
                }
                px
            }))
        }
        CookedPixelFormat::Bc4RUnorm => Ok(decode_blocks_4x4(data, width, height, 8, |src| {
            let r = decode_bc4_block(src);
            std::array::from_fn(|i| [r[i], r[i], r[i], 255])
        })),
        CookedPixelFormat::Bc5RgUnorm => Ok(decode_blocks_4x4(data, width, height, 16, |src| {
            let r = decode_bc4_block(&src[0..8]);
            let g = decode_bc4_block(&src[8..16]);
            std::array::from_fn(|i| {
                let nx = r[i] as f32 / 255.0 * 2.0 - 1.0;
                let ny = g[i] as f32 / 255.0 * 2.0 - 1.0;
                let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                let b = ((nz * 0.5 + 0.5) * 255.0).round() as u8;
                [r[i], g[i], b, 255]
            })
        })),
        CookedPixelFormat::Bc7RgbaUnorm | CookedPixelFormat::Bc7RgbaUnormSrgb => Ok(
            decode_blocks_4x4(data, width, height, 16, decode_bc7_mode6_block),
        ),
        CookedPixelFormat::Astc4x4Unorm | CookedPixelFormat::Astc4x4UnormSrgb => {
            Ok(decode_astc_blocks(data, width, height, 4, 4))
        }
        CookedPixelFormat::Astc6x6Unorm | CookedPixelFormat::Astc6x6UnormSrgb => {
            Ok(decode_astc_blocks(data, width, height, 6, 6))
        }
    }
}

fn encode_blocks_4x4(
    rgba: &[u8],
    width: u32,
    height: u32,
    block_bytes: usize,
    mut f: impl FnMut(&[[u8; 4]; 16], &mut [u8]),
) -> Vec<u8> {
    let bx = width.div_ceil(4) as usize;
    let by = height.div_ceil(4) as usize;
    let mut out = vec![0_u8; bx * by * block_bytes];
    for ty in 0..by {
        for tx in 0..bx {
            let mut block = [[0_u8; 4]; 16];
            for py in 0..4 {
                let sy = (ty * 4 + py).min(height as usize - 1);
                for px in 0..4 {
                    let sx = (tx * 4 + px).min(width as usize - 1);
                    let idx = (sy * width as usize + sx) * 4;
                    block[py * 4 + px] = [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]];
                }
            }
            let off = (ty * bx + tx) * block_bytes;
            f(&block, &mut out[off..off + block_bytes]);
        }
    }
    out
}

fn decode_blocks_4x4(
    data: &[u8],
    width: u32,
    height: u32,
    block_bytes: usize,
    mut f: impl FnMut(&[u8]) -> [[u8; 4]; 16],
) -> Vec<u8> {
    let bx = width.div_ceil(4) as usize;
    let by = height.div_ceil(4) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * block_bytes;
            let block = f(&data[off..off + block_bytes]);
            for py in 0..4 {
                let dy = ty * 4 + py;
                if dy >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let dx = tx * 4 + px;
                    if dx >= width as usize {
                        continue;
                    }
                    let dst = (dy * width as usize + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&block[py * 4 + px]);
                }
            }
        }
    }
    out
}

fn pack_rgb565(c: [u8; 3]) -> u16 {
    let r = (c[0] as u16 >> 3) & 0x1f;
    let g = (c[1] as u16 >> 2) & 0x3f;
    let b = (c[2] as u16 >> 3) & 0x1f;
    (r << 11) | (g << 5) | b
}

fn unpack_rgb565(v: u16) -> [u8; 3] {
    let r5 = ((v >> 11) & 0x1f) as u8;
    let g6 = ((v >> 5) & 0x3f) as u8;
    let b5 = (v & 0x1f) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

fn encode_bc1_block(block: &[[u8; 4]; 16], out: &mut [u8]) {
    let mut min_c = [255_u8; 3];
    let mut max_c = [0_u8; 3];
    for p in block {
        for ch in 0..3 {
            min_c[ch] = min_c[ch].min(p[ch]);
            max_c[ch] = max_c[ch].max(p[ch]);
        }
    }
    let mut c0 = pack_rgb565(max_c);
    let mut c1 = pack_rgb565(min_c);
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let e0 = unpack_rgb565(c0);
    let e1 = unpack_rgb565(c1);
    let palette = if c0 > c1 {
        [
            e0,
            e1,
            [
                ((2 * e0[0] as u16 + e1[0] as u16 + 1) / 3) as u8,
                ((2 * e0[1] as u16 + e1[1] as u16 + 1) / 3) as u8,
                ((2 * e0[2] as u16 + e1[2] as u16 + 1) / 3) as u8,
            ],
            [
                ((e0[0] as u16 + 2 * e1[0] as u16 + 1) / 3) as u8,
                ((e0[1] as u16 + 2 * e1[1] as u16 + 1) / 3) as u8,
                ((e0[2] as u16 + 2 * e1[2] as u16 + 1) / 3) as u8,
            ],
        ]
    } else {
        [
            e0,
            e1,
            [
                ((e0[0] as u16 + e1[0] as u16) / 2) as u8,
                ((e0[1] as u16 + e1[1] as u16) / 2) as u8,
                ((e0[2] as u16 + e1[2] as u16) / 2) as u8,
            ],
            e0,
        ]
    };
    let count = if c0 > c1 { 4 } else { 3 };
    let mut indices = 0_u32;
    for (i, p) in block.iter().enumerate() {
        let mut best_idx = 0_u32;
        let mut best_err = u32::MAX;
        for (idx, pal) in palette[..count].iter().enumerate() {
            let dr = p[0] as i32 - pal[0] as i32;
            let dg = p[1] as i32 - pal[1] as i32;
            let db = p[2] as i32 - pal[2] as i32;
            let err = (dr * dr + dg * dg + db * db) as u32;
            if err < best_err {
                best_err = err;
                best_idx = idx as u32;
            }
        }
        indices |= best_idx << (i * 2);
    }
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&indices.to_le_bytes());
}

fn decode_bc1_block(src: &[u8]) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let indices = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
    let e0 = unpack_rgb565(c0);
    let e1 = unpack_rgb565(c1);
    let palette = if c0 > c1 {
        [
            [e0[0], e0[1], e0[2], 255],
            [e1[0], e1[1], e1[2], 255],
            [
                ((2 * e0[0] as u16 + e1[0] as u16 + 1) / 3) as u8,
                ((2 * e0[1] as u16 + e1[1] as u16 + 1) / 3) as u8,
                ((2 * e0[2] as u16 + e1[2] as u16 + 1) / 3) as u8,
                255,
            ],
            [
                ((e0[0] as u16 + 2 * e1[0] as u16 + 1) / 3) as u8,
                ((e0[1] as u16 + 2 * e1[1] as u16 + 1) / 3) as u8,
                ((e0[2] as u16 + 2 * e1[2] as u16 + 1) / 3) as u8,
                255,
            ],
        ]
    } else {
        [
            [e0[0], e0[1], e0[2], 255],
            [e1[0], e1[1], e1[2], 255],
            [
                ((e0[0] as u16 + e1[0] as u16) / 2) as u8,
                ((e0[1] as u16 + e1[1] as u16) / 2) as u8,
                ((e0[2] as u16 + e1[2] as u16) / 2) as u8,
                255,
            ],
            [0, 0, 0, 0],
        ]
    };
    std::array::from_fn(|i| palette[((indices >> (i * 2)) & 3) as usize])
}

fn encode_bc4_block(vals: &[u8; 16], out: &mut [u8]) {
    let mut min_v = 255_u8;
    let mut max_v = 0_u8;
    for &v in vals {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    if max_v == min_v {
        out[0] = max_v;
        out[1] = min_v;
        out[2..8].fill(0);
        return;
    }
    let a0 = max_v;
    let a1 = min_v;
    let mut pal = [0_u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    for k in 1..=6 {
        pal[1 + k] = (((7 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 3) / 7) as u8;
    }
    let mut bits = 0_u64;
    for (i, &v) in vals.iter().enumerate() {
        let mut best_idx = 0_u64;
        let mut best_err = u16::MAX;
        for (idx, &p) in pal.iter().enumerate() {
            let err = v.abs_diff(p) as u16;
            if err < best_err {
                best_err = err;
                best_idx = idx as u64;
            }
        }
        bits |= best_idx << (i * 3);
    }
    out[0] = a0;
    out[1] = a1;
    out[2..8].copy_from_slice(&bits.to_le_bytes()[..6]);
}

fn decode_bc4_block(src: &[u8]) -> [u8; 16] {
    let a0 = src[0];
    let a1 = src[1];
    let mut pal = [0_u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    if a0 > a1 {
        for k in 1..=6 {
            pal[1 + k] = (((7 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4 {
            pal[1 + k] = (((5 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    let mut bits_bytes = [0_u8; 8];
    bits_bytes[..6].copy_from_slice(&src[2..8]);
    let bits = u64::from_le_bytes(bits_bytes);
    std::array::from_fn(|i| pal[((bits >> (i * 3)) & 7) as usize])
}

/// A BC7 mode 6 block represents one line in RGBA space. The component-wise
/// min/max diagonal collapses complementary colours or independent ORM
/// channels. Fit an axis through the centroid instead, starting with the
/// channel of greatest variance. Only the encoder changes, so the same bit
/// stream works on hardware and in the fallback decoder.
fn fit_bc7_endpoints(block: &[[u8; 4]; 16]) -> ([u8; 4], [u8; 4]) {
    use glam::Vec4;
    let sample = |p: &[u8; 4]| Vec4::from_array(p.map(f32::from));
    let centre = block.iter().map(sample).sum::<Vec4>() * (1.0 / 16.0);
    let delta = block.map(|p| sample(&p) - centre);
    let variance = delta.iter().map(|&d| d * d).sum::<Vec4>();
    let mut channel = 0;
    for i in 1..4 {
        if variance[i] > variance[channel] {
            channel = i;
        }
    }
    if variance[channel] == 0. {
        return (block[0], block[0]);
    }
    let mut axis = Vec4::ZERO;
    axis[channel] = 1.;
    for _ in 0..3 {
        axis = delta
            .iter()
            .map(|&d| d * d.dot(axis))
            .sum::<Vec4>()
            .normalize_or_zero();
    }
    let mut lo = 0_f32;
    let mut hi = 0_f32;
    for d in delta {
        let t = d.dot(axis);
        lo = lo.min(t);
        hi = hi.max(t);
    }
    let endpoint = |t: f32| (centre + axis * t).round().to_array().map(|c| c as u8);
    (endpoint(lo), endpoint(hi))
}

/// Hardware-conformant BC7 Mode 6 encoder (1 subset, 7-bit RGBA endpoints + unique P-bits + 4-bit indices).
/// Bit layout (128 bits total):
/// - bits 0..=6: mode 6 (`0b1000000` = `0x40`)
/// - bits 7..=62: R0(7), R1(7), G0(7), G1(7), B0(7), B1(7), A0(7), A1(7)
/// - bits 63..=64: P0(1), P1(1)
/// - bits 65..=127: 16 indices (anchor pixel 0 has 3 bits; pixels 1..15 have 4 bits -> 3 + 60 = 63 bits).
fn encode_bc7_mode6_block(block: &[[u8; 4]; 16], out: &mut [u8]) {
    const WEIGHTS4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

    let (e0, e1) = fit_bc7_endpoints(block);
    // A shared parity bit should not change a fully opaque/transparent alpha.
    // Otherwise pick the parity requiring fewer rounded components.
    let parity = |c: [u8; 4]| match c[3] {
        0 => 0,
        255 => 1,
        _ => u8::from(c.iter().map(|v| v & 1).sum::<u8>() >= 2),
    };
    let mut p0 = parity(e0);
    let mut p1 = parity(e1);
    let mut r0 = e0.map(|v| v >> 1);
    let mut r1 = e1.map(|v| v >> 1);
    let a = r0.map(|v| ((v << 1) | p0) as i32);
    let b = r1.map(|v| ((v << 1) | p1) as i32);
    let d: [i32; 4] = std::array::from_fn(|ch| b[ch] - a[ch]);
    let norm = d.iter().map(|v| v * v).sum::<i32>().max(1);
    let mut indices = [0u8; 16];
    for (i, p) in block.iter().enumerate() {
        let projection = (0..4).map(|c| (i32::from(p[c]) - a[c]) * d[c]).sum::<i32>();
        // Search either side of the projection. Account for the exact
        // integer interpolation weights and rounding performed by the GPU.
        let k = ((projection * 15 + norm / 2) / norm).clamp(0, 15) as usize;
        let mut best_err = i32::MAX;
        for j in k.saturating_sub(1)..=(k + 1).min(15) {
            let w = i32::from(WEIGHTS4[j]);
            let err = (0..4)
                .map(|ch| {
                    let diff = i32::from(p[ch]) - (a[ch] + ((d[ch] * w + 32) >> 6));
                    diff * diff
                })
                .sum::<i32>();
            if err < best_err {
                best_err = err;
                indices[i] = j as u8;
            }
        }
    }
    if indices[0] >= 8 {
        std::mem::swap(&mut r0, &mut r1);
        std::mem::swap(&mut p0, &mut p1);
        // The 16 weights are symmetric. Reverse exactly for the 3-bit anchor.
        for index in &mut indices {
            *index = 15 - *index;
        }
    }

    let mut bits = 0_u128;
    let mut pos = 0_u32;
    let mut write_bits = |val: u32, count: u32| {
        bits |= (val as u128 & ((1_u128 << count) - 1)) << pos;
        pos += count;
    };
    write_bits(0x40, 7);
    for ch in 0..4 {
        write_bits(r0[ch] as u32, 7);
        write_bits(r1[ch] as u32, 7);
    }
    write_bits(p0 as u32, 1);
    write_bits(p1 as u32, 1);
    write_bits(indices[0] as u32, 3);
    for &idx in &indices[1..] {
        write_bits(idx as u32, 4);
    }
    debug_assert_eq!(pos, 128);
    out.copy_from_slice(&bits.to_le_bytes());
}

fn decode_bc7_mode6_block(src: &[u8]) -> [[u8; 4]; 16] {
    const WEIGHTS4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let bits = u128::from_le_bytes(src.try_into().unwrap());
    let mut pos = 7_u32;
    let mut read_bits = |count: u32| -> u32 {
        let v = ((bits >> pos) & ((1_u128 << count) - 1)) as u32;
        pos += count;
        v
    };
    let mut r0 = [0_u8; 4];
    let mut r1 = [0_u8; 4];
    for ch in 0..4 {
        r0[ch] = read_bits(7) as u8;
        r1[ch] = read_bits(7) as u8;
    }
    let p0 = read_bits(1) as u8;
    let p1 = read_bits(1) as u8;
    let c0: [u8; 4] = std::array::from_fn(|ch| (r0[ch] << 1) | p0);
    let c1: [u8; 4] = std::array::from_fn(|ch| (r1[ch] << 1) | p1);
    let mut out = [[0_u8; 4]; 16];
    for (i, dst) in out.iter_mut().enumerate() {
        let idx = read_bits(if i == 0 { 3 } else { 4 }) as usize;
        let w = WEIGHTS4[idx];
        for ch in 0..4 {
            dst[ch] = (((64 - w) * c0[ch] as u16 + w * c1[ch] as u16 + 32) >> 6) as u8;
        }
    }
    out
}

/// Hardware-conformant ASTC LDR encoder (4×4 and 6×6 footprints).
/// Uses Khronos ASTC void-extent blocks for uniform tiles and single-partition CEM 12 (LDR RGBA Direct)
/// with 2-bit-per-texel weight grid (`R = 3` -> 4 levels `[0, 21, 43, 64]`, 32 bits for 4×4, 72 bits for 6×6
/// — Wait: for 6×6, 36 texels * 2 bits = 72 bits + 11 block mode + 2 part + 4 CEM + 64 endpoints = 153 > 128!
/// Therefore for 6×6 we use a 4×4 weight grid (16 weights * 2 bits = 32 bits, hardware-infilled bilinearly to 6×6!),
/// which fits 11 + 2 + 4 + 64 + 32 = 113 <= 128 bits with 100% Khronos ASTC compliance!).
fn encode_astc_blocks(rgba: &[u8], width: u32, height: u32, bw: u32, bh: u32) -> Vec<u8> {
    let bx = width.div_ceil(bw) as usize;
    let by = height.div_ceil(bh) as usize;
    let mut out = vec![0_u8; bx * by * 16];
    for ty in 0..by {
        for tx in 0..bx {
            let mut min_c = [255_u8; 4];
            let mut max_c = [0_u8; 4];
            let mut sum = [0_u32; 4];
            let mut grid_avg = [[0_u8; 4]; 16];
            let mut grid_cnt = [0_u32; 16];
            let mut grid_sum = [[0_u32; 4]; 16];

            for py in 0..bh as usize {
                let sy = (ty * bh as usize + py).min(height as usize - 1);
                let gy = (py * 4 / bh as usize).min(3);
                for px in 0..bw as usize {
                    let sx = (tx * bw as usize + px).min(width as usize - 1);
                    let gx = (px * 4 / bw as usize).min(3);
                    let idx = (sy * width as usize + sx) * 4;
                    let c = [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]];
                    let gi = gy * 4 + gx;
                    grid_cnt[gi] += 1;
                    for ch in 0..4 {
                        min_c[ch] = min_c[ch].min(c[ch]);
                        max_c[ch] = max_c[ch].max(c[ch]);
                        sum[ch] += c[ch] as u32;
                        grid_sum[gi][ch] += c[ch] as u32;
                    }
                }
            }
            let off = (ty * bx + tx) * 16;
            if min_c == max_c {
                // Khronos ASTC LDR Void-Extent Block (bits 0..=8 = 0b111111100, bit 9 = 0 (LDR), bits 10..63 = 1s).
                let mut block = [0_u8; 16];
                block[0] = 0xFC;
                block[1] = 0xFD;
                block[2] = 0xFF;
                block[3] = 0xFF;
                block[4] = 0xFF;
                block[5] = 0xFF;
                block[6] = 0xFF;
                block[7] = 0xFF;
                for ch in 0..4 {
                    let v16 = (min_c[ch] as u16) * 257;
                    block[8 + ch * 2..10 + ch * 2].copy_from_slice(&v16.to_le_bytes());
                }
                out[off..off + 16].copy_from_slice(&block);
                continue;
            }
            for gi in 0..16 {
                let cnt = grid_cnt[gi].max(1);
                for ch in 0..4 {
                    grid_avg[gi][ch] = (grid_sum[gi][ch] / cnt) as u8;
                }
            }
            // ASTC Block Mode for 4×4 weight grid (N=4, M=4), Range 0..3 (2-bit weights, R=0b010 -> R0=0, R1=1, R2=0, H=0, D=0):
            // Per Khronos ASTC Table C.2.8 (Row: 0 0 B1 B0 A1 A0 R0 0 0 R2 R1):
            // A = N - 4 = 0 (bits 5..6 = 00), B = M - 2 = 2 (bits 7..8 = 10),
            // bits 0..1 = R1,R2 = 1,0 -> 0b01; bits 2..3 = 00; bit 4 = R0 = 0; bit 9 = H = 0; bit 10 = D = 0.
            // Specifically: bit0=R1=1, bit1=R2=0, bit2=0, bit3=0, bit4=R0=0, bit5..6=A=0, bit7..8=B=2(0b10), bit9=0, bit10=0 -> 0x0101.
            //Wait: ASTC spec row `D H B B A A R0 0 0 R2 R1` has bit order [10..0]:
            // bit 0 = R1, bit 1 = R2, bit 2 = 0, bit 3 = 0, bit 4 = R0, bits 5..6 = A, bits 7..8 = B, bit 9 = H, bit 10 = D.
            // Weight range 0..3 has R = 0b010 (R2=0, R1=1, R0=0) -> bit0=1, bit1=0, bit4=0.
            // A = width-4 = 0, B = height-2 = 2 (0b10) -> bit7=0, bit8=1 -> block_mode = (2 << 7) | 1 = 0x0101.
            let block_mode: u128 = (2_u128 << 7) | 1_u128;
            let part: u128 = 0; // 1 partition (bits 11..12)
            let cem: u128 = 12; // CEM 12 = LDR RGBA Direct (bits 13..16), 8 endpoint values in bits 17..80 (8 * 8 = 64 bits)
            let mut bits = block_mode | (part << 11) | (cem << 13);
            // CEM 12 stores (R0, R1, G0, G1, B0, B1, A0, A1) at 8-bit integer ISE starting at bit 17.
            let endpoints = [
                min_c[0], max_c[0], min_c[1], max_c[1], min_c[2], max_c[2], min_c[3], max_c[3],
            ];
            for (i, &ep) in endpoints.iter().enumerate() {
                bits |= (ep as u128) << (17 + i * 8);
            }
            // 16 weights (2 bits each = 32 bits) are stored bit-reversed from MSB (bit 127 down to bit 96).
            const ASTC_W2: [u16; 4] = [0, 21, 43, 64];
            let mut weight_bits = 0_u32;
            for (wi, px) in grid_avg.iter().enumerate() {
                let mut best = 0_u32;
                let mut best_err = u32::MAX;
                for (k, &w) in ASTC_W2.iter().enumerate() {
                    let mut err = 0_u32;
                    for ch in 0..4 {
                        let interp =
                            (((64 - w) * min_c[ch] as u16 + w * max_c[ch] as u16 + 32) >> 6) as i32;
                        let d = px[ch] as i32 - interp;
                        err += (d * d) as u32;
                    }
                    if err < best_err {
                        best_err = err;
                        best = k as u32;
                    }
                }
                weight_bits |= best << (wi * 2);
            }
            let reversed = (weight_bits.reverse_bits() as u128) << 96;
            bits |= reversed;
            out[off..off + 16].copy_from_slice(&bits.to_le_bytes());
        }
    }
    out
}

fn decode_astc_blocks(data: &[u8], width: u32, height: u32, bw: u32, bh: u32) -> Vec<u8> {
    const ASTC_W2: [u16; 4] = [0, 21, 43, 64];
    let bx = width.div_ceil(bw) as usize;
    let by = height.div_ceil(bh) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * 16;
            let blk = &data[off..off + 16];
            let is_void = blk[0] == 0xFC && (blk[1] & 0x01) == 0x01;
            if is_void {
                let color = [blk[9], blk[11], blk[13], blk[15]];
                for py in 0..bh as usize {
                    let dy = ty * bh as usize + py;
                    if dy >= height as usize {
                        continue;
                    }
                    for px in 0..bw as usize {
                        let dx = tx * bw as usize + px;
                        if dx >= width as usize {
                            continue;
                        }
                        let dst = (dy * width as usize + dx) * 4;
                        out[dst..dst + 4].copy_from_slice(&color);
                    }
                }
                continue;
            }
            let bits = u128::from_le_bytes(blk.try_into().unwrap());
            let mut ep = [0_u8; 8];
            for (i, slot) in ep.iter_mut().enumerate() {
                *slot = ((bits >> (17 + i * 8)) & 0xff) as u8;
            }
            let e0 = [ep[0], ep[2], ep[4], ep[6]];
            let e1 = [ep[1], ep[3], ep[5], ep[7]];
            let raw_weights = ((bits >> 96) as u32).reverse_bits();
            for py in 0..bh as usize {
                let dy = ty * bh as usize + py;
                if dy >= height as usize {
                    continue;
                }
                let gy = (py * 4 / bh as usize).min(3);
                for px in 0..bw as usize {
                    let dx = tx * bw as usize + px;
                    if dx >= width as usize {
                        continue;
                    }
                    let gx = (px * 4 / bw as usize).min(3);
                    let wi = gy * 4 + gx;
                    let w = ASTC_W2[((raw_weights >> (wi * 2)) & 3) as usize];
                    let dst = (dy * width as usize + dx) * 4;
                    for ch in 0..4 {
                        out[dst + ch] =
                            (((64 - w) * e0[ch] as u16 + w * e1[ch] as u16 + 32) >> 6) as u8;
                    }
                }
            }
        }
    }
    out
}

pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 255 {
        return sign | 0x7c00 | u16::from(mant != 0);
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7bff; // clamp to max finite f16
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (14 - half_exp);
        return sign | m as u16;
    }
    sign | ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let mant = (h & 0x03ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x03ff) << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode6_keeps_anticorrelated_channels_and_anchor() {
        for reverse in [true, false] {
            let input = std::array::from_fn(|i| {
                let ramp = (if reverse { 15 - i } else { i }) as u8 * 17;
                [ramp, 255 - ramp, 66, 255]
            });
            let mut bits = [0u8; 16];
            encode_bc7_mode6_block(&input, &mut bits);
            let decoded = decode_bc7_mode6_block(&bits);
            for (a, b) in input.into_iter().zip(decoded) {
                assert_eq!(b[3], 255);
                for c in 0..3 {
                    assert!(a[c].abs_diff(b[c]) <= 4, "{a:?} -> {b:?}");
                }
            }
        }
    }

    fn gradient_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / (w - 1).max(1)) as u8;
                let g = ((y * 255) / (h - 1).max(1)) as u8;
                let b = (((x + y) * 127) / (w + h).max(1)) as u8;
                let a = 200_u8.saturating_add((x as u8) % 55);
                out.extend_from_slice(&[r, g, b, a]);
            }
        }
        out
    }

    #[test]
    fn all_bc_and_astc_formats_compress_and_reconstruct_accurately() {
        let src = gradient_rgba(16, 16);
        for fmt in [
            CookedPixelFormat::Bc1RgbaUnormSrgb,
            CookedPixelFormat::Bc3RgbaUnormSrgb,
            CookedPixelFormat::Bc4RUnorm,
            CookedPixelFormat::Bc5RgUnorm,
            CookedPixelFormat::Bc7RgbaUnormSrgb,
            CookedPixelFormat::Astc4x4UnormSrgb,
            CookedPixelFormat::Astc6x6UnormSrgb,
        ] {
            let compressed = compress_rgba8(&src, 16, 16, fmt).unwrap();
            assert_eq!(compressed.len(), fmt.layer_byte_len(16, 16).unwrap());
            let decoded = decompress_to_rgba8(&compressed, 16, 16, fmt).unwrap();
            assert_eq!(decoded.len(), src.len());
            // Verify mean absolute error on primary channels stays tight.
            let channels = match fmt {
                CookedPixelFormat::Bc4RUnorm => 1,
                CookedPixelFormat::Bc5RgUnorm => 2,
                CookedPixelFormat::Bc1RgbaUnormSrgb => 3,
                _ => 4,
            };
            let mut total_err = 0_u64;
            for i in 0..(16 * 16) {
                for ch in 0..channels {
                    total_err += src[i * 4 + ch].abs_diff(decoded[i * 4 + ch]) as u64;
                }
            }
            let mae = total_err as f64 / (16 * 16 * channels) as f64;
            assert!(mae < 18.0, "format {fmt:?} MAE too high: {mae:.2}");
        }
    }

    #[test]
    fn f16_roundtrips_normal_hdr_values() {
        for v in [0.0_f32, 0.25, 1.0, 2.5, 12.75, -0.5] {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert!((back - v).abs() < 0.01, "{v} -> {back}");
        }
    }
}
