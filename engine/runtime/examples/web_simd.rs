//! CPU-side workloads for the browser's scalar/SIMD comparison.

use falx_runtime::foundation::math::{CameraPose, Mat4, Transform, Vec3, Vec4, normalize};
use std::hint::black_box;

const CASE_COUNT: usize = 128;
const ASPECT: f32 = 16. / 9.;

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub extern "C" fn simd_enabled() -> u32 {
    u32::from(cfg!(target_feature = "simd128"))
}

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub extern "C" fn matrix_pipeline(iterations: u32, seed: u32) -> f64 {
    let cases: [(Mat4, Vec4); CASE_COUNT] = std::array::from_fn(|index| {
        let (model, _) = transform(seed, index).matrices();
        (model, point(seed, index).extend(1.))
    });
    let cases = black_box(&cases);
    let view_projection = camera(seed).projection(ASPECT).view_projection();

    let mut checksum = 0.;
    for index in 0..iterations as usize {
        let (model, point) = cases[index % CASE_COUNT];
        checksum += clip_checksum((view_projection * model) * point);
    }
    checksum
}

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub extern "C" fn render_preparation(iterations: u32, seed: u32) -> f64 {
    let cases: [(Transform, Vec3); CASE_COUNT] =
        std::array::from_fn(|index| (transform(seed, index), point(seed, index)));
    let cases = black_box(&cases);
    let projection = camera(seed).projection(ASPECT);
    let local_normal = Vec3::new(0.5, 0.75, 0.25);
    let light_direction = normalize(Vec3::new(-0.4, 0.8, 0.6));

    let mut checksum = 0.;
    for index in 0..iterations as usize {
        let (transform, point) = cases[index % CASE_COUNT];
        let (model, normal_to_world) = transform.matrices();
        let clip = projection.project(model.transform_point3(point));
        let normal = normalize(normal_to_world.transform_vector3(local_normal));
        checksum += clip_checksum(clip) + f64::from(normal.dot(light_direction));
    }
    checksum
}

fn sample(seed: u32, index: usize) -> f32 {
    let bits = seed
        .wrapping_add((index as u32).wrapping_mul(0x9e37_79b9))
        .wrapping_mul(0x85eb_ca6b);
    f32::from((bits >> 16) as u16) / 65_536.
}

fn transform(seed: u32, index: usize) -> Transform {
    let x = sample(seed, index * 3);
    let y = sample(seed, index * 3 + 1);
    let z = sample(seed, index * 3 + 2);
    let z_sign = if index.is_multiple_of(2) { 1. } else { -1. };
    Transform {
        translation: [(x - 0.5) * 8., 2. * y, (z - 0.5) * 6.],
        rotation: [2. * x, 2. * y, 2. * z],
        scale: [0.5 + x, 1. + y, (0.5 + z) * z_sign],
    }
}

fn point(seed: u32, index: usize) -> Vec3 {
    let seed = seed ^ 0x7fe6_7d3e;
    Vec3::new(
        sample(seed, index * 3) - 0.5,
        sample(seed, index * 3 + 1) - 0.5,
        sample(seed, index * 3 + 2) - 0.5,
    )
}

fn camera(seed: u32) -> CameraPose {
    let mut camera = CameraPose::default();
    camera.eye[0] += sample(seed, CASE_COUNT * 3) - 0.5;
    camera
}

fn clip_checksum(clip: Vec4) -> f64 {
    let [x, y, z, w] = clip.to_array();
    f64::from(w) + f64::from(z) * 0.25 + f64::from(x) * 0.125 + f64::from(y) * 0.0625
}
