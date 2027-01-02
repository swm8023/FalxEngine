//! RendererList filtering descriptors and lightweight Setup-time visibility matching.

use super::cull::{CullResult, CullViewId, ObjectClip};
use crate::fileloader::cooked::AlphaMode;
use crate::fileloader::uid::AssetUid;
use crate::foundation::math::Mat4;
use crate::rhi::gfx;

/// Logical shader pass requested by a `RendererListFilter`.
/// Custom shaders override a pass if declared; otherwise `PbrShaders` falls back to engine defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassTag {
    Forward,
    Deferred,
    PreDepth,
    Velocity,
    ShadowDepth,
    ShadowMask,
    PlanarDepth,
    ExtraPass(u16),
    Custom(&'static str),
}

/// Material alpha-queue subset selected by a `RendererListFilter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenderQueueRange {
    Opaque,
    AlphaTest,
    OpaqueAndAlphaTest,
    Transparent,
    All,
}

impl RenderQueueRange {
    #[inline]
    pub fn matches(self, alpha: AlphaMode) -> bool {
        match self {
            Self::Opaque => alpha == AlphaMode::Opaque,
            Self::AlphaTest => alpha == AlphaMode::Mask,
            Self::OpaqueAndAlphaTest => matches!(alpha, AlphaMode::Opaque | AlphaMode::Mask),
            Self::Transparent => matches!(alpha, AlphaMode::Blend | AlphaMode::Additive),
            Self::All => true,
        }
    }

    /// Alpha mode describes coverage. Even a fully covered glass fragment needs
    /// the opaque scene behind it, so it belongs exclusively to the late queue.
    #[inline]
    pub(crate) fn matches_surface(self, alpha: AlphaMode, transmissive: bool) -> bool {
        if transmissive {
            matches!(self, Self::Transparent | Self::All)
        } else {
            self.matches(alpha)
        }
    }
}

/// Sorting strategy selected for a `RendererList`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortMode {
    /// Platform-adaptive opaque ordering (IMR coarse near-to-far + state when `!reuse_depth`;
    /// TBDR or `reuse_depth` state-minimization). `Opaque` strictly precedes `AlphaTest`.
    PlatformOpaque,
    /// Depth pre-pass ordering (`Opaque < AlphaTest`, IMR coarse near-to-far / TBDR state-first).
    DepthPrePass,
    /// Shadow caster ordering (`Opaque < AlphaTest`, IMR coarse near-to-far / TBDR state-first).
    Shadow,
    /// Strict back-to-front transparent ordering with queue priority and stable tie-breaker.
    BackToFront,
    /// Explicit fine-grained front-to-back ordering override.
    FrontToBack,
    /// Explicit state-minimization ordering override regardless of GPU architecture.
    OptimizeState,
    /// Preserve matched submission order without sorting.
    None,
}

/// Declarative Setup-time filter describing which visible submeshes belong to a `RendererList`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RendererListFilter {
    pub cull_view: CullViewId,
    pub pass_tag: PassTag,
    pub queue: RenderQueueRange,
    pub layer_mask: u32,
    pub require_cast_shadow: bool,
    pub require_transmissive: Option<bool>,
    pub exclude_slot: Option<(u64, usize)>,
    pub reuse_depth: bool,
    pub sort_mode: SortMode,
    /// Optional color attachment format override (used by `PassTag::Custom` / extension passes).
    pub color_format: Option<gfx::Format>,
    /// Optional depth attachment format override (used by `PassTag::Custom` / extension passes).
    pub depth_format: Option<gfx::Format>,
}

