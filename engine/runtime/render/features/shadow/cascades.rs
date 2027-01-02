//! Directional projections and receiver data for the shared per-view atlas.
use super::{Atlas, Caster, Layout, PackedLights, Page, PbrPass, Projection, look_at_rh};
use crate::foundation::math::{Mat4, Vec3};
use crate::render::features::orthographic_rh_zo;
use crate::render::graph::GpuUniform;

pub(super) const MAX_CASCADES: usize = 4;
const MIN_SIDE: u32 = 64;
const MAX_HEIGHT: u32 = 8192;
// Leave headroom for several f32 ULPs near the valid camera coordinate limit.
const PAD: f32 = 0.0625;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct CascadeSettings {
    pub(crate) count: u8,
    pub(crate) distance: f32,
    /// Portion of each interval covered by the next level, or the final fade.
    pub(crate) overlap: f32,
    /// D32 bytes in the whole persistent texture, including unoccupied cells.
    pub(crate) max_atlas_bytes: u64,
}

impl Default for CascadeSettings {
    fn default() -> Self {
        let request = crate::render::SunCascades::default();
        Self {
            count: request.count,
            distance: request.distance,
            overlap: request.overlap,
            max_atlas_bytes: 4096 * 8192 * 4,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Splits {
    pub(super) count: usize,
    pub(super) end: [f32; MAX_CASCADES],
    pub(super) fade_from: [f32; MAX_CASCADES],
}

/// Independent of the legacy View and Atmosphere uniforms. Primary camera
/// depth selects the same shadow for a world point in every mirror or lens.
#[repr(C)]
#[derive(Clone, Copy, Default, GpuUniform)]
pub struct SunCascadesGpu {
    eye_count: [f32; 4],
    direction: [f32; 4],
    ends: [f32; 4],
    fade_from: [f32; 4],
    matrices: [[[f32; 4]; 4]; MAX_CASCADES],
    rects: [[f32; 4]; MAX_CASCADES],
    metric: [[f32; 4]; MAX_CASCADES],
}

const _: () = assert!(
    size_of::<SunCascadesGpu>() == crate::fileloader::shader_v2::SUN_CASCADES_BYTES as usize
);

impl Atlas {
    pub(crate) fn sun_levels(&self) -> u8 {
        self.layout.splits.count as u8
    }

    pub(crate) fn sun_uniform(&self, pass: &PbrPass) -> SunCascadesGpu {
        let splits = self.layout.splits;
        let mut gpu = SunCascadesGpu::default();
        gpu.eye_count[3] = splits.count as f32;
        if splits.count > 1 {
            let eye = Vec3::from_array(pass.camera.eye);
            let forward = (Vec3::from_array(pass.camera.look_at) - eye).normalize();
            gpu.eye_count = eye.extend(splits.count as f32).to_array();
            gpu.direction = forward.extend(0.).to_array();
            gpu.ends = splits.end;
            gpu.fade_from = splits.fade_from;
            for (i, p) in self.layout.pages[..splits.count].iter().enumerate() {
                let [x, y, side, _] = p.viewport;
                let width = 2. / p.matrix.transpose().x_axis.truncate().length();
                let depth = p.far - p.near;
                gpu.matrices[i] = p.matrix.to_cols_array_2d();
                gpu.rects[i] = [x as f32, y as f32, side as f32, 1. / side as f32];
                // Convert authored depth bias from the legacy 59.5 m interval.
                // Normal offset is measured in world texels, as on the 24 m page.
                gpu.metric[i] = [width, depth, 59.5 / depth, width / 6.];
            }
        }
        gpu
    }
}

impl CascadeSettings {
    fn height_limit(self, side: u32, device_max: u32) -> u32 {
        let rows = self.max_atlas_bytes / (4 * u64::from(side));
        rows.min(u64::from(device_max.min(MAX_HEIGHT))) as u32
    }

    // Fill rows below the legacy layout, preserving its full-resolution top
    // square and the exact local page pitch, addresses and shader Y offset.
    fn tail(self, side: u32, spare: u32) -> Option<(usize, u32, u32)> {
        if !matches!(self.count, 2 | 4) {
            return None;
        }
        for count in [4u32, 2] {
            if count > u32::from(self.count) {
                continue;
            }
            let mut pitch = side / 2;
            while pitch >= MIN_SIDE {
                let height = (count - 1).div_ceil(side / pitch) * pitch;
                if height <= spare {
                    return Some((count as usize, pitch, height));
                }
                pitch /= 2;
            }
        }
        None
    }
}

impl Layout {
    pub(crate) fn for_view(
        pass: &PbrPass,
        viewport: [u32; 2],
        settings: CascadeSettings,
        device_max: u32,
        lights: &mut PackedLights,
        casters: &[Caster],
    ) -> Self {
        let requested = pass.shadow_map_size.clamp(256, 4096);
        let mut side = requested;
        // Reduce the base resolution only if the single-level atlas itself
        // cannot fit. A request for extra levels never takes space from it.
        let mut layout = loop {
            if side < MIN_SIDE {
                lights.shadow_enabled = false;
                for l in &mut lights.punctual {
                    l.color_intensity[3] = 0.;
                }
                return Self::new(1, lights);
            }
            if side <= device_max {
                let base = Self::new(side, lights);
                if base.size == [1, 1] || base.local_end <= settings.height_limit(side, device_max)
                {
                    break base;
                }
            }
            side /= 2;
        };
        if !lights.shadow_enabled {
            return layout;
        }
        if side != requested {
            (lights.sun_eye, lights.shadow_vp) =
                super::super::single_sun_projection(pass, lights.sun_dir, side);
            layout.pages[0].eye = lights.sun_eye;
            layout.pages[0].matrix = lights.shadow_vp;
        }
        let spare = settings.height_limit(side, device_max) - layout.local_end;
        let Some((count, pitch, height)) = settings.tail(side, spare) else {
            return layout;
        };
        let aspect = viewport[0] as f32 / viewport[1].max(1) as f32;
        let Some(slices) = Slices::new(pass, settings, count, aspect, side) else {
            return layout;
        };
        let axis = lights.sun_dir;
        let up = if axis.y.abs() > 0.98 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        // Build rotation at the origin. Subtracting two large world positions
        // to recover the light direction makes a travelling camera shimmer.
        let basis = look_at_rh(Vec3::ZERO, -axis, up);
        let mut receivers = smallvec::SmallVec::<[Receiver; MAX_CASCADES]>::new();
        for i in 0..count {
            let rect = if i == 0 {
                [0, 0, side, side]
            } else {
                let tile = i as u32 - 1;
                let columns = side / pitch;
                [
                    tile % columns * pitch,
                    layout.local_end + tile / columns * pitch,
                    pitch,
                    pitch,
                ]
            };
            receivers.push(slices.receiver(i, rect, basis));
        }
        include_casters(&mut receivers, basis, casters);
        let mut pages = smallvec::SmallVec::<[Page; MAX_CASCADES]>::new();
        for (i, receiver) in receivers.iter().enumerate() {
            let page = receiver.page(i, basis);
            if !page.matrix.is_finite() || !page.eye.is_finite() || !page.far.is_finite() {
                return layout;
            }
            pages.push(page);
        }
        lights.sun_eye = pages[0].eye;
        lights.shadow_vp = pages[0].matrix;
        layout.pages.splice(..1, pages);
        layout.splits = slices.splits;
        layout.size[1] += height;
        layout
    }
}

struct Slices {
    splits: Splits,
    near: f32,
    eye: Vec3,
    forward: Vec3,
    // Half-diagonal in world units (orthographic) or per metre (perspective).
    diagonal: f32,
    ortho: bool,
}

impl Slices {
    fn new(
        pass: &PbrPass,
        settings: CascadeSettings,
        count: usize,
        aspect: f32,
        side: u32,
    ) -> Option<Self> {
        let pose = pass.camera;
        let near = pose.near;
        let far = settings.distance.min(pose.far);
        if !settings.distance.is_finite() || !settings.overlap.is_finite() || far <= near {
            return None;
        }
        let overlap = settings.overlap.clamp(0., 0.5);
        let ortho = pass.orthographic_height.is_some();
        let half_y = pass
            .orthographic_height
            .map_or_else(|| (pose.fov_y * 0.5).tan(), |h| h * 0.5);
        let diagonal = half_y * aspect.hypot(1.);
        if !diagonal.is_finite() || diagonal <= 0. {
            return None;
        }
        let mut splits = Splits {
            count,
            ..Default::default()
        };
        let mut previous = near;
        for i in 0..count {
            let t = (i + 1) as f32 / count as f32;
            let linear = near + t * (far - near);
            let mut end = if i + 1 == count {
                far
            } else if ortho {
                linear
            } else {
                // Practical split scheme, keeping detail at the camera.
                let log = near * (far / near).powf(t);
                0.4 * linear + 0.6 * log
            };
            if i == 0 {
                // The first page keeps at least the old 24 m texel density
                // whenever the camera's near rectangle fits that square.
                let inset = 12. * (1. - 4. / side as f32) - PAD;
                let cap = if ortho {
                    near + 2. * (inset * inset - diagonal * diagonal).max(0.).sqrt()
                } else {
                    // Solve (diagonal * end)^2 + ((end - near) / 2)^2 = inset^2.
                    let a = diagonal * diagonal + 0.25;
                    let disc = a * inset * inset - 0.25 * (near * diagonal).powi(2);
                    (near * 0.25 + disc.max(0.).sqrt()) / a
                };
                if cap > near {
                    end = end.min(cap);
                }
            }
            if !end.is_finite() || end <= previous {
                return None;
            }
            splits.end[i] = end;
            splits.fade_from[i] = end - (end - previous) * overlap;
            previous = end;
        }
        let eye = Vec3::from_array(pose.eye);
        Some(Self {
            splits,
            near,
            eye,
            forward: (Vec3::from_array(pose.look_at) - eye).normalize(),
            diagonal,
            ortho,
        })
    }

    fn receiver(&self, index: usize, rect: [u32; 4], basis: Mat4) -> Receiver {
        let start = if index == 0 {
            self.near
        } else {
            self.splits.fade_from[index - 1]
        };
        let end = self.splits.end[index];
        let center = self.eye + self.forward * (0.5 * (start + end));
        let diagonal = if self.ortho {
            self.diagonal
        } else {
            self.diagonal * end
        };
        // A rotation-independent enclosing sphere avoids changes in scale as
        // the camera turns. Allow two texels at each edge for snapping/filtering.
        let n = rect[2] as f32;
        let radius = (diagonal.hypot((end - start) * 0.5) + PAD) / (1. - 4. / n);
        let texel = 2. * radius / n;
        let mut p = basis.transform_point3(center);
        p.x = (p.x / texel).round() * texel;
        p.y = (p.y / texel).round() * texel;
        let z_step = radius * 0.25;
        p.z = (p.z / z_step).round() * z_step;
        Receiver {
            rect,
            center: p,
            radius,
            front: p.z + radius * 1.25,
        }
    }
}

struct Receiver {
    rect: [u32; 4],
    center: Vec3,
    radius: f32,
    front: f32,
}

impl Receiver {
    fn page(&self, index: usize, basis: Mat4) -> Page {
        // Quantize upstream expansion for moving casters. A depth change
        // never shifts XY or clips the downstream edge of the slice.
        let half_depth = self.radius * 1.25;
        let step = half_depth * 0.5;
        let min_front = self.center.z + half_depth;
        let extension = ((self.front - min_front) / step).ceil() * step;
        let mut p = self.center;
        p.z = min_front + extension;
        let mut view = basis;
        view.w_axis = (-p).extend(1.);
        let r = self.radius;
        let far = 2. * half_depth + extension;
        Page {
            viewport: self.rect,
            matrix: orthographic_rh_zo(-r, r, -r, r, 0., far) * view,
            eye: basis.transpose().transform_point3(p),
            forward: -basis.transpose().z_axis.truncate(),
            near: 0.,
            far,
            projection: Projection::Sun(index as u8),
        }
    }
}

// Receiver slices alone clip buildings, foliage and other casters between the
// receivers and the sun. Project each mesh bound once from the complete shadow
// queue, including objects outside the primary view.
fn include_casters(receivers: &mut [Receiver], basis: Mat4, casters: &[Caster]) {
    let mut last = None;
    for caster in casters {
        let Some((lo, hi)) = caster.rigid_bounds else {
            // For WPO or missing pose bounds, include the authored world range
            // (100 km on each axis) without clipping to the undeformed mesh.
            for r in &mut *receivers {
                let axis = basis.transpose().z_axis.truncate();
                r.front = r.front.max(100_000. * axis.abs().element_sum() + PAD);
            }
            continue;
        };
        let bound = (caster.object_key, caster.model, lo, hi);
        if last == Some(bound) {
            continue; // consecutive submeshes share one conservative mesh bound
        }
        last = Some(bound);
        let lo = Vec3::from_array(lo);
        let hi = Vec3::from_array(hi);
        let model = basis * caster.model;
        let center = model.transform_point3((lo + hi) * 0.5);
        let half = (hi - lo) * 0.5;
        let extent = model.x_axis.truncate().abs() * half.x
            + model.y_axis.truncate().abs() * half.y
            + model.z_axis.truncate().abs() * half.z;
        for r in &mut *receivers {
            if (center.x - r.center.x).abs() <= r.radius + extent.x + PAD
                && (center.y - r.center.y).abs() <= r.radius + extent.y + PAD
            {
                r.front = r.front.max(center.z + extent.z + PAD);
            }
        }
    }
}

#[cfg(test)]
mod tests;
