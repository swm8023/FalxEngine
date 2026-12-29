//! Projective image formation through a symmetric thin lens. The aperture
//! uses a cropped scene render, so objects hidden from the main camera can
//! become visible through the glass. The fragment stage adds dispersion.
use crate::fileloader::cooked::{AlphaMode, Transmission};
use crate::foundation::math::{Mat4, Vec3, Vec4};
use crate::render::shader::PipelineKey;
use crate::rhi::gfx;

// Object.flags_bits in scene_common.wesl. Coverage and refraction are independent:
// a surviving MASK fragment covers the whole pixel, even in a planar capture.
const FULL_COVERAGE: u32 = 1 << 3;
const BLEND_BACKGROUND: u32 = 1 << 4;
const LAYERED_SNAPSHOT: u32 = 1 << 5;

pub(crate) enum GlassSource {
    /// A cropped lens image or an opaque snapshot with no other transparent draw.
    Direct,
    /// Earlier back-to-front draws may have changed the destination since the copy.
    LayeredSnapshot,
    /// Captures and previews cannot recursively refract their own attachment.
    DestinationOnly,
}

/// Apply only after resolving the authored shader variant, keeping its alpha clip.
/// The transparent pass tests the opaque depth but cannot write or reuse it.
pub(crate) fn configure_glass(key: &mut PipelineKey, alpha: AlphaMode, source: GlassSource) -> u32 {
    key.depth_write = false;
    let coverage = if matches!(alpha, AlphaMode::Opaque | AlphaMode::Mask) {
        FULL_COVERAGE
    } else {
        0
    };
    let composite = match source {
        GlassSource::DestinationOnly => BLEND_BACKGROUND,
        GlassSource::LayeredSnapshot
            if matches!(key.blend, gfx::Blend::Replace | gfx::Blend::Alpha) =>
        {
            LAYERED_SNAPSHOT
        }
        _ => return coverage,
    };
    // Keep reflected/emissive radiance independent of the transmitted fraction.
    key.blend = gfx::Blend::Premultiply;
    coverage | composite
}

#[derive(Clone)]
pub struct Lens {
    pub object_index: u32,
    pub slot: (u64, usize),
    pub model: Mat4,
    pub axis: Vec3,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub glass: Transmission,
}

pub struct Conjugate {
    pub center: Vec3,
    pub plane: Vec4,
    pub focal_length: f32,
    pub eye: Vec3,
    pub forward: Vec3,
    pub power: f32,
    pub near_field: Mat4,
    pub far_field: Option<Mat4>,
}

impl Lens {
    pub fn local_plane(&self) -> Vec4 {
        Vec3::Z.extend(-0.5 * (self.min[2] + self.max[2]))
    }