impl RendererListFilter {
    pub fn forward_opaque(cull_view: CullViewId, reuse_depth: bool) -> Self {
        Self {
            cull_view,
            pass_tag: PassTag::Forward,
            queue: RenderQueueRange::OpaqueAndAlphaTest,
            layer_mask: u32::MAX,
            require_cast_shadow: false,
            require_transmissive: None,
            exclude_slot: None,
            reuse_depth,
            sort_mode: SortMode::PlatformOpaque,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn transparent(cull_view: CullViewId) -> Self {
        Self {
            cull_view,
            pass_tag: PassTag::Forward,
            queue: RenderQueueRange::Transparent,
            layer_mask: u32::MAX,
            require_cast_shadow: false,
            require_transmissive: None,
            exclude_slot: None,
            reuse_depth: false,
            sort_mode: SortMode::BackToFront,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn pre_depth(cull_view: CullViewId, velocity: bool) -> Self {
        Self {
            cull_view,
            pass_tag: if velocity {
                PassTag::Velocity
            } else {
                PassTag::PreDepth
            },
            queue: RenderQueueRange::OpaqueAndAlphaTest,
            layer_mask: u32::MAX,
            require_cast_shadow: false,
            require_transmissive: None,
            exclude_slot: None,
            reuse_depth: false,
            sort_mode: SortMode::DepthPrePass,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn shadow(cull_view: CullViewId) -> Self {
        Self {
            cull_view,
            pass_tag: PassTag::ShadowDepth,
            queue: RenderQueueRange::OpaqueAndAlphaTest,
            layer_mask: u32::MAX,
            require_cast_shadow: true,
            require_transmissive: None,
            exclude_slot: None,
            reuse_depth: false,
            sort_mode: SortMode::Shadow,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn planar_depth(cull_view: CullViewId, exclude_slot: Option<(u64, usize)>) -> Self {
        Self {
            cull_view,
            pass_tag: PassTag::PlanarDepth,
            queue: RenderQueueRange::OpaqueAndAlphaTest,
            layer_mask: u32::MAX,
            require_cast_shadow: false,
            require_transmissive: None,
            exclude_slot,
            reuse_depth: false,
            sort_mode: SortMode::DepthPrePass,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn planar_opaque(
        cull_view: CullViewId,
        exclude_slot: Option<(u64, usize)>,
        reuse_depth: bool,
    ) -> Self {
        Self {
            cull_view,
            pass_tag: PassTag::Forward,
            queue: RenderQueueRange::OpaqueAndAlphaTest,
            layer_mask: u32::MAX,
            require_cast_shadow: false,
            require_transmissive: None,
            exclude_slot,
            reuse_depth,
            sort_mode: SortMode::PlatformOpaque,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn planar_transparent(cull_view: CullViewId, exclude_slot: Option<(u64, usize)>) -> Self {
        Self {
            cull_view,
            pass_tag: PassTag::Forward,
            queue: RenderQueueRange::Transparent,
            layer_mask: u32::MAX,
            require_cast_shadow: false,
            require_transmissive: None,
            exclude_slot,
            reuse_depth: false,
            sort_mode: SortMode::BackToFront,
            color_format: None,
            depth_format: None,
        }
    }

    pub fn with_layer_mask(mut self, layer_mask: u32) -> Self {
        self.layer_mask = layer_mask;
        self
    }

    pub fn with_sort_mode(mut self, sort_mode: SortMode) -> Self {
        self.sort_mode = sort_mode;
        self
    }

    pub(crate) fn with_deferred(self, enabled: bool) -> Self {
        if enabled {
            self.with_pass_tag(PassTag::Deferred)
        } else {
            self
        }
    }

    pub fn with_pass_tag(mut self, pass_tag: PassTag) -> Self {
        self.pass_tag = pass_tag;
        self
    }

    pub fn with_queue(mut self, queue: RenderQueueRange) -> Self {
        self.queue = queue;
        self
    }

    pub fn with_color_format(mut self, format: gfx::Format) -> Self {
        self.color_format = Some(format);
        self
    }

    pub fn with_depth_format(mut self, format: gfx::Format) -> Self {
        self.depth_format = Some(format);
        self
    }
}

/// Lightweight per-submesh metadata pre-collected once per view for fast Setup filtering.
#[derive(Clone, Copy, Debug)]
pub struct FilterSubmeshMeta {
    pub submesh_index: u32,
    pub material_uid: AssetUid,
    pub alpha_mode: AlphaMode,
    pub transmissive: bool,
    pub double_sided: bool,
    /// Optional planar capture index bound to this receiver submesh (mirror or refractive lens).
    pub planar_index: Option<u16>,
    /// Queue priority for transparent ordering (lower renders earlier; 0 = default).
    pub queue_priority: u8,
    /// Submesh local AABB for fine-grained multi-submesh culling.
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    /// Precomputed world-space submesh center for transparent/IMR depth calculation.
    pub world_center: [f32; 3],
}

/// Lightweight per-object filter record indexed directly by `object_index`.
#[derive(Clone, Debug)]
pub struct FilterObjectMeta {
    pub object_key: u64,
    pub model: Mat4,
    pub render_layer_mask: u32,
    pub cast_shadow: bool,
    pub cullable: bool,
    pub driven: bool,
    pub submeshes: Vec<FilterSubmeshMeta>,
}

/// One matched `(object, submesh)` draw reference discovered during Setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchedDrawRef {
    pub object_index: u32,
    pub object_key: u64,
    pub submesh_index: u32,
    pub material_uid: AssetUid,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub transmissive: bool,
    pub planar_index: Option<u16>,
    pub queue_priority: u8,
}

/// Setup-phase output of filtering a `CullResult`: exact draw refs plus immediate dependency hints
/// (`has_transmissive`, `planar_indices`) used by RenderGraph pass declarations.
#[derive(Clone, Debug, Default)]
pub struct MatchedDrawList {
    pub refs: Vec<MatchedDrawRef>,
    pub has_transmissive: bool,
    /// Deduplicated, sorted planar capture indices referenced by matched draws.
    pub planar_indices: Vec<u16>,
}

impl MatchedDrawList {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.refs.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.refs.len()
    }
}

/// Matches a `RendererListFilter` strictly within a precomputed `CullResult`.
/// Performs zero sorting, zero GPU buffer allocation, and zero BindGroup construction.
pub fn filter_visible_draws(
    cull_result: &CullResult,
    objects: &[Option<FilterObjectMeta>],
    filter: &RendererListFilter,
) -> MatchedDrawList {
    let mut out = MatchedDrawList::default();
    if filter.layer_mask == 0 {
        return out;
    }

    for &obj_idx in &cull_result.visible_objects {
        let Some(obj) = objects.get(obj_idx as usize).and_then(Option::as_ref) else {
            continue;
        };
        if (obj.render_layer_mask & filter.layer_mask) == 0 {
            continue;
        }
        if filter.require_cast_shadow && !obj.cast_shadow {
            continue;
        }
        let multi_submesh = obj.submeshes.len() > 1;
        let gpu = obj.driven && matches!(cull_result.kind,
            super::cull::CullViewKind::Primary | super::cull::CullViewKind::ShadowTile(_));
        let clip = (!gpu && obj.cullable && multi_submesh).then(|| {
            ObjectClip::new(
                cull_result.frustum.view_proj,
                obj.model,
                cull_result.frustum.clip_plane,
            )
        });

        for sub in &obj.submeshes {
            if filter.exclude_slot == Some((obj.object_key, sub.submesh_index as usize)) {
                continue;
            }
            if !filter
                .queue
                .matches_surface(sub.alpha_mode, sub.transmissive)
            {
                continue;
            }
            if let Some(req_trans) = filter.require_transmissive
                && sub.transmissive != req_trans
            {
                continue;
            }
            if let Some(c) = &clip
                && !c.visible(sub.aabb_min, sub.aabb_max)
            {
                continue;
            }
            if sub.transmissive {
                out.has_transmissive = true;
            }
            if let Some(pi) = sub.planar_index {
                out.planar_indices.push(pi);
            }
            out.refs.push(MatchedDrawRef {
                object_index: obj_idx,
                object_key: obj.object_key,
                submesh_index: sub.submesh_index,
                material_uid: sub.material_uid,
                alpha_mode: sub.alpha_mode,
                double_sided: sub.double_sided,
                transmissive: sub.transmissive,
                planar_index: sub.planar_index,
                queue_priority: sub.queue_priority,
            });
        }
    }

    out.planar_indices.sort_unstable();
    out.planar_indices.dedup();
    out
}
