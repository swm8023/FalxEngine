use crate::compress::{f16_to_f32, f32_to_f16};
use crate::import_texture::{decode_hdr_rgba32f, encode_hdr_rgba32f};
use crate::meta::HdriMeta;
use falx_runtime::{
    fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, FilterMode, IblAsset, ReflectionAtlas,
        SamplerConfig, TextureAsset, TextureMip, WrapMode,
    },
    foundation::{Result, binary::{Reader, Writer}, ensure},
};
use glam::Vec3;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Optional files owned by the environment, in a stable order even when only
/// one kind is present. Keep cooking, cache invalidation and edits in sync.
pub fn companion_paths(hdri: &str) -> [String; 2] {
    [format!("{hdri}.irradiance.bin"), format!("{hdri}.reflections.bin")]
}

pub const MAX_REFLECTION_BYTES: usize = 20 + ReflectionAtlas::MAX_PROBES as usize
    * (ReflectionAtlas::DESCRIPTOR_BYTES + 2 * 1024 * 512 * 6);

/// Precomputes an equirectangular Radiance `.hdr` into a full Falx `IblAsset`:
/// Skybox CubeMap + Diffuse Irradiance CubeMap + GGX Prefiltered Specular CubeMap Mips + BRDF LUT.
pub fn cook_hdri_to_ibl(hdr_bytes: &[u8], meta: &HdriMeta) -> Result<IblAsset> {
    let (w, h, pixels) = decode_hdr_rgba32f(hdr_bytes)?;
    let cube_sampler = SamplerConfig {
        wrap_u: WrapMode::ClampToEdge,
        wrap_v: WrapMode::ClampToEdge,
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        mip_filter: FilterMode::Linear,
    };

    let sky_size = meta.skybox_size.clamp(16, 512);
    let sky_data = render_cube_mip(sky_size, |dir| {
        sample_equirect(&pixels, w, h, equirect_uv(dir))
    });
    let skybox = TextureAsset {
        width: sky_size,
        height: sky_size,
        layers: 6,
        dimension: CookedTextureDimension::Cube,
        format: CookedPixelFormat::Rgba16Float,
        sampler: cube_sampler,
        mips: vec![TextureMip {
            width: sky_size,
            height: sky_size,
            data: sky_data,
        }],
    };

    let panorama = Panorama::new(w, h, pixels);
    let irr_size = meta.irradiance_size.clamp(8, 64);
    let irr_data = render_cube_mip(irr_size, |normal| convolve_irradiance(&panorama, normal));
    let irradiance = TextureAsset {
        width: irr_size,
        height: irr_size,
        layers: 6,
        dimension: CookedTextureDimension::Cube,
        format: CookedPixelFormat::Rgba16Float,
        sampler: cube_sampler,
        mips: vec![TextureMip {
            width: irr_size,
            height: irr_size,
            data: irr_data,
        }],
    };

    let pre_size = meta.prefilter_size.clamp(16, 256);
    let mip_levels = pre_size.ilog2() + 1;
    let mut pre_mips = Vec::with_capacity(mip_levels as usize);
    for mip in 0..mip_levels {
        let s = (pre_size >> mip).max(1);
        let roughness = if mip_levels > 1 {
            mip as f32 / (mip_levels - 1) as f32
        } else {
            0.0
        };
        let data = if mip == 0 {
            // Integrate the texel footprint even for the sharpest mip.
            let solid_angle = 4. * PI / (6 * s * s) as f32;
            render_cube_mip(s, |dir| panorama.sample(dir, solid_angle))
        } else {
            let samples = (32_u32 << mip).min(1024);
            let kernel = ggx_kernel(roughness, samples);
            render_cube_mip(s, |dir| prefilter_ggx(&panorama, dir, &kernel))
        };
        pre_mips.push(TextureMip {
            width: s,
            height: s,
            data,
        });
    }
    let prefilter = TextureAsset {
        width: pre_size,
        height: pre_size,
        layers: 6,
        dimension: CookedTextureDimension::Cube,
        format: CookedPixelFormat::Rgba16Float,
        sampler: cube_sampler,
        mips: pre_mips,
    };

    let lut_size = meta.brdf_lut_size.clamp(16, 256);
    let lut_data = integrate_brdf_lut(lut_size);
    let brdf_lut = TextureAsset {
        width: lut_size,
        height: lut_size,
        layers: 1,
        dimension: CookedTextureDimension::D2,
        format: CookedPixelFormat::Rgba16Float,
        sampler: cube_sampler,
        mips: vec![TextureMip {
            width: lut_size,
            height: lut_size,
            data: lut_data,
        }],
    };

    let ibl = IblAsset {
        skybox,
        irradiance,
        prefilter,
        brdf_lut,
        irradiance_volume: None,
        local_reflections: None,
    };
    ibl.validate()?;
    Ok(ibl)
}

