use crate::compress::f32_to_f16;
use crate::import_texture::{decode_hdr_rgba32f, encode_hdr_rgba32f};
use crate::meta::HdriMeta;
use falx_runtime::{
    fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, FilterMode, IblAsset, SamplerConfig,
        TextureAsset, TextureMip, WrapMode,
    },
    foundation::Result,
};
use glam::Vec3;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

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
    let sky_data = render_cube_mip(sky_size, |dir| sample_equirect(&pixels, w, h, dir));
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

    let irr_size = meta.irradiance_size.clamp(8, 64);
    let irr_data = render_cube_mip(irr_size, |normal| {
        convolve_irradiance(&pixels, w, h, normal)
    });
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
    let mip_levels = 5_u32.min(pre_size.trailing_zeros() + 1).max(1);
    let mut pre_mips = Vec::with_capacity(mip_levels as usize);
    for mip in 0..mip_levels {
        let s = (pre_size >> mip).max(1);
        let roughness = if mip_levels > 1 {
            mip as f32 / (mip_levels - 1) as f32
        } else {
            0.0
        };
        let data = render_cube_mip(s, |dir| prefilter_ggx(&pixels, w, h, dir, roughness));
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

fn sample_equirect(pixels: &[[f32; 4]], w: u32, h: u32, dir: Vec3) -> Vec3 {
    let phi = dir.z.atan2(dir.x);
    let theta = dir.y.clamp(-1.0, 1.0).acos();
    let u = (phi / TAU + 0.5).rem_euclid(1.0);
    let v = (theta / PI).clamp(0.0, 1.0);
    let fx = u * (w - 1) as f32;
    let fy = v * (h - 1) as f32;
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

fn convolve_irradiance(pixels: &[[f32; 4]], w: u32, h: u32, normal: Vec3) -> Vec3 {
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
            sum += sample_equirect(pixels, w, h, sample_dir) * ct * st;
            count += 1.0;
        }
    }
    PI * sum / count.max(1.0)
}

fn radical_inverse_vdc(mut bits: u32) -> f32 {
    bits = bits.rotate_right(16);
    bits = ((bits & 0x5555_5555) << 1) | ((bits & 0xAAAA_AAAA) >> 1);
    bits = ((bits & 0x3333_3333) << 2) | ((bits & 0xCCCC_CCCC) >> 2);
    bits = ((bits & 0x0F0F_0F0F) << 4) | ((bits & 0xF0F0_F0F0) >> 4);
    bits = ((bits & 0x00FF_00FF) << 8) | ((bits & 0xFF00_FF00) >> 8);
    bits as f32 * 2.3283064e-10
}

fn importance_sample_ggx(xi_x: f32, xi_y: f32, n: Vec3, roughness: f32) -> Vec3 {
    let a = roughness * roughness;
    let phi = TAU * xi_x;
    let cos_theta = ((1.0 - xi_y) / (1.0 + (a * a - 1.0) * xi_y))
        .clamp(0.0, 1.0)
        .sqrt();
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    let (right, up) = tangent_basis(n);
    (right * (phi.cos() * sin_theta) + up * (phi.sin() * sin_theta) + n * cos_theta).normalize()
}

fn prefilter_ggx(pixels: &[[f32; 4]], w: u32, h: u32, r_dir: Vec3, roughness: f32) -> Vec3 {
    if roughness < 0.01 {
        return sample_equirect(pixels, w, h, r_dir);
    }
    let samples = 32_u32;
    let mut color = Vec3::ZERO;
    let mut total_weight = 0.0_f32;
    for i in 0..samples {
        let xi_x = i as f32 / samples as f32;
        let xi_y = radical_inverse_vdc(i);
        let h_vec = importance_sample_ggx(xi_x, xi_y, r_dir, roughness);
        let l = (2.0 * r_dir.dot(h_vec) * h_vec - r_dir).normalize();
        let ndotl = r_dir.dot(l).max(0.0);
        if ndotl > 0.0 {
            color += sample_equirect(pixels, w, h, l) * ndotl;
            total_weight += ndotl;
        }
    }
    if total_weight > 0.0 {
        color / total_weight
    } else {
        sample_equirect(pixels, w, h, r_dir)
    }
}

fn geometry_schlick_ggx_ibl(ndotv: f32, roughness: f32) -> f32 {
    let k = (roughness * roughness) * 0.5;
    ndotv / (ndotv * (1.0 - k) + k).max(1e-5)
}

fn integrate_brdf_lut(size: u32) -> Vec<u8> {
    let samples = 32_u32;
    let mut out = Vec::with_capacity(size as usize * size as usize * 8);
    for y in 0..size {
        let roughness = ((y as f32 + 0.5) / size as f32).max(0.02);
        for x in 0..size {
            let ndotv = ((x as f32 + 0.5) / size as f32).max(0.02);
            let v = Vec3::new((1.0 - ndotv * ndotv).max(0.0).sqrt(), 0.0, ndotv);
            let n = Vec3::Z;
            let mut a = 0.0_f32;
            let mut b = 0.0_f32;
            for i in 0..samples {
                let xi_x = i as f32 / samples as f32;
                let xi_y = radical_inverse_vdc(i);
                let h = importance_sample_ggx(xi_x, xi_y, n, roughness);
                let l = (2.0 * v.dot(h) * h - v).normalize();
                let ndotl = l.z.max(0.0);
                let ndoth = h.z.max(0.0);
                let vdoth = v.dot(h).max(0.0);
                if ndotl > 0.0 {
                    let g = geometry_schlick_ggx_ibl(ndotv, roughness)
                        * geometry_schlick_ggx_ibl(ndotl, roughness);
                    let g_vis = (g * vdoth) / (ndoth * ndotv).max(1e-5);
                    let fc = (1.0 - vdoth).powi(5);
                    a += (1.0 - fc) * g_vis;
                    b += fc * g_vis;
                }
            }
            let scale = a / samples as f32;
            let bias = b / samples as f32;
            for val in [scale, bias, 0.0, 1.0] {
                out.extend_from_slice(&f32_to_f16(val).to_le_bytes());
            }
        }
    }
    out
}
