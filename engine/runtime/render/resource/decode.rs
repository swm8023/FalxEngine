//! Lightweight runtime software fallback decoders (BC1/BC3/BC4/BC5/BC7 mode6, ASTC 4x4/6x6)
//! used when a GPU adapter lacks hardware BC or ASTC compressed texture support.

use crate::fileloader::cooked::CookedPixelFormat;

pub(super) fn decode_compressed_fallback(
    data: &[u8],
    width: u32,
    height: u32,
    format: CookedPixelFormat,
) -> Vec<u8> {
    match format {
        CookedPixelFormat::Bc1RgbaUnorm | CookedPixelFormat::Bc1RgbaUnormSrgb => {
            decode_4x4(data, width, height, 8, decode_bc1)
        }
        CookedPixelFormat::Bc3RgbaUnorm | CookedPixelFormat::Bc3RgbaUnormSrgb => {
            decode_4x4(data, width, height, 16, |src| {
                let a = decode_bc4(&src[0..8]);
                let mut c = decode_bc1(&src[8..16]);
                for i in 0..16 {
                    c[i][3] = a[i];
                }
                c
            })
        }
        CookedPixelFormat::Bc4RUnorm => decode_4x4(data, width, height, 8, |src| {
            let r = decode_bc4(src);
            std::array::from_fn(|i| [r[i], r[i], r[i], 255])
        }),
        CookedPixelFormat::Bc5RgUnorm => decode_4x4(data, width, height, 16, |src| {
            let r = decode_bc4(&src[0..8]);
            let g = decode_bc4(&src[8..16]);
            std::array::from_fn(|i| {
                let nx = r[i] as f32 / 255.0 * 2.0 - 1.0;
                let ny = g[i] as f32 / 255.0 * 2.0 - 1.0;
                let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                [r[i], g[i], ((nz * 0.5 + 0.5) * 255.0).round() as u8, 255]
            })
        }),
        CookedPixelFormat::Bc7RgbaUnorm | CookedPixelFormat::Bc7RgbaUnormSrgb => {
            decode_4x4(data, width, height, 16, decode_bc7_mode6)
        }
        CookedPixelFormat::Astc4x4Unorm | CookedPixelFormat::Astc4x4UnormSrgb => {
            decode_astc(data, width, height, 4, 4)
        }
        CookedPixelFormat::Astc6x6Unorm | CookedPixelFormat::Astc6x6UnormSrgb => {
            decode_astc(data, width, height, 6, 6)
        }
        _ => data.to_vec(),
    }
}

fn decode_4x4(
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
            let blk = f(&data[off..off + block_bytes]);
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
                    out[dst..dst + 4].copy_from_slice(&blk[py * 4 + px]);
                }
            }
        }
    }
    out
}

fn unpack565(v: u16) -> [u8; 3] {
    let r5 = ((v >> 11) & 0x1f) as u8;
    let g6 = ((v >> 5) & 0x3f) as u8;
    let b5 = (v & 0x1f) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

fn decode_bc1(src: &[u8]) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let idx = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
    let e0 = unpack565(c0);
    let e1 = unpack565(c1);
    let pal = if c0 > c1 {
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
    std::array::from_fn(|i| pal[((idx >> (i * 2)) & 3) as usize])
}

fn decode_bc4(src: &[u8]) -> [u8; 16] {
    let (a0, a1) = (src[0], src[1]);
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
    let mut b = [0_u8; 8];
    b[..6].copy_from_slice(&src[2..8]);
    let bits = u64::from_le_bytes(b);
    std::array::from_fn(|i| pal[((bits >> (i * 3)) & 7) as usize])
}

fn decode_bc7_mode6(src: &[u8]) -> [[u8; 4]; 16] {
    const W: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let bits = u128::from_le_bytes(src.try_into().unwrap());
    let mut pos = 7_u32;
    let mut read = |n: u32| -> u32 {
        let v = ((bits >> pos) & ((1_u128 << n) - 1)) as u32;
        pos += n;
        v
    };
    let mut r0 = [0_u8; 4];
    let mut r1 = [0_u8; 4];
    for ch in 0..4 {
        r0[ch] = read(7) as u8;
        r1[ch] = read(7) as u8;
    }
    let p0 = read(1) as u8;
    let p1 = read(1) as u8;
    let c0: [u8; 4] = std::array::from_fn(|ch| (r0[ch] << 1) | p0);
    let c1: [u8; 4] = std::array::from_fn(|ch| (r1[ch] << 1) | p1);
    std::array::from_fn(|i| {
        let w = W[read(if i == 0 { 3 } else { 4 }) as usize];
        std::array::from_fn(|ch| (((64 - w) * c0[ch] as u16 + w * c1[ch] as u16 + 32) >> 6) as u8)
    })
}

fn decode_astc(data: &[u8], width: u32, height: u32, bw: u32, bh: u32) -> Vec<u8> {
    const W2: [u16; 4] = [0, 21, 43, 64];
    let bx = width.div_ceil(bw) as usize;
    let by = height.div_ceil(bh) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * 16;
            let blk = &data[off..off + 16];
            if blk[0] == 0xFC && (blk[1] & 1) == 1 {
                let c = [blk[9], blk[11], blk[13], blk[15]];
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
                        out[dst..dst + 4].copy_from_slice(&c);
                    }
                }
                continue;
            }
            let bits = u128::from_le_bytes(blk.try_into().unwrap());
            let ep: [u8; 8] = std::array::from_fn(|i| ((bits >> (17 + i * 8)) & 0xff) as u8);
            let e0 = [ep[0], ep[2], ep[4], ep[6]];
            let e1 = [ep[1], ep[3], ep[5], ep[7]];
            let rw = ((bits >> 96) as u32).reverse_bits();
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
                    let w = W2[((rw >> ((gy * 4 + gx) * 2)) & 3) as usize];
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