/// Generates a crisp studio sky + warm sun + cool fill HDRI `.hdr` stream for samples and tests.
pub fn generate_studio_hdr(width: u32, height: u32) -> Vec<u8> {
    let sun_dir = Vec3::new(-0.45, 0.72, 0.52).normalize();
    let fill_dir = Vec3::new(0.7, 0.35, -0.6).normalize();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        let theta = v * PI;
        let sin_t = theta.sin();
        let cos_t = theta.cos();
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let phi = (u - 0.5) * TAU;
            let dir = Vec3::new(sin_t * phi.cos(), cos_t, sin_t * phi.sin()).normalize();
            let horizon = (1.0 - dir.y.abs()).powf(3.0);
            let sky = if dir.y >= 0.0 {
                let zenith = Vec3::new(0.14, 0.30, 0.62);
                let horiz = Vec3::new(0.62, 0.74, 0.88);
                zenith.lerp(horiz, horizon)
            } else {
                let ground = Vec3::new(0.08, 0.09, 0.11);
                let horiz = Vec3::new(0.30, 0.32, 0.36);
                ground.lerp(horiz, horizon)
            };
            let sun = dir.dot(sun_dir).max(0.0).powf(96.0) * Vec3::new(10.0, 8.8, 7.2)
                + dir.dot(sun_dir).max(0.0).powf(8.0) * Vec3::new(0.9, 0.75, 0.55);
            let fill = dir.dot(fill_dir).max(0.0).powf(12.0) * Vec3::new(0.6, 0.85, 1.3);
            let c = sky + sun + fill;
            pixels.push([c.x, c.y, c.z, 1.0]);
        }
    }
    encode_hdr_rgba32f(width, height, &pixels)
}

fn cube_direction(face: usize, u: f32, v: f32) -> Vec3 {
    let dir = match face {
        0 => Vec3::new(1.0, -v, -u),  // +X
        1 => Vec3::new(-1.0, -v, u),  // -X
        2 => Vec3::new(u, 1.0, v),    // +Y
        3 => Vec3::new(u, -1.0, -v),  // -Y
        4 => Vec3::new(u, -v, 1.0),   // +Z
        _ => Vec3::new(-u, -v, -1.0), // -Z
    };
    dir.normalize()
}

// A GGX sample covers a finite solid angle. Fetch an appropriately blurred
// panorama so small, bright windows or lamps cannot appear as a noisy grid
// of point reflections on a rough surface. Build in linear radiance.
struct Panorama {
    levels: Vec<(u32, u32, Vec<[f32; 4]>)>,
}

impl Panorama {
    fn new(w: u32, h: u32, pixels: Vec<[f32; 4]>) -> Self {
        let mut levels = vec![(w, h, pixels)];
        while let Some((width, height, src)) = levels.last() {
            let (w, h) = (*width, *height);
            if w <= 4 || h <= 2 {
                break;
            }
            let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
            let mut dst = Vec::with_capacity((nw * nh) as usize);
            for row in 0..nh {
                let y0 = 2 * row;
                let y1 = (y0 + 1).min(h - 1);
                let area = |y: u32| ((y as f32 + 0.5) * PI / h as f32).sin();
                let weight = area(y1) / (area(y0) + area(y1));
                for col in 0..nw {
                    let x0 = 2 * col;
                    let x1 = (x0 + 1).min(w - 1);
                    let sample = |x, y| Vec3::from_slice(&src[(y * w + x) as usize]);
                    let a = sample(x0, y0) + sample(x1, y0);
                    let b = sample(x0, y1) + sample(x1, y1);
                    dst.push((a.lerp(b, weight) * 0.5).extend(1.).to_array());
                }
            }
            levels.push((nw, nh, dst));
        }
        Self { levels }
    }

