//! Select the base level offline. Each candidate is measured against the same
//! compressed full-size reference so several small losses cannot accumulate.
use crate::compress::{compress_rgba8, decompress_to_rgba8};
use crate::import_texture::downsample_rgba8;
use falx_runtime::{
    fileloader::cooked::{CookedPixelFormat, TextureMip},
    foundation::Result,
};

const MIN_SIDE: u32 = 64;

fn coordinate(i: u32, from: u32, to: u32) -> (usize, usize, f32) {
    let x = ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, (from - 1) as f32);
    let left = x as usize;
    (left, (left + 1).min(from as usize - 1), x - left as f32)
}

// Bilinear reconstruction at texel centers, in decoded 8-bit code values.
// Check every channel independently: flat RGB must not hide a lost alpha mask.
fn meets_psnr(reference: &[u8], width: u32, height: u32, candidate: &TextureMip, db: u8) -> bool {
    let mse_limit = (255.0 * 255.0) * 10f64.powf(-f64::from(db) / 10.0);
    let max_error = width as f64 * height as f64 * mse_limit;
    let mut errors = [0.0_f64; 4];
    let mut changed = [0u32; 4];
    let stride = candidate.width as usize * 4;
    let cols: Vec<_> = (0..width)
        .map(|x| coordinate(x, candidate.width, width))
        .collect();
    let pixels = &candidate.data;
    for (y, row) in reference.chunks_exact(width as usize * 4).enumerate() {
        let (top, bottom, fy) = coordinate(y as u32, candidate.height, height);
        let a = &pixels[top * stride..][..stride];
        let b = &pixels[bottom * stride..][..stride];
        for (&(left, right, fx), pixel) in cols.iter().zip(row.chunks_exact(4)) {
            for c in 0..4 {
                let i = left * 4 + c;
                let j = right * 4 + c;
                let upper = a[i] as f32 + fx * (a[j] as f32 - a[i] as f32);
                let lower = b[i] as f32 + fx * (b[j] as f32 - b[i] as f32);
                let delta = pixel[c] as f32 - (upper + fy * (lower - upper)).round();
                errors[c] += f64::from(delta * delta);
                changed[c] += u32::from(delta != 0.0);
            }
        }
        // Squared errors can only increase as we visit the remaining rows.
        if errors.iter().any(|&sum| sum > max_error) {
            return false;
        }
    }
    // Sparse emissions and lookup maps can be almost entirely background.
    // On changed texels alone allow at most twice the global RMS error.
    (0..4).all(|c| errors[c] <= 4.0 * mse_limit * f64::from(changed[c]))
}

/// Replace the raw base with the last passing size. Reuse the encoded bytes
/// in the mip chain instead of running the platform encoder a second time.
pub(crate) fn select(
    base: &mut TextureMip,
    format: CookedPixelFormat,
    srgb: bool,
    db: u8,
) -> Result<Option<Vec<u8>>> {
    let longest = base.width.max(base.height);
    if longest <= MIN_SIDE {
        return Ok(None);
    }
    let mut encoded = compress_rgba8(&base.data, base.width, base.height, format)?;
    let reference = decompress_to_rgba8(&encoded, base.width, base.height, format)?;
    let (bw, bh) = format.block_dimensions();
    let mut best = None;
    let mut target = longest.next_power_of_two() / 2;
    while target >= MIN_SIDE {
        let scaled = |side: u32, block: u32| {
            let n = (side * target + longest / 2) / longest;
            (n / block).max(1) * block
        };
        let width = scaled(base.width, bw);
        let height = scaled(base.height, bh);
        if width.max(height) < MIN_SIDE {
            break;
        }
        let data = downsample_rgba8(&base.data, base.width, base.height, width, height, srgb);
        let trial = compress_rgba8(&data, width, height, format)?;
        let decoded = TextureMip {
            width,
            height,
            data: decompress_to_rgba8(&trial, width, height, format)?,
        };
        if !meets_psnr(&reference, base.width, base.height, &decoded, db) {
            break;
        }
        best = Some(TextureMip {
            width,
            height,
            data,
        });
        encoded = trial;
        target /= 2;
    }
    if let Some(chosen) = best {
        *base = chosen;
    }
    Ok(Some(encoded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_compressed_images_shrink_and_high_frequency_alpha_survives() {
        let mut pixels = vec![160; 256 * 128 * 4];
        for format in [
            CookedPixelFormat::Bc7RgbaUnormSrgb,
            CookedPixelFormat::Bc3RgbaUnormSrgb,
            CookedPixelFormat::Astc4x4UnormSrgb,
        ] {
            let mut flat = TextureMip {
                width: 256,
                height: 128,
                data: pixels.clone(),
            };
            let encoded = select(&mut flat, format, true, 40).unwrap().unwrap();
            assert_eq!((flat.width, flat.height), (64, 32));
            assert_eq!(encoded, compress_rgba8(&flat.data, 64, 32, format).unwrap());
        }
        for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
            px[3] = if i % 2 == 0 { 255 } else { 0 };
        }
        let mut mask = TextureMip {
            width: 256,
            height: 128,
            data: pixels,
        };
        select(&mut mask, CookedPixelFormat::Bc3RgbaUnorm, false, 38).unwrap();
        assert_eq!((mask.width, mask.height), (256, 128));
    }

    #[test]
    fn one_bright_indicator_is_not_diluted_by_an_unchanged_background() {
        let mut original = vec![0; 256 * 256 * 4];
        original[2] = 255;
        let blank = TextureMip {
            width: 128,
            height: 128,
            data: vec![0; 128 * 128 * 4],
        };
        // Whole-image PSNR alone would report 48 dB.
        assert!(!meets_psnr(&original, 256, 256, &blank, 38));
    }

    #[test]
    fn threshold_applies_to_the_worst_channel_in_db() {
        let original = [100, 100, 100, 255].repeat(16);
        let other = TextureMip {
            width: 2,
            height: 2,
            data: [100, 100, 100, 252].repeat(4),
        };
        // A constant three-code error is 38.59 dB.
        assert!(meets_psnr(&original, 4, 4, &other, 38));
        assert!(!meets_psnr(&original, 4, 4, &other, 39));
    }
}
