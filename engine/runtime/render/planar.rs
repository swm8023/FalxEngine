//! Projective views for mirrors and lenses. Render visible apertures once in
//! linear radiance. Captured draws never sample a capture recursively.
use super::super::PbrDrawItem;
use super::{DEPTH, PbrPass, SCENE_COLOR, gfx, gpu, optics};
use crate::foundation::{
    Result,
    math::{Mat4, Vec2, Vec3, Vec4},
};
use std::collections::HashMap;

pub(super) struct Target {
    size: [u32; 2],
    _color: gfx::Texture,
    _depth: gfx::Texture,
    color: gfx::TextureView,
    depth: gfx::TextureView,
}

impl Target {
    fn new(device: &dyn gpu::Device, size: [u32; 2]) -> Result<Self> {
        let create = |format, usage| {
            device.texture(gpu::TextureDesc {
                size: [size[0], size[1], 1],
                dimension: gfx::Dimension::D2,
                format,
                usage: gpu::TextureUsage::RENDER_ATTACHMENT | usage,
                mip_levels: 1,
                samples: 1,
            })
        };
        let color = create(SCENE_COLOR, gpu::TextureUsage::SAMPLED)?;
        let depth = create(DEPTH, gpu::TextureUsage::RENDER_ATTACHMENT)?;
        Ok(Self {
            size,
            color: device.view(&color)?,
            depth: device.view_as(
                &depth,
                gpu::ViewDesc {
                    aspect: gpu::TextureAspect::Depth,
                    ..Default::default()
                },
            )?,
            _color: color,
            _depth: depth,
        })
    }
}

#[derive(Clone)]
pub(super) struct View {
    pub plane: Vec4,
    pub transform: Vec4,
    pub eye: Vec3,
    pub forward: Vec3,
    pub receiver: Vec4,
    pub capture: Vec4,
    far_field: Option<Mat4>,
    pub excluded: Option<(u64, usize)>,
    pub view_proj: Mat4,
    pub color: gfx::TextureView,
    pub depth: gfx::TextureView,
}

impl View {
    pub fn diverging(&self) -> Option<Self> {
        let mut far = self.clone();
        far.view_proj = far.far_field.take()?;
        far.capture.y = 1.;
        Some(far)
    }
    pub fn visible(&self, pass: &PbrPass, object: &PbrDrawItem) -> bool {
        let Some((_, mesh)) = pass.assets.get_mesh(object.mesh) else {
            return true;
        };
        let lo = Vec3::from_array(mesh.aabb_min);
        let hi = Vec3::from_array(mesh.aabb_max);
        let center = ((lo + hi) * 0.5).extend(1.);
        let extent = (hi - lo) * 0.5;
        let outside = |n: Vec4| n.dot(center) + n.truncate().abs().dot(extent) < -0.0001;
        if outside(object.model.transpose() * self.plane) {
            return false;
        }
        let clip = (self.view_proj * object.model).transpose();
        // WebGPU clip depth is [0, w].
        let [x, y, z, w] = [clip.x_axis, clip.y_axis, clip.z_axis, clip.w_axis];
        ![w + x, w - x, w + y, w - y, z, w - z]
            .into_iter()
            .any(outside)
    }
}

#[derive(Default)]
pub(super) struct Captures {
    pub views: Vec<View>,
    pub surfaces: HashMap<u64, usize>,
    pub lenses: HashMap<(u64, usize), usize>,
}

