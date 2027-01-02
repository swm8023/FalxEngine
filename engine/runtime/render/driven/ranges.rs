//! Derived exclusively from live members, never from streaming grid boundaries.
use super::lod::Source;
use crate::foundation::math::Vec3;
use crate::render::scene_draw::CullFrustum;
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Bounds {
    lo: Vec3,
    hi: Vec3,
    trusted: bool,
}
impl Default for Bounds {
    fn default() -> Self {
        Self {
            lo: Vec3::splat(f32::INFINITY),
            hi: Vec3::splat(f32::NEG_INFINITY),
            trusted: true,
        }
    }
}
impl Bounds {
    fn add(&mut self, center: Vec3, extent: Vec3) {
        self.trusted &= center.is_finite() && extent.is_finite() && extent.min_element() >= 0.;
        self.lo = self.lo.min(center - extent);
        self.hi = self.hi.max(center + extent);
    }
    fn intersects(&self, views: &[CullFrustum]) -> bool {
        let center = (self.lo + self.hi) * 0.5;
        let extent = (self.hi - self.lo) * 0.5;
        !self.trusted
            || !center.is_finite()
            || !extent.is_finite()
            || views
                .iter()
                .any(|f| f.test_world_aabb(center.to_array(), extent.to_array()))
    }
    fn squared_interval(&self, eye: Vec3) -> (f32, f32) {
        if !self.trusted || !self.lo.is_finite() || !self.hi.is_finite() {
            return (0., f32::INFINITY);
        }
        let near = eye.clamp(self.lo, self.hi);
        let far = (self.lo - eye).abs().max((self.hi - eye).abs());
        (eye.distance_squared(near), far.length_squared())
    }
}

#[derive(Default)]
struct Segment {
    bounds: Bounds,
    centers: Bounds,
    members: Vec<u32>,
}
#[derive(Default)]
struct Cell {
    bounds: Bounds,
    segments: HashMap<(u64, u64), Segment>,
}

#[derive(Default)]
pub struct Ranges {
    cells: HashMap<u32, Cell>,
    direct: Vec<u32>,
}
#[derive(Default, Clone, Copy, Debug)]
pub struct RangeStats {
    pub tested_cells: u64,
    pub rejected_cells: u64,
    pub tested_segments: u64,
    pub rejected_segments: u64,
    pub direct: u64,
}

impl Ranges {
    pub fn add(&mut self, index: u32, source: &Source, center: Vec3, extent: Vec3, valid: bool) {
        let Some(cell) = source.cell else {
            self.direct.push(index);
            return;
        };
        let cell = self.cells.entry(cell).or_default();
        let revision = source.payload.as_ref().map_or(0, |p| p.revision);
        let segment = cell.segments.entry((source.model, revision)).or_default();
        segment.members.push(index);
        for b in [&mut cell.bounds, &mut segment.bounds] {
            b.add(center, extent);
            b.trusted &= valid;
        }
        segment
            .centers
            .add(source.center.unwrap_or(center), Vec3::ZERO);
    }

    pub fn visit(
        &self,
        views: &[CullFrustum],
        eye: Vec3,
        mut visit: impl FnMut(&[u32], (f32, f32)),
    ) -> RangeStats {
        let mut stats = RangeStats {
            direct: self.direct.len() as u64,
            ..Default::default()
        };
        if !self.direct.is_empty() {
            visit(&self.direct, (0., f32::INFINITY));
        }
        for cell in self.cells.values() {
            stats.tested_cells += 1;
            if !cell.bounds.intersects(views) {
                stats.rejected_cells += 1;
                continue;
            }
            for seg in cell.segments.values() {
                stats.tested_segments += 1;
                if !seg.bounds.intersects(views) {
                    stats.rejected_segments += 1;
                    continue;
                }
                visit(&seg.members, seg.centers.squared_interval(eye));
            }
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::math::Mat4;

    #[test]
    fn driven_member_union_offscreen_shadow_untrusted_and_direct() {
        let view = |x| {
            CullFrustum::from_view_proj(
                Mat4::from_translation(Vec3::X * x),
                Vec3::ZERO,
                Vec3::Z,
                0.,
                1.,
                true,
                None,
            )
        };
        let mut ranges = Ranges::default();
        for (i, cell, x, extent, valid) in [
            (0, Some(1), 2., 2., true),
            (1, Some(1), 11., 0.1, true),
            (2, Some(2), 10., 0.1, true),
            (3, Some(3), 45., 0.1, true),
            (4, None, 50., 1., true),
            (5, Some(4), 50., 1., false),
        ] {
            ranges.add(
                i,
                &Source {
                    cell,
                    model: i as u64,
                    ..Default::default()
                },
                Vec3::X * x,
                Vec3::splat(extent),
                valid,
            );
        }
        let mut visible = Vec::new();
        let stats = ranges.visit(&[view(0.), view(-10.)], Vec3::ZERO, |items, _| {
            visible.extend_from_slice(items)
        });
        visible.sort_unstable();
        assert_eq!(visible, [0, 1, 2, 4, 5]);
        assert_eq!(stats.direct, 1);
        assert_eq!(stats.rejected_cells, 1);
    }
}
