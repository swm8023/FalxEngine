//! Two-stage early coarse culling for primary, shadow-tile, and planar capture views.

use super::parallel::ParallelRunner;
use crate::foundation::math::{Mat4, Vec3, Vec4};

/// Minimum number of objects before single-view coarse culling splits across native threads.
pub const COARSE_CULL_OBJECT_THRESHOLD: usize = 256;
/// Minimum number of frustum views before multi-view coarse culling fans out across native threads.
pub const COARSE_CULL_VIEW_THRESHOLD: usize = 2;

/// Dense identifier for a culled camera/frustum within a frame's `ViewCull`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CullViewId(pub u16);

impl CullViewId {
    pub const PRIMARY: Self = Self(0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CullViewKind {
    Primary,
    ShadowTile(u16),
    PlanarCapture(u16),
    PlanarDiverging(u16),
    Custom(u16),
}

/// Camera half-spaces transformed into object-local coordinates for tight OBB / submesh culling.
/// Uses the exact jittered / cropped projection with `[0, 1]` clip depth so depth and color passes
/// reject identical geometry, including oblique and mirrored projections.
#[derive(Clone, Copy, Debug)]
pub struct ObjectClip {
    frustum: [Vec4; 6],
    plane: Option<Vec4>,
}

impl ObjectClip {
    pub fn new(view_proj: Mat4, model: Mat4, plane: Option<Vec4>) -> Self {
        let clip = (view_proj * model).transpose();
        let [x, y, z, w] = [clip.x_axis, clip.y_axis, clip.z_axis, clip.w_axis];
        Self {
            frustum: [w + x, w - x, w + y, w - y, z, w - z],
            plane: plane.map(|p| model.transpose() * p),
        }
    }

    pub fn visible(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        self.visible_with_tolerance(min, max, 0.0001)
    }

    pub(in crate::render) fn visible_with_tolerance(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        tolerance: f32,
    ) -> bool {
        let lo = Vec3::from_array(min);
        let hi = Vec3::from_array(max);
        if !lo.cmple(hi).all() {
            return true;
        }
        let center = ((lo + hi) * 0.5).extend(1.0);
        let extent = (hi - lo) * 0.5;
        let outside = |n: Vec4| n.dot(center) + n.truncate().abs().dot(extent) < -tolerance;
        !self.plane.is_some_and(outside) && !self.frustum.into_iter().any(outside)
    }
}

/// World-space frustum extracted from a `[0, 1]`-depth `view_proj` plus optional world clip plane.
#[derive(Clone, Copy, Debug)]
pub struct CullFrustum {
    pub view_proj: Mat4,
    pub planes: [Vec4; 6],
    pub clip_plane: Option<Vec4>,
    pub eye: Vec3,
    pub forward: Vec3,
    pub near: f32,
    pub far: f32,
    pub orthographic: bool,
}

impl CullFrustum {
    pub fn from_view_proj(
        view_proj: Mat4,
        eye: Vec3,
        forward: Vec3,
        near: f32,
        far: f32,
        orthographic: bool,
        clip_plane: Option<Vec4>,
    ) -> Self {
        let clip = view_proj.transpose();
        let [x, y, z, w] = [clip.x_axis, clip.y_axis, clip.z_axis, clip.w_axis];
        Self {
            view_proj,
            planes: [w + x, w - x, w + y, w - y, z, w - z],
            clip_plane,
            eye,
            forward: forward.normalize_or_zero(),
            near,
            far: far.max(near + 1e-4),
            orthographic,
        }
    }

    /// Conservative world-space AABB test against the 6 frustum planes and optional world clip plane.
    #[inline]
    pub fn test_world_aabb(&self, center: [f32; 3], extent: [f32; 3]) -> bool {
        let c = Vec3::from_array(center).extend(1.0);
        let e = Vec3::from_array(extent);
        let outside = |n: Vec4| n.dot(c) + n.truncate().abs().dot(e) < -0.0001;
        !self.clip_plane.is_some_and(outside) && !self.planes.into_iter().any(outside)
    }

    /// Signed view-space depth along the camera forward axis.
    #[inline]
    pub fn view_depth(&self, world_pos: [f32; 3]) -> f32 {
        (Vec3::from_array(world_pos) - self.eye).dot(self.forward)
    }
}

/// Compact per-object metadata consumed by `CoarseCuller`.
#[derive(Clone, Copy, Debug)]
pub struct CullObjectMeta {
    pub object_index: u32,
    pub object_key: u64,
    pub world_center: [f32; 3],
    pub world_extent: [f32; 3],
    /// False for unbounded skinning, custom vertex displacement or unavailable bounds.
    /// Non-cullable objects bypass frustum rejection conservatively.
    pub cullable: bool,
    pub cast_shadow: bool,
    pub render_layer_mask: u32,
    pub model: Mat4,
    pub local_aabb_min: [f32; 3],
    pub local_aabb_max: [f32; 3],
}

impl CullObjectMeta {
    #[inline]
    pub fn is_visible_in(&self, frustum: &CullFrustum) -> bool {
        if !self.cullable {
            return true;
        }
        if !frustum.test_world_aabb(self.world_center, self.world_extent) {
            return false;
        }
        // Refine with exact local OBB when local bounds are valid (catches tight oblique /
        // mirror planes without any false negatives relative to world AABB).
        ObjectClip::new(frustum.view_proj, self.model, frustum.clip_plane)
            .visible(self.local_aabb_min, self.local_aabb_max)
    }
}

/// Descriptor for one frustum submitted to `CoarseCuller`.
#[derive(Clone, Copy, Debug)]
pub struct CullViewDesc {
    pub kind: CullViewKind,
    pub frustum: CullFrustum,
    /// When true, objects with `cast_shadow == false` are skipped immediately.
    pub shadow_casters_only: bool,
    /// Optional layer mask pre-filter (`u32::MAX` accepts all layers).
    pub layer_mask: u32,
}

impl CullViewDesc {
    pub fn new(kind: CullViewKind, frustum: CullFrustum) -> Self {
        Self {
            kind,
            frustum,
            shadow_casters_only: matches!(kind, CullViewKind::ShadowTile(_)),
            layer_mask: u32::MAX,
        }
    }
}

/// Deterministic coarse-culling visibility set for a single `CullViewId`.
#[derive(Clone, Debug)]
pub struct CullResult {
    pub id: CullViewId,
    pub kind: CullViewKind,
    pub frustum: CullFrustum,
    /// Strictly ascending indices into the view's dense object slice.
    pub visible_objects: Vec<u32>,
}

/// Stateless two-stage coarse culler using `ParallelRunner`.
pub struct CoarseCuller;

impl CoarseCuller {
    fn cull_single_view(
        runner: &ParallelRunner,
        objects: &[CullObjectMeta],
        desc: &CullViewDesc,
        parallelize_chunks: bool,
    ) -> Vec<u32> {
        let test = |obj: &CullObjectMeta| -> bool {
            if desc.shadow_casters_only && !obj.cast_shadow {
                return false;
            }
            if (obj.render_layer_mask & desc.layer_mask) == 0 {
                return false;
            }
            obj.is_visible_in(&desc.frustum)
        };
        if !parallelize_chunks {
            return objects
                .iter()
                .filter(|obj| test(obj))
                .map(|obj| obj.object_index)
                .collect();
        }
        let parts = runner.map_chunks(objects, COARSE_CULL_OBJECT_THRESHOLD, |_, chunk| {
            let mut local = Vec::new();
            for obj in chunk {
                if test(obj) {
                    local.push(obj.object_index);
                }
            }
            local
        });
        let total: usize = parts.iter().map(Vec::len).sum();
        let mut out = Vec::with_capacity(total);
        for mut part in parts {
            out.append(&mut part);
        }
        out
    }

    /// Culls a batch of views against `objects`, returning `CullResult`s with consecutive
    /// `CullViewId`s starting at `base_id`.
    pub fn cull_batch(
        runner: &ParallelRunner,
        objects: &[CullObjectMeta],
        views: &[CullViewDesc],
        base_id: u16,
    ) -> Vec<CullResult> {
        if views.is_empty() {
            return Vec::new();
        }
        if views.len() >= COARSE_CULL_VIEW_THRESHOLD
            && objects.len() * views.len() >= COARSE_CULL_OBJECT_THRESHOLD
        {
            runner.map_indexed(views, COARSE_CULL_VIEW_THRESHOLD, |i, desc| {
                let visible_objects = Self::cull_single_view(runner, objects, desc, false);
                CullResult {
                    id: CullViewId(base_id + i as u16),
                    kind: desc.kind,
                    frustum: desc.frustum,
                    visible_objects,
                }
            })
        } else {
            views
                .iter()
                .enumerate()
                .map(|(i, desc)| {
                    let visible_objects = Self::cull_single_view(runner, objects, desc, true);
                    CullResult {
                        id: CullViewId(base_id + i as u16),
                        kind: desc.kind,
                        frustum: desc.frustum,
                        visible_objects,
                    }
                })
                .collect()
        }
    }
}

/// Frame-scoped container holding Stage 1 (Primary + dirty Shadows) and Stage 2 (Planar) results.
#[derive(Clone, Debug, Default)]
pub struct ViewCull {
    views: Vec<CullResult>,
}

impl ViewCull {
    /// Runs Stage 1 coarse culling (Primary camera plus optional dirty Shadow tiles).
    pub fn stage1(
        runner: &ParallelRunner,
        objects: &[CullObjectMeta],
        primary: CullFrustum,
        shadow_tiles: &[CullFrustum],
    ) -> Self {
        Self::stage1_with_layers(runner, objects, primary, shadow_tiles, u32::MAX, u32::MAX)
    }

    pub fn stage1_with_layers(
        runner: &ParallelRunner,
        objects: &[CullObjectMeta],
        primary: CullFrustum,
        shadow_tiles: &[CullFrustum],
        primary_layers: u32,
        shadow_layers: u32,
    ) -> Self {
        let mut descs = Vec::with_capacity(1 + shadow_tiles.len());
        descs.push(CullViewDesc {
            layer_mask: primary_layers,
            ..CullViewDesc::new(CullViewKind::Primary, primary)
        });
        for (i, frustum) in shadow_tiles.iter().enumerate() {
            descs.push(CullViewDesc {
                layer_mask: shadow_layers,
                ..CullViewDesc::new(CullViewKind::ShadowTile(i as u16), *frustum)
            });
        }
        let views = CoarseCuller::cull_batch(runner, objects, &descs, 0);
        Self { views }
    }

    /// Runs Stage 2 (or custom extension) coarse culling and returns the assigned `CullViewId`s.
    pub fn append_views(
        &mut self,
        runner: &ParallelRunner,
        objects: &[CullObjectMeta],
        descs: &[CullViewDesc],
    ) -> Vec<CullViewId> {
        let base_id = self.views.len() as u16;
        let mut added = CoarseCuller::cull_batch(runner, objects, descs, base_id);
        let ids = added.iter().map(|r| r.id).collect();
        self.views.append(&mut added);
        ids
    }

    pub(crate) fn update_primary(&mut self, frustum: CullFrustum) {
        debug_assert_eq!(self.views.len(), 1);
        self.views[0].frustum = frustum;
    }

    pub fn primary(&self) -> Option<&CullResult> {
        self.views.first()
    }

    pub fn get(&self, id: CullViewId) -> Option<&CullResult> {
        self.views.get(id.0 as usize)
    }

    pub fn shadow_tile_id(&self, tile_index: u16) -> Option<CullViewId> {
        self.views
            .iter()
            .find(|v| v.kind == CullViewKind::ShadowTile(tile_index))
            .map(|v| v.id)
    }

    pub fn views(&self) -> &[CullResult] {
        &self.views
    }
}
