//! Shared view preparation layer: per-frame scene collection (`FrameQueue`), Pass-level `@group(0)`
//! uniform & planar resource assembly (`ViewPassResources`), and early two-stage culling +
//! SRP-Batcher 2.0 `FrameRendererLists` compilation.

pub(crate) mod queue;
pub mod setup;
pub mod view_pass;

pub(crate) use queue::FrameQueue;
pub use setup::FrameRendererLists;
pub use view_pass::{ForwardIblResources, PlanarCaptureResources, ViewPassResources};

use crate::foundation::math::{Mat4, Vec3};
use crate::render::features::PackedPunctual;
use crate::render::resource::SharedGpuMesh;

/// Resolve geometry once for all cameras of one PBR pass. Custom vertex shaders
/// may displace even fully transparent meshes beyond their imported bounds.
#[derive(Clone)]
pub(crate) struct PreparedMesh {
    pub mesh: SharedGpuMesh,
    /// A conservative local and world bound exists for this exact vertex stream.
    pub cullable: bool,
    pub standard_vertices: bool,
    pub skin_history_reset: bool,
    pub world_center: Vec3,
    pub world_extent: Vec3,
}

pub(crate) fn world_bounds(model: Mat4, min: [f32; 3], max: [f32; 3]) -> (Vec3, Vec3) {
    let lo = Vec3::from_array(min);
    let hi = Vec3::from_array(max);
    let center = model.transform_point3((lo + hi) * 0.5);
    let half = (hi - lo) * 0.5;
    let extent = model.x_axis.truncate().abs() * half.x
        + model.y_axis.truncate().abs() * half.y
        + model.z_axis.truncate().abs() * half.z;
    (center, extent)
}

impl PreparedMesh {
    pub(crate) fn new(
        mesh: SharedGpuMesh,
        model: Mat4,
        cached_bounds: Option<(Vec3, Vec3)>,
        cullable: bool,
        standard_vertices: bool,
    ) -> Self {
        let (world_center, world_extent) =
            cached_bounds.unwrap_or_else(|| world_bounds(model, mesh.aabb_min, mesh.aabb_max));
        Self {
            mesh,
            cullable,
            standard_vertices,
            skin_history_reset: false,
            world_center,
            world_extent,
        }
    }
}

// Each view (including mirrors and lenses) shades the same world-space geometry.
// Only reject lights which would fail *every* fragment's distance or facing test.
// Keep the mask zero for custom vertex deformation or uncertain bounds.
pub(crate) fn excluded_lights(center: Vec3, extent: Vec3, lights: &[PackedPunctual]) -> u32 {
    if !center.is_finite() || !extent.is_finite() || extent.min_element() < 0. {
        return 0;
    }
    let padding = 0.0001 + 16. * f32::EPSILON * (center.abs() + extent).max_element();
    let padded = extent + Vec3::splat(padding);
    let mut mask = 0;
    for (i, light) in lights.iter().enumerate() {
        let [x, y, z, kind] = light.pos_kind;
        let [dx, dy, dz, range] = light.dir_range;
        let delta = Vec3::new(x, y, z) - center;
        let closest = (delta.abs() - padded).max(Vec3::ZERO);
        let direction = Vec3::new(dx, dy, dz);
        let range = range.max(0.001);
        if closest.length_squared() > range * range
            || (kind > 2.5 && delta.dot(direction) > padded.dot(direction.abs()))
        {
            mask |= 1 << i;
        }
    }
    mask
}

#[cfg(test)]
mod bounds_tests {
    use super::*;
    use crate::foundation::math::Quat;

    #[test]
    fn light_mask_is_conservative_across_both_uniform_halves() {
        let mut lights: [PackedPunctual; 32] = std::array::from_fn(|_| PackedPunctual {
            pos_kind: [2., 0., 0., 1.],
            dir_range: [1., 0., 0., 1.],
            color_intensity: [1.; 4],
            cone_params: [0.; 4],
            area: [0.; 4],
        });
        // Tangent spheres stay eligible, even if the light points away.
        lights[0].pos_kind[0] = 2.005;
        lights[15].pos_kind = [1.5, 0., 0., 3.]; // Entire box behind the emitter
        lights[16].pos_kind = [-1.5, 0., 0., 3.];
        lights[17].pos_kind = [0.5, 0., 0., 3.]; // Plane crosses the box
        lights[31].pos_kind = [1.8, 1.8, 0., 2.];
        let mask = excluded_lights(Vec3::ZERO, Vec3::ONE, &lights);
        assert_eq!(mask, (1 << 31) | (1 << 15) | 1);
        assert_eq!(excluded_lights(Vec3::NAN, Vec3::ONE, &lights), 0);
        assert_eq!(excluded_lights(Vec3::ZERO, Vec3::ONE, &[]), 0);
    }

    #[test]
    fn shared_bounds_enclose_rotated_and_mirrored_instances() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(-0.7, 3., 0.1),
            Quat::from_rotation_y(0.2) * Quat::from_rotation_z(-0.9),
            Vec3::new(3., -2., 1.),
        );
        let (center, half) = world_bounds(model, [-2., -1., 0.], [3., 1., 2.]);
        for x in [-2., 3.] {
            for y in [-1., 1.] {
                for z in [0., 2.] {
                    let p = model.transform_point3(Vec3::new(x, y, z));
                    assert!((p - center).abs().cmple(half + Vec3::splat(1e-5)).all());
                }
            }
        }
    }
}