    fn sample(&self, dir: Vec3, solid_angle: f32) -> Vec3 {
        let (w, h, _) = self.levels[0];
        let latitude = (1. - dir.y * dir.y).max(0.).sqrt().max(1. / h as f32);
        let area = (TAU * PI) * latitude / (w as f32 * h as f32);
        // A little overlap between taps controls the variance near light sources.
        let mip = (0.5 * (solid_angle / area).max(1.).log2() - 0.35)
            .clamp(0., (self.levels.len() - 1) as f32);
        let uv = equirect_uv(dir);
        let sample = |i: usize| {
            let (w, h, pixels) = &self.levels[i];
            sample_equirect(pixels, *w, *h, uv)
        };
        let index = mip as usize;
        let a = sample(index);
        if mip.fract() < 0.001 {
            return a;
        }
        a.lerp(sample(index + 1), mip.fract())
    }
}

fn equirect_uv(dir: Vec3) -> (f32, f32) {
    let phi = dir.z.atan2(dir.x);
    let theta = dir.y.clamp(-1.0, 1.0).acos();
    let u = (phi / TAU + 0.5).rem_euclid(1.0);
    let v = (theta / PI).clamp(0.0, 1.0);
    (u, v)
}

fn sample_equirect(pixels: &[[f32; 4]], w: u32, h: u32, (u, v): (f32, f32)) -> Vec3 {
    let fx = (u * w as f32 - 0.5).rem_euclid(w as f32);
    let fy = (v * h as f32 - 0.5).clamp(0., (h - 1) as f32);
    let x0 = (fx.floor() as u32).min(w - 1);
    let y0 = (fy.floor() as u32).min(h - 1);
    let x1 = (x0 + 1) % w;
    let y1 = (y0 + 1).min(h - 1);
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();
    let get = |x: u32, y: u32| -> Vec3 {
        let p = pixels[y as usize * w as usize + x as usize];
        Vec3::new(p[0], p[1], p[2])
    };
    let a = get(x0, y0).lerp(get(x1, y0), tx);
    let b = get(x0, y1).lerp(get(x1, y1), tx);
    a.lerp(b, ty)
}

fn render_cube_mip(size: u32, sample: impl Fn(Vec3) -> Vec3) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 * size as usize * size as usize * 8);
    for face in 0..6 {
        for y in 0..size {
            let v = ((y as f32 + 0.5) / size as f32) * 2.0 - 1.0;
            for x in 0..size {
                let u = ((x as f32 + 0.5) / size as f32) * 2.0 - 1.0;
                let c = sample(cube_direction(face, u, v));
                for val in [c.x, c.y, c.z, 1.0] {
                    out.extend_from_slice(&f32_to_f16(val).to_le_bytes());
                }
            }
        }
    }
    out
}

fn tangent_basis(n: Vec3) -> (Vec3, Vec3) {
    let up = if n.y.abs() < 0.999 { Vec3::Y } else { Vec3::X };
    let right = up.cross(n).normalize();
    let forward = n.cross(right);
    (right, forward)
}

fn convolve_irradiance(panorama: &Panorama, normal: Vec3) -> Vec3 {
    let (right, up) = tangent_basis(normal);
    let mut sum = Vec3::ZERO;
    let mut count = 0.0_f32;
    let phi_steps = 16;
    let theta_steps = 8;
    for ip in 0..phi_steps {
        let phi = (ip as f32 + 0.5) * TAU / phi_steps as f32;
        let (sp, cp) = phi.sin_cos();
        for it in 0..theta_steps {
            let theta = (it as f32 + 0.5) * FRAC_PI_2 / theta_steps as f32;
            let (st, ct) = theta.sin_cos();
            let sample_dir = (right * (st * cp) + up * (st * sp) + normal * ct).normalize();
            let footprint = TAU * FRAC_PI_2 * st / (theta_steps * phi_steps) as f32;
            sum += panorama.sample(sample_dir, footprint) * ct * st;
            count += ct * st;
        }
    }
    sum / count.max(1.0)
}

fn radical_inverse_vdc(mut bits: u32) -> f32 {
    bits = bits.rotate_right(16);
    bits = ((bits & 0x5555_5555) << 1) | ((bits & 0xAAAA_AAAA) >> 1);
    bits = ((bits & 0x3333_3333) << 2) | ((bits & 0xCCCC_CCCC) >> 2);
    bits = ((bits & 0x0F0F_0F0F) << 4) | ((bits & 0xF0F0_F0F0) >> 4);
    bits = ((bits & 0x00FF_00FF) << 8) | ((bits & 0xFF00_FF00) >> 8);
    bits as f32 * 2.3283064e-10
}