#[derive(Clone, Copy)]
pub(super) enum Camera<'a> {
    Primary(&'a Captures),
    Capture(&'a View),
}

fn to_world(model: Mat4, local: Vec4) -> Option<Vec4> {
    // Unlike a transformed normal, a plane must include the translation.
    let p = model.inverse().transpose() * local;
    let p = p / p.truncate().length();
    p.is_finite().then_some(p)
}

fn reflection(p: Vec4) -> Mat4 {
    let v = p.truncate().extend(0.) * 2.;
    Mat4::IDENTITY - Mat4::from_cols(v * p.x, v * p.y, v * p.z, v * p.w)
}

/// Project the box/plane section instead of the whole object: the bulky
/// cabinets under a desk should not expand the reflected view to full screen.
fn footprint(local: Vec4, mvp: Mat4, lo: [f32; 3], hi: [f32; 3]) -> Option<(Vec2, Vec2)> {
    let corners: [Vec4; 8] = std::array::from_fn(|i| {
        Vec4::new(
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
            1.,
        )
    });
    let mut points = Vec::with_capacity(12);
    for (i, &a) in corners.iter().enumerate() {
        for axis in [1, 2, 4] {
            if i & axis != 0 {
                continue;
            }
            let b = corners[i | axis];
            let da = local.dot(a);
            let db = local.dot(b);
            if (da - db).abs() > 1e-8 && da.min(db) <= 0.002 && da.max(db) >= -0.002 {
                points.push(mvp * a.lerp(b, (da / (da - db)).clamp(0., 1.)));
            } else if da.abs().max(db.abs()) < 0.002 {
                // A perfectly flat mesh has a zero extent along its normal.
                points.extend([mvp * a, mvp * b]);
            }
        }
    }
    let mut min = Vec2::ONE;
    let mut max = Vec2::ZERO;
    let mut extend = |c: Vec4| {
        let uv = Vec2::new(c.x, c.y) * (0.5 / c.w.max(1e-6)) + Vec2::splat(0.5);
        min = min.min(uv);
        max = max.max(uv);
    };
    for &a in &points {
        if a.z < 0. {
            continue;
        }
        extend(a);
        for &b in &points {
            // Include the near-plane intersections for floors under the eye.
            if b.z < 0. {
                extend(a.lerp(b, a.z / (a.z - b.z)));
            }
        }
    }
    min = min.max(Vec2::ZERO);
    max = max.min(Vec2::ONE);
    min.cmplt(max).all().then_some((min, max))
}

// Flip clip Y to restore winding after reflection. The equivalent lookup
// on the receiver is uv = (ndc.xy*.5+.5) * transform.xy + transform.zw.
fn crop(t: Vec4) -> Mat4 {
    Mat4::from_cols(
        Vec4::X * t.x,
        -Vec4::Y * t.y,
        Vec4::Z,
        Vec4::new(t.x + t.z * 2. - 1., 1. - t.y - t.w * 2., 0., 1.),
    )
}

pub(super) fn prepare(
    device: &dyn gpu::Device,
    pass: &PbrPass,
    vp: Mat4,
    size: [u32; 2],
    lenses: &[optics::Lens],
    targets: &mut Vec<Target>,
) -> Result<Captures> {
    let mut result = Captures::default();
    let eye = Vec3::from_array(pass.camera.eye).extend(1.);
    let mut regions: Vec<(Vec4, Vec2, Vec2)> = Vec::new();
    for obj in &pass.objects {
        let Some(local) = obj.reflection_plane.map(Vec4::from_array) else {
            continue;
        };
        let Some(plane) = to_world(obj.model, local) else {
            continue;
        };
        if plane.dot(eye) <= 0.001 {
            continue;
        }
        let Some((_, mesh)) = pass.assets.get_mesh(obj.mesh) else {
            continue;
        };
        let Some((min, max)) = footprint(local, vp * obj.model, mesh.aabb_min, mesh.aabb_max)
        else {
            continue;
        };
        let index = if let Some(i) = regions.iter().position(|r| r.0.abs_diff_eq(plane, 0.0001)) {
            regions[i].1 = regions[i].1.min(min);
            regions[i].2 = regions[i].2.max(max);
            i
        } else {
            regions.push((plane, min, max));
            regions.len() - 1
        };
        result.surfaces.insert(obj.object_key, index);
    }
    let pixels = Vec2::new(size[0] as f32, size[1] as f32);
    let forward = (Vec3::from_array(pass.camera.look_at) - eye.truncate()).normalize_or_zero();
    let mut viewport = |i: usize,
                        min: Vec2,
                        max: Vec2,
                        guard: Vec2|
     -> Result<(Vec4, gfx::TextureView, gfx::TextureView)> {
        // Room for bump offsets and glossy footprints beyond the viewport.
        // Align to tiles so small movements reuse both allocation and texel grid.
        let start = ((min * pixels - guard) / 64.).floor() * 64.;
        let end = ((max * pixels + guard) / 64.).ceil() * 64.;
        let span = end - start;
        let resolution = [size[0].min(span.x as u32), size[1].min(span.y as u32)];
        if i == targets.len() {
            targets.push(Target::new(device, resolution)?);
        } else if targets[i].size != resolution {
            targets[i] = Target::new(device, resolution)?;
        }
        let scale = pixels / span;
        let shift = -start / span;
        let transform = Vec4::new(scale.x, scale.y, shift.x, shift.y);
        Ok((
            transform,
            targets[i].color.clone(),
            targets[i].depth.clone(),
        ))
    };
    for (i, (plane, min, max)) in regions.into_iter().enumerate() {
        let (transform, color, depth) = viewport(i, min, max, Vec2::splat(0.14 * pixels.y))?;
        let reflected = reflection(plane);
        result.views.push(View {
            plane,
            transform,
            eye: reflected.transform_point3(eye.truncate()),
            forward: reflected.transform_vector3(forward),
            capture: Vec4::new(-1., 1., 0., 0.),
            receiver: plane,
            excluded: None,
            far_field: None,
            view_proj: crop(transform) * vp * reflected,
            color,
            depth,
        });
    }
    for lens in lenses {
        let Some((min, max)) = footprint(lens.local_plane(), vp * lens.model, lens.min, lens.max)
        else {
            continue;
        };
        let Some(image) = lens.projection(vp, eye.truncate(), pass.camera.far) else {
            continue;
        };
        let index = result.views.len();
        result.lenses.insert(lens.slot, index);
        let guard = (max - min) * pixels * 0.075 + Vec2::splat(4.);
        let (transform, color, depth) = viewport(index, min, max, guard)?;
        // A lens keeps winding on both sides of the focus. Undo the
        // mirror convention's extra vertical flip.
        let upright = Mat4::from_scale(Vec3::new(1., -1., 1.)) * crop(transform);
        result.views.push(View {
            plane: image.plane,
            transform,
            eye: image.eye,
            forward: image.forward,
            capture: Vec4::new(
                -1.,
                if image.power < 0. { -1. } else { 1. },
                image.power,
                1.,
            ),
            receiver: image.center.extend(image.focal_length),
            excluded: Some(lens.slot),
            view_proj: upright * image.near_field,
            far_field: image.far_field.map(|far| upright * far),
            color,
            depth,
        });
    }
    targets.truncate(result.views.len());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::math::Quat;

    #[test]
    fn local_plane_follows_translated_rotated_scaled_receiver() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(2., 0.25, 3.),
            Quat::from_rotation_z(0.7),
            Vec3::new(-8., 1., 5.),
        );
        let p = to_world(model, Vec4::new(0., 1., 0., -2.)).unwrap();
        let point = model * Vec4::new(2.5, 2., -1., 1.);
        assert!(p.dot(point).abs() < 1e-5);
        let mirror = reflection(p);
        assert!((mirror * point).abs_diff_eq(point, 1e-5));
        let above = point + p.truncate().extend(0.);
        assert!((p.dot(mirror * above) + 1.).abs() < 1e-5);
        assert!((mirror * mirror).abs_diff_eq(Mat4::IDENTITY, 1e-5));
    }

    #[test]
    fn cropped_plane_lookup_preserves_clip_depth_and_winding() {
        let t = Vec4::new(1.35, 2.4, -0.02, -1.1);
        let point = Vec4::new(0.12, 0.24, 0.51, 1.);
        let plane = Vec4::new(0., 1., 0., -0.24);
        let view = crop(t) * reflection(plane);
        let c = view * point;
        assert!((c.x * 0.5 + 0.5 - ((point.x * 0.5 + 0.5) * t.x + t.z)).abs() < 1e-6);
        assert!((-c.y * 0.5 + 0.5 - ((point.y * 0.5 + 0.5) * t.y + t.w)).abs() < 1e-6);
        assert_eq!(c.z, point.z);
        assert!(view.determinant() > 0.);
    }

    #[test]
    fn footprint_clips_flat_mesh_and_rejects_offscreen_objects() {
        let plane = Vec4::new(0., 0., 1., -0.5);
        let lo = [-2., -0.5, 0.5];
        let hi = [0.5, 0.7, 0.5];
        let (a, b) = footprint(plane, Mat4::IDENTITY, lo, hi).unwrap();
        assert!(a.abs_diff_eq(Vec2::new(0., 0.25), 1e-6));
        assert!(b.abs_diff_eq(Vec2::new(0.75, 0.85), 1e-6));
        assert!(footprint(plane, Mat4::from_translation(Vec3::X * 4.), lo, hi).is_none());
    }
}