    pub fn projection(&self, vp: Mat4, viewer: Vec3, far: f32) -> Option<Conjugate> {
        if !crate::render::sync::invertible(glam::Mat3::from_mat4(self.model)) {
            return None;
        }
        let axis = self.axis.try_normalize()?;
        let center = self
            .model
            .transform_point3((Vec3::from_array(self.min) + Vec3::from_array(self.max)) * 0.5);
        let delta = center - viewer;
        let forward = delta.try_normalize()?;
        let axial = delta.dot(axis);
        let distance = axial.abs();
        let axis = axis * axial.signum();
        if distance <= 0.5 * self.glass.thickness + 1e-5 {
            return None;
        }
        let radius = self.glass.lens_radius;
        let n = self.glass.ior;
        let diopters = (n - 1.) * (2. - (n - 1.) * self.glass.thickness / (n * radius)) / radius;
        if !diopters.is_finite() || diopters < 1e-6 {
            return None;
        }
        let plane = axis.extend(-center.dot(axis));
        let power = 1. / distance - diopters;
        let real = power < 0.;
        let v = center.extend(1.) * diopters;
        let bend =
            Mat4::IDENTITY - Mat4::from_cols(v * plane.x, v * plane.y, v * plane.z, v * plane.w);
        let mut rows = (vp * bend).transpose();
        let depth = (vp * center.extend(1.)).w.abs().max(0.001);
        let eye =
            center - delta * (if real { -1. } else { 1. }) / (distance * power.abs()).max(1e-5);

        let far_field = if real && -power * far > 1. {
            let mut other = rows * -1.;
            other.z_axis = other.w_axis * 0.875 - Vec4::W * (depth * 0.001);
            Some(other.transpose())
        } else {
            None
        };
        let z_scale = if real {
            0.0001 / far.max(1.)
        } else {
            0.1 * (power + 1. / far.max(1.))
        };
        rows.z_axis = plane * (depth * z_scale);
        let near_field = rows.transpose();
        if !near_field.is_finite() || !eye.is_finite() {
            return None;
        }
        Some(Conjugate {
            center,
            plane,
            focal_length: 1. / diopters,
            eye,
            forward,
            power,
            near_field,
            far_field,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Lens {
        Lens {
            object_index: 0,
            slot: (1, 0),
            model: Mat4::from_translation(Vec3::new(0.1, 0., -2.)),
            axis: Vec3::Z,
            min: [-0.07, -0.07, -0.008],
            max: [0.07, 0.07, 0.008],
            glass: Transmission {
                amount: 1.,
                ior: 1.517,
                thickness: 0.016,
                attenuation_distance: 0.033,
                lens_radius: 0.648,
                dispersion: 0.008,
            },
        }
    }

    #[test]
    fn affine_lens_keeps_well_conditioned_small_apertures() {
        let mut lens = fixture();
        let pose = lens.model * Mat4::from_rotation_y(0.4);
        for sign in [1., -1.] {
            lens.model = pose * Mat4::from_scale(Vec3::new(1., 1., sign) * 0.0002);
            lens.axis = pose.transform_vector3(Vec3::Z) * (sign / 0.0002);
            let view = lens.projection(Mat4::IDENTITY, Vec3::ZERO, 100.).unwrap();
            assert!(
                view.plane
                    .truncate()
                    .abs_diff_eq(-pose.z_axis.truncate(), 1e-5)
            );
        }
        for x in [0., 1e-12, f32::INFINITY, f32::NAN] {
            lens.model = pose * Mat4::from_scale(Vec3::new(x, 1., 1.));
            assert!(lens.projection(Mat4::IDENTITY, Vec3::ZERO, 100.).is_none());
        }
    }

    #[test]
    fn both_conjugates_match_rays_on_the_aperture() {
        let lens = fixture();
        for distance in [0.38, 1.4] {
            let eye = Vec3::new(0.19, 0.06, -2. + distance);
            let vp = crate::foundation::CameraPose {
                eye: eye.to_array(),
                look_at: (eye - Vec3::Z).to_array(),
                fov_y: 0.85,
                near: 0.02,
                far: 100.,
            }
            .projection(2.)
            .view_projection();
            let c = lens.projection(vp, eye, 100.).unwrap();
            assert_eq!(c.far_field.is_some(), distance > c.focal_length);
            let offset = Vec3::new(0.026, 0.014, 0.);
            let aperture = c.center + offset;
            let uv = vp.project_point3(aperture).truncate();
            let ray = (aperture - eye) / distance - offset / c.focal_length;
            let mut previous = 0.;
            for u in [0.07, 0.39, 3., 6.] {
                let point = aperture + u * ray;
                let proj = if 1. + u * c.power > 0. {
                    c.near_field
                } else {
                    c.far_field.unwrap()
                };
                let pos = proj.project_point3(point);
                assert!(pos.truncate().abs_diff_eq(uv, 0.00001));
                assert!(pos.z > previous && pos.z < 1.);
                previous = pos.z;
            }
        }
    }

    #[test]
    fn optical_axis_faces_away_from_the_observer_on_either_side() {
        let lens = fixture();
        for z in [-1.4, -2.6] {
            let eye = Vec3::new(0.1, 0., z);
            let c = lens.projection(Mat4::IDENTITY, eye, 50.).unwrap();
            assert!(c.plane.dot(eye.extend(1.)) < 0.);
            assert!(c.plane.dot(c.center.extend(1.)).abs() < 1e-5);
        }
        assert!(
            lens.projection(Mat4::IDENTITY, Vec3::new(0.1, 0., -2.), 50.)
                .is_none()
        );
    }
}