/// GGX half-vector sampling with N = V. Generate the local light directions
/// once per mip instead of evaluating trigonometry per sample per cube pixel.
fn ggx_kernel(roughness: f32, samples: u32) -> Vec<(Vec3, f32)> {
    let alpha2 = roughness.powi(4);
    let mut kernel = Vec::with_capacity(samples as usize);
    for i in 0..samples {
        let (sp, cp) = (TAU * i as f32 / samples as f32).sin_cos();
        let y = radical_inverse_vdc(i);
        let nh2 = (1. - y) / (1. + (alpha2 - 1.) * y);
        let nl = 2. * nh2 - 1.;
        if nl <= 0. {
            continue;
        }
        let r = (1. - nl * nl).max(0.).sqrt();
        // In the split-sum approximation the reflected density is D(h)/4.
        let denom = 1. + nh2 * (alpha2 - 1.);
        let solid_angle = 4. * PI * denom * denom / (samples as f32 * alpha2);
        kernel.push((Vec3::new(cp * r, sp * r, nl), solid_angle));
    }
    kernel
}

fn prefilter_ggx(panorama: &Panorama, normal: Vec3, kernel: &[(Vec3, f32)]) -> Vec3 {
    let (right, up) = tangent_basis(normal);
    let mut color = Vec3::ZERO;
    let mut total = 0.;
    for &(local, footprint) in kernel {
        let dir = local.x * right + local.y * up + local.z * normal;
        color += panorama.sample(dir, footprint) * local.z;
        total += local.z;
    }
    color / total.max(1.0e-6)
}

/// Convert a padded octahedral texel to a unit vector. The outer row/column
/// copies its mirrored neighbour across the fold, including at all corners.
fn octahedral_direction(mut x: i32, mut y: i32, side: i32) -> Vec3 {
    if x < 0 || x >= side {
        x = x.clamp(0, side - 1);
        y = side - 1 - y;
    }
    if y < 0 || y >= side {
        y = y.clamp(0, side - 1);
        x = side - 1 - x;
    }
    let u = (2 * x + 1) as f32 / side as f32 - 1.;
    let v = (2 * y + 1) as f32 / side as f32 - 1.;
    let z = 1. - u.abs() - v.abs();
    Vec3::new(u + u.signum() * z.min(0.), v + v.signum() * z.min(0.), z).normalize()
}

/// FLXRCP01/02 store linear RGB16F panoramas, in the same orientation as the
/// skybox. Reuse the global IBL filter so roughness has one meaning throughout
/// the renderer. No extra per-probe textures or samplers are required.
pub fn cook_local_reflections(bytes: &[u8]) -> Result<ReflectionAtlas> {
    let mut src = Reader::new(bytes);
    let magic = src.bytes(8)?;
    let dual = magic == b"FLXRCP02";
    ensure(dual || magic == b"FLXRCP01", "invalid reflection capture signature")?;
    let layout = ReflectionAtlas::layout(src.u32()?, src.u32()?)?;
    let [count, size, stride, max_mip] = layout;
    let width = src.u32()?;
    ensure(
        (32..=1024).contains(&width) && width.is_power_of_two() && width >= size,
        "invalid reflection panorama width",
    )?;
    let descriptors = src.bytes(count as usize * ReflectionAtlas::DESCRIPTOR_BYTES)?;
    ReflectionAtlas::validate_descriptors(descriptors)?;
    let height = width / 2;
    let texels = (width * height) as usize;
    let maps = if dual { count * 2 } else { count };
    ensure(src.remaining() == maps as usize * texels * 6, "invalid reflection panorama length")?;
    let mut out = Writer(Vec::with_capacity(24 + descriptors.len() + (maps * stride * 16) as usize));
    out.bytes(if dual { ReflectionAtlas::DUAL_MAGIC } else { ReflectionAtlas::MAGIC });
    for value in layout {
        out.u32(value);
    }
    out.bytes(descriptors);
    for _ in 0..maps {
        let mut pixels = Vec::with_capacity(texels);
        for _ in 0..texels {
            let mut pixel = [1.; 4];
            for channel in &mut pixel[..3] {
                *channel = f16_to_f32(src.u16()?);
                ensure((0.0..=65504.0).contains(channel), "invalid reflection panorama sample")?;
            }
            pixels.push(pixel);
        }
        let panorama = Panorama::new(width, height, pixels);
        for mip in 0..=max_mip {
            let side = (size >> mip) as i32;
            let roughness = mip as f32 / max_mip as f32;
            let kernel = (mip != 0).then(|| ggx_kernel(roughness, (32 << mip).min(1024)));
            let footprint = 4. * PI / (side * side) as f32;
            for y in -1..=side {
                for x in -1..=side {
                    let dir = octahedral_direction(x, y, side);
                    let rgb = match kernel.as_ref() {
                        None => panorama.sample(dir, footprint),
                        Some(k) => prefilter_ggx(&panorama, dir, k),
                    };
                    for v in [rgb.x, rgb.y, rgb.z, 1.] {
                        out.u16(f32_to_f16(v.clamp(0., 65504.)));
                    }
                }
            }
        }
    }
    ReflectionAtlas::decode(&out.0)
}

/// Uniform disk for visible-normal GGX sampling. All LUT cells use the same
/// low-discrepancy sequence so bilinear filtering is continuous at grazing angles.
fn brdf_disk() -> Vec<[f32; 2]> {
    let count = 256;
    (0..count)
        .map(|i| {
            let r = ((i as f32 + 0.5) / count as f32).sqrt();
            let (sp, cp) = (TAU * radical_inverse_vdc(i)).sin_cos();
            [r * cp, r * sp]
        })
        .collect()
}

/// Split-sum scale and bias using the same height-correlated Smith term as
/// direct_weighted. Stretch the eye, sample visible normals on the projected
/// disk, then unstretch. The remaining weight G2/G1 is bounded by one.
fn integrate_brdf(nv: f32, roughness: f32, disk: &[[f32; 2]]) -> [f32; 2] {
    let v = Vec3::new((1. - nv * nv).max(0.).sqrt(), 0., nv);
    let alpha = roughness.max(0.045).powi(2);
    let visibility = |c: f32| (c * c * (1. - alpha * alpha) + alpha * alpha).sqrt();
    let gv = visibility(nv);
    let vh = Vec3::new(alpha * v.x, 0., nv) / gv;
    let s = 0.5 * (1. + vh.z);
    let mut a = 0.;
    let mut b = 0.;
    for &[dx, dy] in disk {
        let y = (1. - s) * (1. - dx * dx).max(0.).sqrt() + s * dy;
        let z = (1. - dx * dx - y * y).max(0.).sqrt();
        let h = Vec3::new(
            alpha * (vh.x * z - vh.z * y),
            alpha * dx,
            (vh.z * z + vh.x * y).max(0.),
        )
        .normalize();
        let vh_dot = v.dot(h).clamp(0., 1.);
        let nl = 2. * vh_dot * h.z - nv;
        if nl > 0. {
            let weight = nl * (nv + gv) / (nl * gv + nv * visibility(nl));
            let fc = (1. - vh_dot).powi(5);
            a += (1. - fc) * weight;
            b += fc * weight;
        }
    }
    [a / disk.len() as f32, b / disk.len() as f32]
}

fn integrate_brdf_lut(size: u32) -> Vec<u8> {
    let disk = brdf_disk();
    let mut out = Vec::with_capacity(size as usize * size as usize * 8);
    for y in 0..size {
        let roughness = (y as f32 + 0.5) / size as f32;
        for x in 0..size {
            let nv = (x as f32 + 0.5) / size as f32;
            let [scale, bias] = integrate_brdf(nv, roughness, &disk);
            for val in [scale, bias, 0.0, 1.0] {
                out.extend_from_slice(&f32_to_f16(val).to_le_bytes());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_reflection_gutters_mirror_across_all_octahedral_edges() {
        for side in [4, 16, 256] {
            let n = side - 1;
            for i in 0..side {
                let dir = |x, y| octahedral_direction(x, y, side);
                assert_eq!(dir(-1, i), dir(0, n - i));
                assert_eq!(dir(side, i), dir(n, n - i));
                assert_eq!(dir(i, -1), dir(n - i, 0));
                assert_eq!(dir(i, side), dir(n - i, n));
                assert_eq!(dir(-1, -1), dir(n, n));
                assert_eq!(dir(side, -1), dir(0, n));
            }
        }
    }

    #[test]
    fn baked_lighting_ggx_filters_both_states_independently() {
        let mut src = Writer::default();
        src.bytes(b"FLXRCP02");
        for field in [1, 16, 32] {
            src.u32(field);
        }
        for v in [0., 0., 0., 1., -1., -1., -1., 0.25, 1., 1., 1., 1.] {
            src.f32(v);
        }
        for red in [4., 0.25] {
            for _ in 0..32 * 16 {
                src.u16(f32_to_f16(red));
                src.u32(0);
            }
        }
        let atlas = cook_local_reflections(&src.0).unwrap();
        let pixels = &atlas.gpu_bytes()[16 + 48..];
        assert_eq!(pixels.len(), 2 * 230 * 16);
        for (state, expected) in pixels.chunks_exact(230 * 16).zip([4., 0.25]) {
            for pixel in state.chunks_exact(8) {
                let red = f16_to_f32(u16::from_le_bytes([pixel[0], pixel[1]]));
                assert!((red - expected).abs() < 0.005);
            }
        }
        src.0[7] = b'1';
        assert!(cook_local_reflections(&src.0).is_err());
        src.0[7] = b'2';
        src.0.truncate(20 + 48 + 32 * 16 * 6);
        assert!(cook_local_reflections(&src.0).is_err());
    }

    #[test]
    fn local_reflection_prefilter_preserves_linear_hdr_and_rejects_malformed_captures() {
        let mut src = Writer::default();
        src.bytes(b"FLXRCP01");
        for field in [2, 16, 32] {
            src.u32(field);
        }
        for _ in 0..2 {
            for v in [0., 0., 0., 1., -1., -1., -1., 0.25, 1., 1., 1., 1.] {
                src.f32(v);
            }
        }
        for red in [4., 0.25] {
            for _ in 0..32 * 16 {
                for v in [red, 0.5, 1.] {
                    src.u16(f32_to_f16(v));
                }
            }
        }
        let atlas = cook_local_reflections(&src.0).unwrap();
        let pixels = &atlas.gpu_bytes()[16 + 2 * 48..];
        for (probe, expected) in pixels.chunks_exact(pixels.len() / 2).zip([4., 0.25]) {
            for pixel in probe.chunks_exact(8) {
                let r = f16_to_f32(u16::from_le_bytes([pixel[0], pixel[1]]));
                assert!((r - expected).abs() < 0.005);
            }
        }
        for offset in [0, 8, 12, 16, 20, 116] {
            let mut bad = src.0.clone();
            bad[offset..offset + 4].fill(0xff);
            assert!(cook_local_reflections(&bad).is_err());
        }
        assert!(cook_local_reflections(&src.0[..src.0.len() - 2]).is_err());
    }

    #[test]
    fn white_furnace_and_smooth_mirror() {
        let disk = brdf_disk();
        for nv in [0.001, 0.01, 0.2, 0.5, 0.8, 1.] {
            for r in [0., 0.17, 0.25, 0.5, 0.75, 1.] {
                let [a, b] = integrate_brdf(nv, r, &disk);
                assert!(a >= 0. && b >= 0. && a + b <= 1.00001);
                if r == 0. && nv >= 0.5 {
                    assert!((a + b - 1.).abs() < 0.002);
                    assert!((b - (1. - nv).powi(5)).abs() < 0.001);
                }
            }
        }
        let [a, b] = integrate_brdf(1., 1., &disk);
        // N=V and alpha=1 integrate to 1-ln(2).
        assert!((a + b - (1. - 2f32.ln())).abs() < 0.003);
    }

    #[test]
    fn filtering_and_diffuse_convolution_preserve_uniform_radiance() {
        let rgb = Vec3::new(2., 0.125, 3.);
        let panorama = Panorama::new(30, 15, vec![rgb.extend(1.).to_array(); 450]);
        for n in [Vec3::Y, Vec3::NEG_Y, Vec3::ONE.normalize(), Vec3::X] {
            assert!(convolve_irradiance(&panorama, n).abs_diff_eq(rgb, 0.00001));
            for r in [0.125, 0.3, 0.67, 1.] {
                let kernel = ggx_kernel(r, 128);
                assert!(prefilter_ggx(&panorama, n, &kernel).abs_diff_eq(rgb, 0.00001));
            }
        }
    }
}
