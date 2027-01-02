//! Frame-level `FrameRendererLists` managing two-stage early coarse culling, visible-union
//! object preparation, Setup filter registration, and Post-Cull parallel SRP-Batcher 2.0 compilation.

use super::queue::MaterialSummary;
use super::view_pass::{self, ViewPassResources};
use super::{PreparedMesh, excluded_lights};
use crate::fileloader::{
    cooked::{AlphaMode, CookedTextureDimension},
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{Result, ensure};
use crate::render::draw_resources::DrawResources;
use crate::render::driven::{
    SubmissionMode, clusters,
    diagnostics::{Capture, PassReport},
    submit,
};
use crate::render::features::{
    MAX_PLANAR_RECEIVERS, PackedLights, PipelineExecEnv, SceneTextures, planar, post, shadow, tiles,
};
use crate::render::graph::{RenderGraph, RgHandle, RgResolvedResources, TextureTag};
use crate::render::pbr::PbrPass;
use crate::render::resource::{GpuResourceCache, SharedGpuMesh};
use crate::render::scene_draw::DrawInstanceBuffer;
use crate::render::scene_draw::shadow_blocks::{IndexRanges, ShadowBlocks};
use crate::render::scene_draw::{
    CompiledRendererList, CullFrustum, CullObjectMeta, CullViewId, CullViewKind, DrawBindingMode,
    DrawGeometry, DrawInstance, DrawItem, DrawPayload, FilterObjectMeta, FilterSubmeshMeta,
    MatchedDrawList, OBJECT_FLAG_DUAL_STATE_LIGHTMAP, ObjectStorageBindGroupCache,
    ObjectUniformData, ParallelRunner, PassTag, PersistentObjectStorage, RegisteredRendererList,
    RendererListFilter, RendererListSystem, SortContext, SortKey, SortKeyInput, SortMode, ViewCull,
    filter_visible_draws, pack_object_flags,
};
use crate::render::shader::{ObjectGroupKind, PbrShaders, PipelineCache, PipelineKey, ShaderIndex};
use crate::rhi::{gfx, gpu};
use crate::scene::AssetStore;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy)]
struct BatchSource {
    selection: Option<(u32, u8)>,
    center: [f32; 3],
    extent: [f32; 3],
    alpha: u8,
    priority: u8,
}

struct ViewObjectRecord {
    direct: bool,
    cluster_disabled: bool,
    selection: Option<(u32, u8)>,
    rigid_bounds: Option<([f32; 3], [f32; 3])>,
    mesh: SharedGpuMesh,
    shadow_blocks: Option<Arc<ShadowBlocks>>,
    standard_vertices: bool,
    model: Mat4,
    normal_to_world: Mat4,
    previous_model: Mat4,
    has_previous: bool,
    lightmap_uv: [f32; 4],
    baked_scale: f32,
    lightmap_flags: u32,
    receive_shadow: bool,
    excluded_lights: u32,
    custom_data: [[f32; 4]; 2],
    lightmap_view: gfx::TextureView,
    mesh_sort_id: u32,
}

fn make_object_data(rec: &ViewObjectRecord, surface_flags: u32) -> ObjectUniformData {
    ObjectUniformData {
        model: rec.model,
        normal_to_world: rec.normal_to_world,
        previous_model: rec.previous_model,
        lightmap_uv: rec.lightmap_uv,
        baked_scale: rec.baked_scale,
        flags_bits: pack_object_flags(
            rec.has_previous,
            rec.standard_vertices,
            rec.receive_shadow,
            None,
        ) | rec.lightmap_flags
            | surface_flags,
        excluded_lights: rec.excluded_lights,
        custom_data: rec.custom_data,
    }
}

struct ViewSceneContext {
    view_key: u64,
    scene_color_format: gfx::Format,
    cull: ViewCull,
    filter_objects: Vec<Option<FilterObjectMeta>>,
    object_records: Vec<Option<ViewObjectRecord>>,
    material_summaries: HashMap<AssetUid, MaterialSummary>,
    forward_only: HashSet<AssetUid>,
    excess_mirrors: bool,
    planar_receivers: Vec<([f32; 4], [f32; 4])>,
    planar_color_handles: Vec<RgHandle<TextureTag>>,
    opaque_snapshot_handle: Option<RgHandle<TextureTag>>,
    assets: AssetStore,
}

// A split shadow draw keeps one instance regardless of where its two ranges
// land after sorting. Each matched reference has its own state.
enum StorageInstance {
    Pending(DrawInstance),
    Packed(u32),
}

impl StorageInstance {
    fn slot(&mut self, buffer: &mut DrawInstanceBuffer) -> Result<u32> {
        match *self {
            Self::Packed(slot) => Ok(slot),
            Self::Pending(inst) => {
                let slot = buffer.push(inst)?;
                *self = Self::Packed(slot);
                Ok(slot)
            }
        }
    }
}

struct ResolvedDraw {
    cluster: Option<clusters::Input>,
    batch: Option<BatchSource>,
    pkey: PipelineKey,
    group0_idx: u32,
    mat_group: Option<(gfx::Bindings, u32)>,
    obj_group: (gfx::Bindings, u32),
    source_index: usize,
    storage_instance: Option<StorageInstance>,
    stencil_ref: Option<u8>,
}

#[path = "retained.rs"]
pub(crate) mod retained;

/// Coordinates all `RendererList` instances across every view in a RenderGraph frame.
#[derive(Default)]
pub struct FrameRendererLists {
    template: Option<super::queue::PoseHistory>,
    pose_indices: Vec<usize>,
    next_key: Option<retained::Key>,
    retained: Option<retained::Retained>,
    selection_bytes: u64,
    pub(crate) clusters: clusters::ClusterOptions,
    pub(crate) hiz: crate::render::driven::hiz::Occlusion,
    pub(crate) capture: Capture,
    pub(crate) selected: Option<gfx::Buffer>,
    pub system: RendererListSystem,
    views: Vec<Option<ViewSceneContext>>,
    list_owners: Vec<Option<usize>>,
    list_group0_pipes: Vec<Vec<PipelineKey>>,
    pub(crate) incomplete_shadows: HashSet<u64>,
}

impl FrameRendererLists {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn group0_pipe(&self, list_id: u16) -> Option<PipelineKey> {
        self.list_group0_pipes
            .get(list_id as usize)
            .and_then(|v| v.first())
            .copied()
    }

    pub fn group0_pipes(&self, list_id: u16) -> &[PipelineKey] {
        self.list_group0_pipes
            .get(list_id as usize)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn planar_receivers(&self, view_idx: usize) -> &[([f32; 4], [f32; 4])] {
        self.views
            .get(view_idx)
            .and_then(Option::as_ref)
            .map(|v| v.planar_receivers.as_slice())
            .unwrap_or(&[])
    }

    pub fn view_cull(&self, view_idx: usize) -> Option<&ViewCull> {
        self.views
            .get(view_idx)
            .and_then(Option::as_ref)
            .map(|v| &v.cull)
    }

    pub fn set_opaque_snapshot_handle(&mut self, view_idx: usize, handle: RgHandle<TextureTag>) {
        if let Some(Some(view)) = self.views.get_mut(view_idx) {
            view.opaque_snapshot_handle = Some(handle);
        }
    }

    pub fn set_planar_color_handles(
        &mut self,
        view_idx: usize,
        handles: Vec<RgHandle<TextureTag>>,
    ) {
        if let Some(Some(view)) = self.views.get_mut(view_idx) {
            view.planar_color_handles = handles;
        }
    }

    /// Runs early two-stage coarse culling (Stage 1: Primary + dirty Shadows; Stage 2: visible
    /// Planar mirrors/lenses), builds filter/object metadata strictly for the visible union,
    /// and delegates Pass-level Group 0 uniform preparation to `view_pass`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_view(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        device: &dyn gpu::Device,
        runner: &ParallelRunner,
        shader_index: &ShaderIndex,
        pipelines: &PipelineCache,
        cache: &mut GpuResourceCache,
        resources: &mut DrawResources,
        pass: &PbrPass,
        meshes: &[Option<PreparedMesh>],
        material_summaries: HashMap<AssetUid, MaterialSummary>,
        forward_only: HashSet<AssetUid>,
        lenses: &[planar::optics::Lens],
        size: [u32; 2],
        shadow_size: u32,
        lights: &PackedLights,
        view_proj: Mat4,
        prev_post: Option<&post::ViewPostState>,
        post_plan: Option<&post::ViewPostPlan>,
        shadow_update: Option<&mut shadow::Update>,
        enable_planar: bool,
        animation_seconds: f32,
        prev_animation_seconds: f32,
        frame_number: u64,
        scene: &mut SceneTextures,
    ) -> Result<(planar::Captures, ViewPassResources)> {
        let eye = Vec3::from_array(pass.camera.eye);
        let forward = (Vec3::from_array(pass.camera.look_at) - eye).normalize_or_zero();
        let primary_frustum = CullFrustum::from_view_proj(
            view_proj,
            eye,
            forward,
            pass.camera.near,
            pass.camera.far,
            pass.orthographic_height.is_some(),
            None,
        );
        let shadow_frustums: Vec<CullFrustum> = shadow_update
            .as_deref()
            .map(|u| u.tiles.iter().map(|t| t.frustum).collect())
            .unwrap_or_default();
        if shadow_frustums.is_empty()
            && lenses.is_empty()
            && lights.punctual.is_empty()
            && self.template.is_some()
        {
            let previous = prev_post.is_some_and(|p| {
                p.size == size && !p.models.is_empty() && post::continuous(p.camera, pass.camera)
            });
            if previous
                && self.template.as_ref().is_some_and(|v| v.revision == 0)
                && !prev_post
                    .and_then(|p| p.model_source.as_ref())
                    .is_some_and(|s| Arc::ptr_eq(s, &pass.objects))
            {
                self.template = None;
            }
            if let Some(mut view) = self.take_scene(pass, primary_frustum, previous) {
                for &i in &self.pose_indices {
                    let Some(rec) = view.object_records[i].as_mut() else {
                        continue;
                    };
                    let o = &pass.objects[i];
                    rec.model = o.model;
                    rec.normal_to_world = o.normal_to_world;
                    let old = post::previous_model(prev_post, pass, size, o);
                    rec.has_previous = old.is_some();
                    rec.previous_model = old.unwrap_or(o.model);
                    let (center, extent) =
                        super::world_bounds(o.model, rec.mesh.aabb_min, rec.mesh.aabb_max);
                    rec.rigid_bounds = Some((center.to_array(), extent.to_array()));
                    if let Some(meta) = view.filter_objects[i].as_mut() {
                        meta.model = o.model;
                        for sub in &mut meta.submeshes {
                            let local = (Vec3::from_array(sub.aabb_min)
                                + Vec3::from_array(sub.aabb_max))
                                * 0.5;
                            sub.world_center = o.model.transform_point3(local).to_array();
                        }
                    }
                }
                view.cull.update_primary(primary_frustum);
                let captures = planar::Captures::default();
                let clip_depth = false;
                let (view_pass_res, planar_receivers) = view_pass::build_view_pass_resources(
                    device,
                    shader_index,
                    pipelines,
                    cache,
                    resources,
                    pass,
                    lights,
                    view_proj,
                    eye,
                    shadow_size,
                    post_plan,
                    &captures,
                    clip_depth,
                    animation_seconds,
                    prev_animation_seconds,
                    frame_number,
                    scene.scene_color_format,
                )?;

                view.planar_receivers = planar_receivers;
                self.views.push(Some(view));
                return Ok((captures, view_pass_res));
            }
        }
        let mut cull_objects = Vec::with_capacity(pass.objects.len());
        let gpu_candidates = self.capture.report.actual == SubmissionMode::Gpu;
        let mut rigid_bounds = vec![None; pass.objects.len()];
        for (obj_idx, obj) in pass.objects.iter().enumerate() {
            let Some(prepared) = meshes[obj_idx].as_ref() else {
                continue;
            };
            // Only the ordinary opaque/masked, non-deformed ABI may change ordering.
            let eligible = self.capture.report.actual != SubmissionMode::Legacy
                && prepared.standard_vertices
                && prepared.cullable
                && obj.skin.is_none()
                && obj.morph.is_none()
                && obj.reflection_plane.is_none()
                && prepared.mesh.submeshes.iter().enumerate().all(|(i, sub)| {
                    let uid = obj
                        .materials
                        .get(i)
                        .and_then(|o| *o)
                        .map(|h| h.uid)
                        .or(sub.default_material)
                        .unwrap_or_else(builtin_uids::default_material);
                    material_summaries.get(&uid).is_some_and(|s| {
                        s.render_state.depth_write
                            && matches!(
                                s.render_state.depth_test,
                                crate::fileloader::material_v2::DepthCompareOp::Less
                                    | crate::fileloader::material_v2::DepthCompareOp::LessEqual
                            )
                            && !s.transmissive
                            && matches!(s.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask)
                            && s.extra_pass_count == 0
                            && !s.variants.capabilities.has_wpo
                    })
                });
            if eligible {
                rigid_bounds[obj_idx] = Some((
                    prepared.world_center.to_array(),
                    prepared.world_extent.to_array(),
                ));
            }
            // The scene snapshot can still carry the bind-pose box. The
            // prepared bounds correspond to the actual vertex stream.
            cull_objects.push(CullObjectMeta {
                object_index: obj_idx as u32,
                object_key: obj.object_key,
                world_center: prepared.world_center.to_array(),
                world_extent: prepared.world_extent.to_array(),
                cullable: prepared.cullable && !(eligible && gpu_candidates),
                cast_shadow: obj.cast_shadow,
                render_layer_mask: obj.render_layer_mask,
                model: obj.model,
                local_aabb_min: prepared.mesh.aabb_min,
                local_aabb_max: prepared.mesh.aabb_max,
            });
        }

        if self.next_key.is_some()
            && (rigid_bounds.iter().any(Option::is_none)
                || pass
                    .objects
                    .iter()
                    .any(|o| o.lightmap.is_some() || o.reflection_plane.is_some()))
        {
            self.next_key = None;
        }
        let dirty_local_shadows = shadow_frustums.iter().any(|f| !f.orthographic);

        if self.capture.report.actual != SubmissionMode::Legacy
            && let Some(ranges) = &pass.ranges
            && lenses.is_empty()
            && pass.objects.iter().all(|o| o.reflection_plane.is_none())
        {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "Submit::SourceRanges");
            let mut views = shadow_frustums.clone();
            views.push(primary_frustum);
            let mut keep = vec![false; pass.objects.len()];
            let stats = ranges.visit(&views, eye, |indices, _| {
                for &i in indices {
                    keep[i as usize] = true;
                }
            });
            // A material with an unknown displacement, or a non-rigid stream,
            // cannot rely on the bounds in the source snapshot.
            cull_objects.retain(|obj| {
                let i = obj.object_index as usize;
                keep[i] || rigid_bounds[i].is_none()
            });
            self.capture.report.ranges.push(stats);
        }

        let mut view_cull = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewCull::Stage1");
            ViewCull::stage1_with_layers(
                runner,
                &cull_objects,
                primary_frustum,
                &shadow_frustums,
                pass.view_layers.primary,
                pass.view_layers.shadow,
            )
        };
        if let Some(update) = shadow_update {
            for (i, tile) in update.tiles.iter_mut().enumerate() {
                tile.cull_view_id = view_cull.shadow_tile_id(i as u16);
            }
        }

        let mut captures = if enable_planar && pass.view_layers.reflection != 0 {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewCull::Stage2Planar");
            let primary_visible = view_cull
                .primary()
                .map(|r| r.visible_objects.as_slice())
                .unwrap_or(&[]);
            let mut caps =
                planar::prepare_captures(pass, view_proj, size, lenses, Some(primary_visible));
            if !caps.views.is_empty() {
                let mut descs = planar::stage2_cull_descs(&caps, pass.camera.near, pass.camera.far);
                for desc in &mut descs {
                    desc.layer_mask &= pass.view_layers.reflection;
                }
                // Planar lists still use the original CPU frustum and clip
                // plane, even when the primary list defers rigid work to the GPU.
                for obj in &mut cull_objects {
                    if rigid_bounds[obj.object_index as usize].is_some() {
                        obj.cullable = true;
                    }
                }
                let ids = view_cull.append_views(runner, &cull_objects, &descs);
                planar::assign_stage2_cull_ids(&mut caps, &ids);
                scene.planar_colors = planar::allocate_planar_handles(graph, &mut caps);
            }
            caps
        } else {
            planar::Captures::default()
        };

        // Lens-only captures also clip opaque geometry in the depth pass.
        // Only transparent captures need the clipped Forward program.
        let clip_depth = !captures.views.is_empty() && shader_index.planar_depth_key().is_some();

        let mut visible_mask = vec![false; pass.objects.len()];
        for vres in view_cull.views() {
            for &obj_idx in &vres.visible_objects {
                if let Some(slot) = visible_mask.get_mut(obj_idx as usize) {
                    *slot = true;
                }
            }
        }

        let default_white = cache.fallbacks().white_view.clone();
        let mut filter_objects = vec![None; pass.objects.len()];
        let mut object_records: Vec<Option<ViewObjectRecord>> =
            (0..pass.objects.len()).map(|_| None).collect();
        let mut mesh_id_map: HashMap<_, u32> = HashMap::new();
        let mut next_mesh_id = 1u32;

        for (obj_idx, obj) in pass.objects.iter().enumerate() {
            if !visible_mask[obj_idx] {
                continue;
            }
            let Some(prepared) = meshes[obj_idx].as_ref() else {
                continue;
            };
            let surface_idx = captures.surfaces.get(&obj.object_key).copied();
            let mut submeshes = Vec::with_capacity(prepared.mesh.submeshes.len());
            for (sub_idx, sub) in prepared.mesh.submeshes.iter().enumerate() {
                let mat_uid = obj
                    .materials
                    .get(sub_idx)
                    .and_then(|o| *o)
                    .map(|h| h.uid)
                    .or(sub.default_material)
                    .unwrap_or_else(builtin_uids::default_material);
                let (alpha_mode, transmissive, double_sided, queue_priority) = material_summaries
                    .get(&mat_uid)
                    .map(|s| {
                        (
                            s.alpha_mode,
                            s.transmissive,
                            s.double_sided,
                            crate::render::scene_draw::queue_offset_to_priority(
                                s.render_state.queue_offset,
                            ),
                        )
                    })
                    .unwrap_or((
                        AlphaMode::Opaque,
                        false,
                        false,
                        crate::render::scene_draw::queue_offset_to_priority(0),
                    ));
                // Without a receiver transform the lens shader must use the primary
                // snapshot, never sample a cropped capture as a full-screen image.
                let lens_idx = captures
                    .lenses
                    .get(&(obj.object_key, sub_idx))
                    .copied()
                    .filter(|&idx| idx < MAX_PLANAR_RECEIVERS);
                let planar_index =
                    if transmissive { lens_idx } else { surface_idx }.map(|i| i as u16);
                let local_center =
                    (Vec3::from_array(sub.aabb_min) + Vec3::from_array(sub.aabb_max)) * 0.5;
                let world_center = obj.model.transform_point3(local_center).to_array();
                submeshes.push(FilterSubmeshMeta {
                    submesh_index: sub_idx as u32,
                    material_uid: mat_uid,
                    alpha_mode,
                    transmissive,
                    double_sided,
                    planar_index,
                    queue_priority,
                    aabb_min: sub.aabb_min,
                    aabb_max: sub.aabb_max,
                    world_center,
                });
            }

            let map = obj.lightmap.filter(|m| m.applies_to(obj.model));
            let mut lightmap_view = default_white.clone();
            let mut scale = 0.0_f32;
            let mut lightmap_flags = 0;
            if let Some(m) = map
                && (!m.dual_state || m.validate().is_ok())
                && let Some(texture) = cache.texture_by_uid(device, &pass.assets, m.texture)?
                && texture.dimension == CookedTextureDimension::D2
                && (!m.dual_state || texture.supports_dual_state_lightmap)
            {
                lightmap_view = texture.view.clone();
                scale = m.scale;
                if m.dual_state {
                    lightmap_flags = OBJECT_FLAG_DUAL_STATE_LIGHTMAP;
                }
            }
            let excluded = if prepared.cullable {
                excluded_lights(
                    prepared.world_center,
                    prepared.world_extent,
                    &lights.punctual,
                )
            } else {
                0
            };
            // A history reset seeds slot 2 with the current vertices. Reset
            // the model transform too, while keeping continuous rigid/camera
            // motion vectors when a stationary skin legitimately reuses its buffer.
            let prev_model = post::previous_model(prev_post, pass, size, obj)
                .filter(|_| !prepared.skin_history_reset);
            // A pooled VB can hold hundreds of distinct meshes. Use first
            // occurrence of the logical geometry, never a native handle, so
            // coplanar ties have the same stable order in every path.
            let vb_key = obj.mesh.uid;
            let mesh_sort_id = *mesh_id_map.entry(vb_key).or_insert_with(|| {
                let id = next_mesh_id;
                next_mesh_id = next_mesh_id.saturating_add(1);
                id
            });

            filter_objects[obj_idx] = Some(FilterObjectMeta {
                object_key: obj.object_key,
                model: obj.model,
                render_layer_mask: obj.render_layer_mask,
                cast_shadow: obj.cast_shadow,
                cullable: prepared.cullable,
                driven: gpu_candidates && rigid_bounds[obj_idx].is_some(),
                submeshes,
            });
            // Fine index blocks are built from bind-pose triangles only.
            let shadow_blocks = if dirty_local_shadows
                && !(gpu_candidates && rigid_bounds[obj_idx].is_some())
                && obj.cast_shadow
                && prepared.cullable
                && prepared.mesh.prev_vertex_buffer.is_none()
            {
                cache.shadow_blocks(obj.mesh.uid, &prepared.mesh)
            } else {
                None
            };
            object_records[obj_idx] = Some(ViewObjectRecord {
                direct: obj.source.cell.is_none(),
                cluster_disabled: obj.source.cluster_disabled,
                selection: obj
                    .source
                    .selection
                    .map(|slot| (slot, obj.source.committed)),
                rigid_bounds: rigid_bounds[obj_idx],
                mesh: prepared.mesh.clone(),
                shadow_blocks,
                standard_vertices: prepared.standard_vertices,
                model: obj.model,
                normal_to_world: obj.normal_to_world,
                previous_model: prev_model.unwrap_or(obj.model),
                has_previous: prev_model.is_some(),
                lightmap_uv: map.map_or([0.0; 4], |m| m.uv_transform),
                baked_scale: scale,
                lightmap_flags,
                receive_shadow: obj.receive_shadow,
                excluded_lights: excluded,
                custom_data: obj.custom_data,
                lightmap_view,
                mesh_sort_id,
            });
        }

        let (view_pass_res, planar_receivers) = view_pass::build_view_pass_resources(
            device,
            shader_index,
            pipelines,
            cache,
            resources,
            pass,
            lights,
            view_proj,
            eye,
            shadow_size,
            post_plan,
            &captures,
            clip_depth,
            animation_seconds,
            prev_animation_seconds,
            frame_number,
            scene.scene_color_format,
        )?;

        if self.views.len() <= view_idx {
            self.views.resize_with(view_idx + 1, || None);
        }
        self.views[view_idx] = Some(ViewSceneContext {
            view_key: pass.view_key,
            scene_color_format: scene.scene_color_format,
            cull: view_cull,
            filter_objects,
            object_records,
            material_summaries,
            forward_only,
            excess_mirrors: captures.surfaces.values().any(|&i| i >= tiles::MAX_MIRRORS),
            planar_receivers,
            planar_color_handles: scene.planar_colors.clone(),
            opaque_snapshot_handle: None,
            assets: pass.assets.clone(),
        });
        let _ = &mut captures;
        Ok((captures, view_pass_res))
    }

    pub fn register_list(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        name: &str,
        filter: RendererListFilter,
    ) -> RegisteredRendererList {
        let matched = self.match_list(view_idx, &filter);
        self.register_matched(view_idx, graph, name, filter, matched)
    }

    fn match_list(&mut self, view_idx: usize, filter: &RendererListFilter) -> MatchedDrawList {
        if let Some(slot) = &mut self.retained
            && slot.scene.is_none()
            && let Some(matched) = slot.lists.take_matching(filter)
        {
            return matched;
        }
        self.views
            .get(view_idx)
            .and_then(Option::as_ref)
            .and_then(|view| {
                view.cull
                    .get(filter.cull_view)
                    .map(|cull| filter_visible_draws(cull, &view.filter_objects, filter))
            })
            .unwrap_or_default()
    }

    /// Registers a Shader 2.0 `@extra_pass` RendererList strictly containing visible draws whose
    /// shader declares at least `extra_idx + 1` extra passes.
    pub(crate) fn register_extra_pass(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        extra_idx: u16,
        color_format: gfx::Format,
    ) -> Option<RegisteredRendererList> {
        let filter = RendererListFilter::forward_opaque(CullViewId::PRIMARY, false)
            .with_pass_tag(PassTag::ExtraPass(extra_idx))
            .with_color_format(color_format);
        let mut matched = self.match_list(view_idx, &filter);
        let view = self.views.get(view_idx).and_then(Option::as_ref)?;
        matched.refs.retain(|r| {
            view.material_summaries
                .get(&r.material_uid)
                .is_some_and(|s| s.extra_pass_count > extra_idx)
        });
        if matched.is_empty() {
            return None;
        }
        Some(self.register_matched(
            view_idx,
            graph,
            &format!("ForwardExtraPass_{extra_idx}"),
            filter,
            matched,
        ))
    }

    /// Partition the visible opaque queue once. Each draw shades exactly once,
    /// including a receiver beyond the resolve's fixed set of mirror bindings.
    pub(crate) fn register_opaque(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        name: &str,
        filter: RendererListFilter,
        deferred: bool,
    ) -> (RegisteredRendererList, Option<RegisteredRendererList>) {
        let match_filter = if self.retained.as_ref().is_some_and(|r| r.scene.is_none()) {
            filter.with_deferred(deferred)
        } else {
            filter
        };
        let mut matched = self.match_list(view_idx, &match_filter);
        let mut extra = MatchedDrawList::default();
        if deferred && let Some(view) = self.views.get(view_idx).and_then(Option::as_ref) {
            let primary = filter.cull_view == crate::render::scene_draw::CullViewId::PRIMARY;
            if !view.forward_only.is_empty() || primary && view.excess_mirrors {
                matched.refs.retain(|draw| {
                    let forward_only = view.forward_only.contains(&draw.material_uid)
                        || primary
                            && draw
                                .planar_index
                                .is_some_and(|i| i as usize >= tiles::MAX_MIRRORS);
                    if forward_only {
                        extra.refs.push(*draw);
                    }
                    !forward_only
                });
                if !extra.is_empty() {
                    for list in [&mut extra, &mut matched] {
                        list.has_transmissive = list.refs.iter().any(|r| r.transmissive);
                        list.planar_indices.clear();
                        list.planar_indices
                            .extend(list.refs.iter().filter_map(|r| r.planar_index));
                        list.planar_indices.sort_unstable();
                        list.planar_indices.dedup();
                    }
                }
            }
        }
        let main = self.register_matched(
            view_idx,
            graph,
            name,
            filter.with_deferred(deferred),
            matched,
        );
        let extra = (!extra.is_empty()).then(|| {
            self.register_matched(
                view_idx,
                graph,
                &format!("{name}ForwardOnly"),
                filter,
                extra,
            )
        });
        (main, extra)
    }

    fn register_matched(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        name: &str,
        filter: RendererListFilter,
        matched: MatchedDrawList,
    ) -> RegisteredRendererList {
        let reg = self.system.register_list(graph, name, filter, matched);
        let slot = reg.list_id as usize;
        if self.list_owners.len() <= slot {
            self.list_owners.resize(slot + 1, None);
        }
        self.list_owners[slot] = Some(view_idx);
        reg
    }

    /// Post-cull SRP-Batcher 2.0 compilation executed strictly for surviving non-empty renderer lists.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_alive_lists(
        &mut self,
        device: &dyn gpu::Device,
        visibility: &mut gpu::CommandEncoder,
        shaders: PbrShaders<'_>,
        shader_index: &ShaderIndex,
        pipeline_cache: &mut PipelineCache,
        cache: &mut GpuResourceCache,
        resources: &mut DrawResources,
        object_storages: &mut HashMap<u64, PersistentObjectStorage>,
        object_storage_groups: &mut HashMap<u64, ObjectStorageBindGroupCache>,
        runner: &ParallelRunner,
        alive_list_ids: &[u16],
        resolved: &RgResolvedResources<'_>,
    ) -> Result<()> {
        self.hiz.prepare(device, pipeline_cache, shaders)?;
        if alive_list_ids.is_empty() {
            return Ok(());
        }
        if self.reuse_or_record(
            device,
            visibility,
            resources,
            alive_list_ids,
            object_storages,
        )? {
            return Ok(());
        }
        let caps = device.capabilities();
        let is_tile_based = caps.is_tile_based;
        let black_view = cache.fallbacks().black_view.clone();
        let empty_layout = cache.fallbacks().empty_layout.clone();
        let empty_bind_group = cache.fallbacks().empty_bind_group.clone();

        let cull_kind_of = |view: &ViewSceneContext, filter: &RendererListFilter| {
            view.cull.get(filter.cull_view).map(|c| c.kind)
        };
        let is_primary_forward = |view: &ViewSceneContext, filter: &RendererListFilter| -> bool {
            matches!(
                filter.pass_tag,
                PassTag::Forward | PassTag::Deferred | PassTag::ExtraPass(_)
            ) && cull_kind_of(view, filter) == Some(CullViewKind::Primary)
        };
        let is_planar_capture_forward =
            |view: &ViewSceneContext, filter: &RendererListFilter| -> bool {
                filter.pass_tag == PassTag::Forward
                    && matches!(
                        cull_kind_of(view, filter),
                        Some(CullViewKind::PlanarCapture(_) | CullViewKind::PlanarDiverging(_))
                    )
            };

        // Pass 1: On-demand PSO resolution + deduplicated MaterialHeap sync + persistent ObjectStorage upsert.
        #[derive(Clone, Copy)]
        struct PreparedDraw<'a> {
            pkey: PipelineKey,
            group0_idx: u32,
            object_slot: u32,
            planar_view: Option<&'a gfx::TextureView>,
        }
        self.list_group0_pipes.clear();
        let mut prepared_draws: HashMap<u16, Vec<Option<PreparedDraw<'_>>>> =
            HashMap::with_capacity(alive_list_ids.len());
        let mut synced_materials: HashMap<
            (usize, AssetUid, u16),
            (Arc<crate::fileloader::material_v2::ResolvedMaterialV2>, u32),
        > = HashMap::new();
        let mut touched_storage_views: HashSet<u64> = HashSet::new();
        let mut storage_object_slots: HashMap<(u64, u64, Option<u32>), u32> = HashMap::new();
        // A depth prepass must not occlude a surface whose color PSO is still pending.
        let mut pending_surfaces = HashSet::new();

        for &list_id in alive_list_ids {
            let Some(view_idx) = self.list_owners.get(list_id as usize).copied().flatten() else {
                continue;
            };
            let Some(view) = self.views.get(view_idx).and_then(Option::as_ref) else {
                continue;
            };
            let (Some(filter), Some(matched)) =
                (self.system.filter(list_id), self.system.matched(list_id))
            else {
                continue;
            };
            let primary_fwd = is_primary_forward(view, filter);
            let planar_clip = is_planar_capture_forward(view, filter) && !filter.reuse_depth;

            let mut draws = vec![None; matched.refs.len()];
            let mut list_g0_layouts: Vec<(usize, PipelineKey)> = Vec::new();

            // Reserve adjacent storage slots for the direct stream. Only
            // allocation order changes: draws retain ref_idx and pass order.
            // Scattered poses otherwise require one queue write per mover.
            // The first frame allocates these slots before it has a replay
            // key. Waiting for the key strands movers among static slots.
            let separate = self.capture.report.actual == SubmissionMode::Gpu;
            let records = matched.refs.iter().enumerate().filter_map(|(ref_idx, r)| {
                let rec = view.object_records.get(r.object_index as usize)?.as_ref()?;
                Some((ref_idx, r, rec))
            });
            let direct = records.clone().filter(|(_, _, rec)| separate && rec.direct);
            let other = records.filter(|(_, _, rec)| !separate || !rec.direct);
            for (ref_idx, r, rec) in direct.chain(other) {
                let Some(summary) = view.material_summaries.get(&r.material_uid) else {
                    continue;
                };
                let color_format = filter
                    .color_format
                    .or_else(|| primary_fwd.then_some(view.scene_color_format));
                let is_skinned = rec.mesh.prev_vertex_buffer.is_some();
                let Some(mut pkey) = shader_index.resolve_material_pass(
                    &summary.variants,
                    filter.pass_tag,
                    summary.render_state,
                    is_skinned,
                    filter.reuse_depth && !r.transmissive,
                    color_format,
                    filter.depth_format,
                    planar_clip,
                )?
                else {
                    continue;
                };
                if rec.model.determinant() < 0. {
                    pkey.cull = pkey.cull.mirrored();
                }
                let receiver_idx = if primary_fwd { r.planar_index } else { None };
                let mut surface_flags = pack_object_flags(false, false, false, receiver_idx);
                // Bit 3 is full coverage in passes.wesl, also used by glass.
                // Clip on the original alpha, then light surviving pixels as
                // opaque. Keep the same storage key across depth and color.
                if r.alpha_mode == AlphaMode::Mask {
                    surface_flags |= 1 << 3;
                }
                let mut planar_view = receiver_idx
                    .filter(|_| matches!(filter.pass_tag, PassTag::Forward | PassTag::ExtraPass(_)))
                    .and_then(|i| view.planar_color_handles.get(i as usize))
                    .and_then(|&h| resolved.texture_view(h));
                if r.transmissive && filter.pass_tag == PassTag::Forward {
                    if primary_fwd && receiver_idx.is_none() {
                        planar_view = view
                            .opaque_snapshot_handle
                            .and_then(|h| resolved.texture_view(h));
                    }
                    use planar::optics::GlassSource;
                    let source = if planar_view.is_none() {
                        GlassSource::DestinationOnly
                    } else if receiver_idx.is_none() && matched.refs.len() > 1 {
                        GlassSource::LayeredSnapshot
                    } else {
                        GlassSource::Direct
                    };
                    surface_flags |=
                        planar::optics::configure_glass(&mut pkey, r.alpha_mode, source);
                }
                // Do not publish only one side of a selected main/shadow tier
                // while its ordinary PSO is pending in the background cache.
                let prepared = if self.capture.report.actual != SubmissionMode::Legacy
                    && rec.rigid_bounds.is_some()
                {
                    Some(pipeline_cache.get_or_create(device, shaders, pkey, &empty_layout)?)
                } else {
                    pipeline_cache.prepare_draw(device, shaders, pkey, &empty_layout)?
                };
                let Some(pipe) = prepared else {
                    match filter.pass_tag {
                        PassTag::ShadowDepth | PassTag::ShadowMask => {
                            self.incomplete_shadows.insert(view.view_key);
                        }
                        PassTag::ExtraPass(_) | PassTag::Custom(_) => {}
                        _ => {
                            pending_surfaces.insert((
                                view_idx,
                                filter.cull_view,
                                r.object_index,
                                r.submesh_index,
                            ));
                        }
                    }
                    continue;
                };

                if pipe.has_material_group
                    && let Some(shader_entry) =
                        shaders.library.shaders.get(pipe.shader_idx as usize)
                {
                    let sync_key = (view_idx, r.material_uid, pipe.shader_idx);
                    if let std::collections::hash_map::Entry::Vacant(slot_entry) =
                        synced_materials.entry(sync_key)
                    {
                        let synced = if !shader_entry.layout.params.is_empty() {
                            let (_resolved_uid, _ver, asset, qword_offset) = cache
                                .sync_material_v2(
                                    &view.assets,
                                    r.material_uid,
                                    &shader_entry.layout,
                                )?;
                            (asset, qword_offset)
                        } else {
                            let (_resolved_uid, _ver, asset) =
                                GpuResourceCache::resolve_material_asset(
                                    &view.assets,
                                    r.material_uid,
                                )?;
                            (asset, 0u32)
                        };
                        slot_entry.insert(synced);
                    }
                }

                let g0_layout_key = pipe.layout(0).map_or(0usize, |l| l.resource_key());
                let group0_idx = match list_g0_layouts
                    .iter()
                    .position(|(k, _)| *k == g0_layout_key)
                {
                    Some(idx) => idx as u32,
                    None => {
                        let idx = list_g0_layouts.len() as u32;
                        list_g0_layouts.push((g0_layout_key, pkey));
                        idx
                    }
                };
                if touched_storage_views.insert(view.view_key) {
                    object_storages
                        .entry(view.view_key)
                        .or_default()
                        .begin_frame();
                    object_storage_groups
                        .entry(view.view_key)
                        .or_default()
                        .begin_frame();
                }
                // One mesh can combine a mirror, glass, and ordinary submeshes.
                // Distinguish all per-surface flag bits in both storage caches.
                // Separate candidate meshes: light exclusions, vertex flags and
                // previous transform validity may differ between levels.
                let flags = surface_flags
                    | rec
                        .selection
                        .map_or(0, |(_, level)| (1 + u32::from(level)) << 16);
                let variant = (flags != 0).then_some(flags);
                let skey = (view.view_key, r.object_key, variant);
                let object_slot = *storage_object_slots.entry(skey).or_insert_with(|| {
                    if let Some(slot) = self.retained.as_mut() {
                        slot.object_variants
                            .entry(r.object_index as usize)
                            .or_default()
                            .push((variant, surface_flags));
                    }
                    let data = make_object_data(rec, surface_flags);
                    object_storages
                        .get_mut(&view.view_key)
                        .expect("storage initialized")
                        .upsert((r.object_key, variant), &data)
                });
                draws[ref_idx] = Some(PreparedDraw {
                    pkey,
                    group0_idx,
                    object_slot,
                    planar_view,
                });
            }

            if !list_g0_layouts.is_empty() {
                let slot = list_id as usize;
                if self.list_group0_pipes.len() <= slot {
                    self.list_group0_pipes.resize_with(slot + 1, Vec::new);
                }
                self.list_group0_pipes[slot] =
                    list_g0_layouts.into_iter().map(|(_, pkey)| pkey).collect();
            }
            prepared_draws.insert(list_id, draws);
        }

        // Pass 2: Flush dirty ObjectStorage buffers and the single global MaterialHeap once per
        // frame, then resolve reflection-driven @group(1) Material & @group(2) Object BindGroups
        // reusing Pass 1's synced materials and flushed heap buffer (zero redundant sync/flush).
        let heap_binding = cache.flush_material_heap(device)?;
        for view_key in &touched_storage_views {
            object_storages
                .get_mut(view_key)
                .expect("storage initialized")
                .flush_template(
                    device,
                    self.next_key.as_ref().map(retained::Key::pose_owner),
                )?;
        }

        let mut resolved_lists: HashMap<u16, Vec<Option<ResolvedDraw>>> =
            HashMap::with_capacity(alive_list_ids.len());

        for &list_id in alive_list_ids {
            let Some(view_idx) = self.list_owners.get(list_id as usize).copied().flatten() else {
                continue;
            };
            let Some(view) = self.views.get(view_idx).and_then(Option::as_ref) else {
                continue;
            };
            let (Some(filter), Some(matched)) =
                (self.system.filter(list_id), self.system.matched(list_id))
            else {
                continue;
            };
            let Some(draws) = prepared_draws.get(&list_id) else {
                continue;
            };

            let mut out_draws: Vec<Option<ResolvedDraw>> =
                (0..matched.refs.len()).map(|_| None).collect();

            for (ref_idx, r) in matched.refs.iter().enumerate() {
                if !pending_surfaces.is_empty()
                    && pending_surfaces.contains(&(
                        view_idx,
                        filter.cull_view,
                        r.object_index,
                        r.submesh_index,
                    ))
                {
                    continue;
                }
                let Some(PreparedDraw {
                    pkey,
                    group0_idx,
                    object_slot,
                    planar_view,
                }) = draws[ref_idx]
                else {
                    continue;
                };
                let Some(pipe) = pipeline_cache.get(&pkey) else {
                    continue;
                };
                let Some(rec) = view
                    .object_records
                    .get(r.object_index as usize)
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
                // 100% reflection-driven @group(1) Material BindGroup + global MaterialHeap qword offset.
                let (mat_group, material_slot) = if !pipe.has_material_group {
                    let mg = pipe
                        .layout(1)
                        .is_some()
                        .then(|| (empty_bind_group.clone(), 0u32));
                    (mg, 0u32)
                } else {
                    let Some(g1_layout) = pipe.layout(1) else {
                        continue;
                    };
                    let Some(shader_entry) = shaders.library.shaders.get(pipe.shader_idx as usize)
                    else {
                        continue;
                    };
                    let (bg, slot, sort_id) = if let Some((asset, qword_offset)) =
                        synced_materials.get(&(view_idx, r.material_uid, pipe.shader_idx))
                    {
                        cache.material_v2_group_presynced(
                            device,
                            &view.assets,
                            asset,
                            *qword_offset,
                            heap_binding.as_ref(),
                            &shader_entry.layout,
                            g1_layout,
                            pipe.bindings(1),
                        )?
                    } else {
                        cache.material_v2_group(
                            device,
                            &view.assets,
                            r.material_uid,
                            &shader_entry.layout,
                            g1_layout,
                            pipe.bindings(1),
                        )?
                    };
                    (Some((bg, sort_id)), slot)
                };

                // Canonical @group(2) Object Storage BindGroup.
                let Some(g2_layout) = pipe.layout(2) else {
                    continue;
                };
                let (objects_buf, object_slot) =
                    object_storages[&view.view_key].resolve(object_slot);
                let groups = object_storage_groups.entry(view.view_key).or_default();
                let obj_group = match pipe.object_group_kind {
                    ObjectGroupKind::Forward => groups.get_or_create_forward(
                        device,
                        g2_layout,
                        objects_buf,
                        &rec.lightmap_view,
                        planar_view.unwrap_or(&black_view),
                    )?,
                    ObjectGroupKind::Deferred => groups.get_or_create_deferred(
                        device,
                        g2_layout,
                        objects_buf,
                        &rec.lightmap_view,
                    )?,
                    ObjectGroupKind::Minimal | ObjectGroupKind::None => {
                        groups.get_or_create_minimal(device, g2_layout, objects_buf)?
                    }
                };

                let storage_instance =
                    pipe.uses_instance_slot1
                        .then_some(StorageInstance::Pending(DrawInstance {
                            object_index: object_slot,
                            material_index: material_slot,
                        }));
                let stencil_ref = (filter.pass_tag == PassTag::Deferred).then(|| {
                    view.material_summaries
                        .get(&r.material_uid)
                        .map_or(1u8, |s| {
                            (s.variants.capabilities.shading_model as u8) & 0x07
                        })
                });

                let cluster =
                    if self.clusters.enabled && !rec.cluster_disabled && rec.rigid_bounds.is_some()
                    {
                        rec.mesh.allocation.as_ref().and_then(|slice| {
                            let index = r.submesh_index as usize;
                            let tree = slice.sections.get(index)?;
                            // Keep huge single sections on normal indexed instancing.
                            // Hi-Z records contain a 512-bit per-section node mask.
                            if tree.is_empty()
                                || tree.len() > 511
                                || (slice.index - slice.vertex) / 88 > clusters::VERTICES_PER_MESH
                            {
                                return None;
                            }
                            Some(clusters::Input {
                                slice: slice.clone(),
                                model: rec.model,
                                section: index as u32,
                                base: rec.mesh.submeshes[index].base_vertex,
                            })
                        })
                    } else {
                        None
                    };
                out_draws[ref_idx] = Some(ResolvedDraw {
                    cluster,
                    batch: rec.rigid_bounds.map(|(center, extent)| BatchSource {
                        selection: rec.selection,
                        center,
                        extent,
                        alpha: (r.alpha_mode == AlphaMode::Mask) as u8,
                        priority: r.queue_priority,
                    }),
                    pkey,
                    group0_idx,
                    mat_group,
                    obj_group,
                    source_index: r.object_index as usize,
                    storage_instance,
                    stencil_ref,
                });
            }

            resolved_lists.insert(list_id, out_draws);
        }

        // Pass 3: Lock-free parallel build & 64-bit SortKey sorting across all alive lists.
        let views_ref = &self.views;
        let list_owners_ref = &self.list_owners;
        let resolved_lists_ref = &resolved_lists;
        let pipelines_ref: &PipelineCache = pipeline_cache;
        let mode = self.capture.report.actual;
        let page_limit = if mode == SubmissionMode::Gpu {
            submit::capacity(device)
        } else {
            usize::MAX
        };
        let can_reorder = |kind: CullViewKind, filter: &RendererListFilter| {
            mode != SubmissionMode::Legacy
                && matches!(kind, CullViewKind::Primary | CullViewKind::ShadowTile(_))
                && matches!(
                    filter.pass_tag,
                    PassTag::Forward
                        | PassTag::Deferred
                        | PassTag::PreDepth
                        | PassTag::Velocity
                        | PassTag::ShadowDepth
                        | PassTag::ShadowMask
                )
                && matches!(
                    filter.sort_mode,
                    SortMode::PlatformOpaque
                        | SortMode::DepthPrePass
                        | SortMode::Shadow
                        | SortMode::OptimizeState
                )
        };

        self.system.build_alive_lists(
            runner,
            alive_list_ids,
            |list_id: u16, filter: &RendererListFilter, matched: &MatchedDrawList| {
                let Some(view_idx) = list_owners_ref.get(list_id as usize).copied().flatten()
                else {
                    return Ok(CompiledRendererList::default());
                };
                let Some(view) = views_ref.get(view_idx).and_then(Option::as_ref) else {
                    return Ok(CompiledRendererList::default());
                };
                let Some(cull_res) = view.cull.get(filter.cull_view) else {
                    return Ok(CompiledRendererList::default());
                };
                let Some(resolved_draws) = resolved_lists_ref.get(&list_id) else {
                    return Ok(CompiledRendererList::default());
                };
                let frustum = cull_res.frustum;
                // Each matched reference can emit two items. Keep both the draw
                // count and the byte length of the CPU item vector representable.
                let item_limit =
                    (isize::MAX as usize / std::mem::size_of::<DrawItem>()).min(u32::MAX as usize);
                let local_shadow = matches!(cull_res.kind, CullViewKind::ShadowTile(_))
                    && !frustum.orthographic
                    && matched.refs.len() <= item_limit / 2
                    && matches!(filter.pass_tag, PassTag::ShadowDepth | PassTag::ShadowMask);
                let sort_ctx = SortContext {
                    is_tile_based,
                    reuse_depth: filter.reuse_depth,
                    mode: filter.sort_mode,
                };

                let mut out_pipelines: Vec<gfx::GraphicsPipeline> = Vec::new();
                let mut local_pipe_map: HashMap<PipelineKey, u32> = HashMap::new();
                let mut out_mat_groups: Vec<gfx::Bindings> = Vec::new();
                let mut local_mat_map: HashMap<usize, u32> = HashMap::new();
                let mut out_obj_groups: Vec<gfx::Bindings> = Vec::new();
                let mut local_obj_map: HashMap<usize, u32> = HashMap::new();

                let mut items = Vec::with_capacity(matched.refs.len());
                let mut active_shading_models = 0u8;
                for (ref_idx, r) in matched.refs.iter().enumerate() {
                    let Some(rd) = resolved_draws.get(ref_idx).and_then(Option::as_ref) else {
                        continue;
                    };
                    let Some(pipe) = pipelines_ref.get(&rd.pkey) else {
                        continue;
                    };
                    let Some(rec) = view
                        .object_records
                        .get(r.object_index as usize)
                        .and_then(Option::as_ref)
                    else {
                        continue;
                    };
                    let Some(sub) = rec.mesh.submeshes.get(r.submesh_index as usize) else {
                        continue;
                    };
                    let ranges = if local_shadow && let Some(blocks) = &rec.shadow_blocks {
                        let Some(range) = blocks.visible_indices(
                            r.submesh_index as usize,
                            sub,
                            &frustum,
                            rec.model,
                        ) else {
                            continue;
                        };
                        range
                    } else {
                        IndexRanges::single(sub.first_index, sub.index_count)
                    };

                    let pipeline_idx = *local_pipe_map.entry(rd.pkey).or_insert_with(|| {
                        let idx = out_pipelines.len() as u32;
                        out_pipelines.push(pipe.raw.clone());
                        idx
                    });

                    let (material_group_idx, material_sort_id) = if let Some((bg, sort_id)) =
                        rd.mat_group.as_ref()
                    {
                        let idx = *local_mat_map.entry(bg.resource_key()).or_insert_with(|| {
                            let idx = out_mat_groups.len() as u32;
                            out_mat_groups.push(bg.clone());
                            idx
                        });
                        (Some(idx), *sort_id)
                    } else {
                        (None, 0)
                    };

                    let (obj_bg, obj_sort_id) = &rd.obj_group;
                    let object_group_idx = *local_obj_map
                        .entry(obj_bg.resource_key())
                        .or_insert_with(|| {
                            let idx = out_obj_groups.len() as u32;
                            out_obj_groups.push(obj_bg.clone());
                            idx
                        });

                    let sub_center = view
                        .filter_objects
                        .get(r.object_index as usize)
                        .and_then(Option::as_ref)
                        .and_then(|fo| fo.submeshes.get(r.submesh_index as usize))
                        .map(|sm| sm.world_center)
                        .unwrap_or_else(|| {
                            let c = (Vec3::from_array(sub.aabb_min)
                                + Vec3::from_array(sub.aabb_max))
                                * 0.5;
                            rec.model.transform_point3(c).to_array()
                        });
                    let view_depth = frustum.view_depth(sub_center);
                    let sort_key = SortKey::encode(
                        sort_ctx,
                        SortKeyInput {
                            alpha_mode: r.alpha_mode,
                            view_depth,
                            near: frustum.near,
                            far: frustum.far,
                            pipeline_id: pipe.pso_sort_id,
                            material_id: material_sort_id,
                            mesh_id: rec.mesh_sort_id,
                            object_group_id: *obj_sort_id,
                            queue_priority: r.queue_priority,
                            stable_tie_breaker: ref_idx as u32,
                        },
                    );

                    let binding_mode = DrawBindingMode::Storage {
                        first_instance: ref_idx as u32,
                        instance_count: 1,
                    };

                    if let Some(sm_id) = rd.stencil_ref
                        && (1..=7).contains(&sm_id)
                    {
                        active_shading_models |= 1u8 << sm_id;
                    }
                    for (first_index, index_count) in
                        std::iter::once(ranges.first).chain(ranges.second)
                    {
                        items.push(DrawItem {
                            sort_key: sort_key.0,
                            group0_idx: rd.group0_idx,
                            pipeline_idx,
                            material_group_idx,
                            object_group_idx,
                            binding_mode,
                            stencil_ref: rd.stencil_ref,
                            geometry: DrawGeometry::IndexedMesh {
                                offsets: rec
                                    .mesh
                                    .allocation
                                    .as_ref()
                                    .map_or([0; 2], |a| [a.vertex as u64, a.index as u64]),
                                vertex_buffer: rec.mesh.vertex_buffer.clone(),
                                prev_vertex_buffer: pipe
                                    .uses_prev_vertex_slot2
                                    .then(|| rec.mesh.prev_vertex_buffer.clone())
                                    .flatten(),
                                vertex_bytes: rec.mesh.vertex_bytes,
                                index_buffer: rec.mesh.index_buffer.clone(),
                                index_bytes: rec.mesh.index_bytes,
                                first_index,
                                index_count,
                                base_vertex: sub.base_vertex,
                            },
                        });
                    }
                }

                // Entirely reorderable lists use only the final state order.
                // Retain the original sort around all non-reorderable boundaries.
                let final_only = can_reorder(cull_res.kind, filter)
                    && items.len() <= page_limit
                    && resolved_draws.iter().flatten().all(|r| {
                        r.batch.is_some()
                            && matches!(r.storage_instance, Some(StorageInstance::Pending(_)))
                    });
                if !final_only && filter.sort_mode != SortMode::None {
                    items.sort_by_key(|item| item.sort_key);
                }

                Ok(CompiledRendererList {
                    pipelines: out_pipelines,
                    material_groups: out_mat_groups,
                    object_groups: out_obj_groups,
                    draw_instances: None,
                    indirect: Vec::new(),
                    active_shading_models,
                    payload: DrawPayload::Indexed(items),
                })
            },
        )?;

        // Pass 4: Pack Vertex Slot 1 `DrawInstanceBuffer` sequentially in sorted draw order,
        // then coalesce consecutive compatible DrawItems with contiguous instance slots into a
        // single instanced `draw_indexed(..., first..(first + count))` submission.
        let mut storage_lists = Vec::new();
        for &list_id in alive_list_ids {
            let Some(resolved_draws) = resolved_lists.get_mut(&list_id) else {
                continue;
            };
            let Some(&filter) = self.system.filter(list_id) else {
                continue;
            };
            let Some(view_idx) = self.list_owners[list_id as usize] else {
                continue;
            };
            let Some(view) = &self.views[view_idx] else {
                continue;
            };
            let Some(culled) = view.cull.get(filter.cull_view) else {
                continue;
            };
            let occlusion = self
                .hiz
                .views
                .get_mut(&view_idx)
                .filter(|_| culled.kind == CullViewKind::Primary);
            let probe = if let Some(o) = occlusion.as_ref() {
                o.probe(
                    device,
                    pipeline_cache,
                    shaders,
                    shader_index,
                    filter.pass_tag,
                    list_id,
                )?
            } else {
                None
            };
            let late = probe.as_ref().is_some_and(|p| p.late());
            resources.cull_pages.late(late);
            let visibility = if late {
                occlusion.unwrap().later.as_mut().unwrap()
            } else {
                &mut *visibility
            };
            let pass_index = self.capture.report.passes.len();
            let mut report = PassReport {
                view_key: view.view_key,
                view: culled.kind,
                pass: filter.pass_tag,
                queue: filter.queue,
                direct: Default::default(),
                indirect: Default::default(),
                arguments: Vec::new(),
                compact: Vec::new(),
                cluster_batches: 0,
                cluster_pages: 0,
                instance_pages: 0,
                node_visits: 0,
                subtrees_rejected: 0,
                skipped_nodes: 0,
                tested_leaves: 0,
                direct_items: 0,
                supplementary: probe.as_ref().is_some_and(|p| p.supplement()),
            };
            let mode = self.capture.report.actual;
            let Some(compiled) = self.system.compiled_mut(list_id) else {
                continue;
            };
            let DrawPayload::Indexed(items) = &mut compiled.payload;
            let regroup = can_reorder(culled.kind, &filter) && !items.is_empty();
            // A fixed-order draw splits graphics batches but does not have
            // to end a compute page. Keep both ordering and allocation limits.
            let mut original = std::mem::take(items).into_iter();
            let limit = if mode == SubmissionMode::Gpu {
                submit::capacity(device)
            } else {
                usize::MAX
            };
            let mut storage = false;
            use crate::render::driven::resident::{OrderKey, State};
            fn find<'a>(resolved: &'a [Option<ResolvedDraw>], d: &DrawItem) -> &'a ResolvedDraw {
                let DrawBindingMode::Storage { first_instance, .. } = d.binding_mode;
                resolved[first_instance as usize].as_ref().unwrap()
            }
            fn key(resolved: &[Option<ResolvedDraw>], d: &DrawItem) -> State {
                let rd = find(resolved, d);
                let b = rd.batch.unwrap();
                State {
                    alpha: b.alpha,
                    priority: b.priority,
                    group0: d.group0_idx,
                    pipeline: d.pipeline_idx,
                    stencil: d.stencil_ref,
                    material: d.material_group_idx,
                    object: d.object_group_idx,
                    cluster_page: rd
                        .cluster
                        .as_ref()
                        .map(|g| g.slice.page.buffer.resource_key()),
                }
            }
            let begin = compiled.indirect.len();
            let cluster_key = (mode == SubmissionMode::Gpu && regroup && self.clusters.enabled)
                .then(|| shader_index.compute_key("cluster_cull", &[]).ok())
                .flatten();
            let mut pools: Vec<(Option<usize>, Vec<(usize, DrawItem)>)> = Vec::new();
            let mut page_index = std::collections::HashMap::new();
            let mut rank = 0;
            let mut direct_ranks = Vec::new();
            while !original.as_slice().is_empty() {
                let eligible = |item: &DrawItem| {
                    let DrawBindingMode::Storage { first_instance, .. } = item.binding_mode;
                    regroup
                        && resolved_draws[first_instance as usize]
                            .as_ref()
                            .is_some_and(|r| {
                                r.batch.is_some()
                                    && matches!(
                                        r.storage_instance,
                                        Some(StorageInstance::Pending(_))
                                    )
                            })
                };
                let ordered = eligible(&original.as_slice()[0]);
                let indirect = ordered && mode == SubmissionMode::Gpu;
                let n = original
                    .as_slice()
                    .iter()
                    .take(if indirect { limit } else { usize::MAX })
                    .take_while(|d| eligible(d) == ordered)
                    .count();
                ensure(n > 0, "empty instance page")?;
                let mut run: Vec<_> = original.by_ref().take(n).collect();
                if ordered {
                    crate::profile_scope!(crate::profiler::MODULE_CPU, "Submit::StateOrder");
                    let hit = resources.cull_pages.reorder(&mut run, |item| {
                        let DrawGeometry::IndexedMesh {
                            offsets,
                            vertex_buffer,
                            vertex_bytes,
                            prev_vertex_buffer,
                            index_buffer,
                            index_bytes,
                            first_index,
                            index_count,
                            base_vertex,
                        } = &item.geometry;
                        OrderKey {
                            pass_order: item.sort_key,
                            state: key(resolved_draws, item),
                            geometry: (
                                vertex_buffer.resource_key(),
                                *offsets,
                                *vertex_bytes,
                                prev_vertex_buffer.as_ref().map(|b| b.resource_key()),
                                index_buffer.resource_key(),
                                *index_bytes,
                                *first_index,
                                *index_count,
                                *base_vertex,
                            ),
                        }
                    });
                    self.capture.report.order_hits += u32::from(hit);
                }

                if indirect {
                    // A gap in ranks will prevent merging across other pages
                    // or order-sensitive direct draws.
                    let mut source = run.into_iter();
                    while let Some(first) = source.as_slice().first() {
                        let state = key(resolved_draws, first);
                        let count = source
                            .as_slice()
                            .iter()
                            .take_while(|d| key(resolved_draws, d) == state)
                            .count();
                        let ordinary = self.clusters.prefer_instancing
                            && find(resolved_draws, first)
                                .cluster
                                .as_ref()
                                .is_some_and(|g| {
                                    g.slice.sections[g.section as usize].len() == 1
                                        && source.as_slice()[1..count].iter().all(|d| {
                                            find(resolved_draws, d).cluster.as_ref().is_some_and(
                                                |other| {
                                                    Arc::ptr_eq(&g.slice, &other.slice)
                                                        && g.section == other.section
                                                        && g.base == other.base
                                                },
                                            )
                                        })
                                });
                        let page = state
                            .cluster_page
                            .filter(|_| !ordinary && cluster_key.is_some());
                        let idx = *page_index.entry(page).or_insert_with(|| {
                            pools.push((page, Vec::new()));
                            pools.len() - 1
                        });
                        pools[idx].1.extend(
                            source
                                .by_ref()
                                .take(count)
                                .enumerate()
                                .map(|(i, item)| (rank + i, item)),
                        );
                        rank += count;
                    }
                    continue;
                } else {
                    if report.supplementary {
                        // Direct draws belong to the initial pass only. Keep
                        // the ordering boundary even when skipping them.
                        rank += 1;
                        continue;
                    }
                    let mut list_has_storage = false;
                    for item in run.iter_mut() {
                        let DrawBindingMode::Storage {
                            first_instance,
                            instance_count,
                        } = &mut item.binding_mode;
                        let ref_idx = *first_instance as usize;
                        if let Some(inst) = resolved_draws
                            .get_mut(ref_idx)
                            .and_then(Option::as_mut)
                            .and_then(|rd| rd.storage_instance.as_mut())
                        {
                            *first_instance = inst.slot(&mut resources.draw_instances)?;
                            *instance_count = 1;
                            list_has_storage = true;
                        }
                    }
                    if list_has_storage {
                        coalesce_consecutive_draws(&mut run);
                        storage = true;
                    }
                    for item in &run {
                        let DrawGeometry::IndexedMesh { index_count, .. } = item.geometry;
                        let DrawBindingMode::Storage { instance_count, .. } = item.binding_mode;
                        report.direct.record(index_count, instance_count);
                    }
                }
                if mode == SubmissionMode::Gpu && regroup {
                    direct_ranks.extend(rank..rank + run.len());
                    rank += run.len();
                }
                items.extend(run);
            }
            // Compute the pooled pages first, then restore graphics order.
            for (page, items) in pools {
                let mut rest = items.into_iter();
                while !rest.as_slice().is_empty() {
                    let first = &rest.as_slice()[0].1;
                    let remaining = clusters::remaining_output(&self.capture);
                    let eligible = page.is_some() && remaining >= 28;
                    let pull = if eligible {
                        pipeline_cache
                            .cluster_pipeline(
                                device,
                                shaders,
                                find(resolved_draws, first).pkey,
                                &empty_layout,
                            )?
                            .map(|p| (p.raw.clone(), p.layouts[3].clone()))
                    } else {
                        None
                    };
                    let max = if pull.is_some() {
                        let lim = device.indirect_limits().unwrap();
                        (lim.workgroups_per_dimension as usize)
                            .min(clusters::ITEMS_PER_PAGE)
                            // 511 binary nodes have at most 256 leaves.
                            .min(
                                (lim.storage_binding_bytes
                                    .min(device.capabilities().max_buffer_size)
                                    / (32 + 256 * 16)) as usize,
                            )
                            .min(((remaining - 4) / 16) as usize)
                            .min(
                                lim.storage_binding_bytes
                                    .min(device.capabilities().max_buffer_size)
                                    .saturating_sub(96) as usize
                                    / if probe.is_some() { 208 } else { 144 },
                            )
                    } else {
                        usize::MAX
                    };
                    // A compute page may serve multiple Ordered draws. Only pool
                    // candidates that share a geometry buffer. Never merge a
                    // graphics state or cross an unrepresentable pass.
                    let mut states = Vec::new();
                    let n = if let Some((first_pipe, first_layout)) = pull.as_ref() {
                        let mut length = 0;
                        let items = rest.as_slice();
                        while length < items.len().min(max) {
                            let (rank, head) = &items[length];
                            let state = key(resolved_draws, head);
                            let (pipeline, layout) = if length == 0 {
                                (first_pipe.clone(), first_layout.clone())
                            } else {
                                let Some(p) = pipeline_cache.cluster_pipeline(
                                    device,
                                    shaders,
                                    find(resolved_draws, head).pkey,
                                    &empty_layout,
                                )?
                                else {
                                    break;
                                };
                                (p.raw.clone(), p.layouts[3].clone())
                            };
                            let count = items[length..]
                                .iter()
                                .take(max - length)
                                .enumerate()
                                .take_while(|(i, (order, d))| {
                                    *order == rank + *i && key(resolved_draws, d) == state
                                })
                                .count();
                            states.push((length..length + count, pipeline, layout));
                            length += count;
                        }
                        length
                    } else {
                        // If only this state lacks a pulling pipeline,
                        // leave later states eligible on the same page.
                        if eligible {
                            let state = key(resolved_draws, first);
                            rest.as_slice()
                                .iter()
                                .take(limit)
                                .take_while(|(_, d)| key(resolved_draws, d) == state)
                                .count()
                        } else {
                            rest.as_slice().len().min(limit)
                        }
                    };
                    ensure(n > 0, "empty cluster candidate page")?;
                    if pull.is_none() {
                        report.instance_pages += 1;
                        self.capture.report.instance_only_items += n as u64;
                    }
                    let (ranks, mut run): (Vec<_>, Vec<_>) = rest.by_ref().take(n).unzip();
                    let mut inputs = Vec::new();
                    let mut candidates = Vec::with_capacity(run.len());
                    for item in run.iter_mut() {
                        let DrawBindingMode::Storage { first_instance, .. } =
                            &mut item.binding_mode;
                        let rd = resolved_draws[*first_instance as usize].as_ref().unwrap();
                        let Some(StorageInstance::Pending(ids)) = rd.storage_instance.as_ref()
                        else {
                            unreachable!()
                        };
                        let batch = rd.batch.unwrap();
                        if pull.is_some() {
                            inputs.push(rd.cluster.clone().unwrap());
                        }
                        *first_instance = candidates.len() as u32;
                        candidates.push(submit::Candidate {
                            ids: *ids,
                            source_index: rd.source_index,
                            velocity: filter.pass_tag == PassTag::Velocity,
                            selection: batch.selection,
                            center: batch.center,
                            extent: batch.extent,
                        });
                    }
                    let mut graphics = Vec::new();
                    if pull.is_some() {
                        let mut joined = Vec::with_capacity(run.len());
                        let mut source = run.into_iter();
                        for (items, pipeline, layout) in states {
                            let mut part: Vec<_> = source.by_ref().take(items.len()).collect();
                            coalesce_consecutive_draws(&mut part);
                            let start = joined.len();
                            joined.extend(part);
                            graphics.push(clusters::Batch {
                                draws: start..joined.len(),
                                pipeline,
                                layout,
                            });
                        }
                        run = joined;
                    } else {
                        // A gap in ranks means other pages will draw in
                        // between. Don't merge those instances.
                        let mut merged = Vec::with_capacity(run.len());
                        let mut offset = 0;
                        let mut source = run.into_iter();
                        while offset < ranks.len() {
                            let mut count = 1;
                            while offset + count < ranks.len()
                                && ranks[offset + count] == ranks[offset] + count
                            {
                                count += 1;
                            }
                            let mut part: Vec<_> = source.by_ref().take(count).collect();
                            coalesce_consecutive_draws(&mut part);
                            merged.extend(part);
                            offset += count;
                        }
                        run = merged;
                    }

                    let start = 0;
                    let original_rank = |draw: &DrawItem| {
                        let DrawBindingMode::Storage { first_instance, .. } = draw.binding_mode;
                        ranks[first_instance as usize]
                    };
                    if pull.is_some() {
                        let key = shader_index.compute_key("cluster_cull", &[])?;
                        let pipeline = pipeline_cache.get_or_build_compute(device, shaders, key)?;
                        let groups = clusters::encode(
                            device,
                            visibility,
                            resources,
                            pipeline,
                            &graphics,
                            &culled.frustum,
                            &candidates,
                            &inputs,
                            &run,
                            start,
                            &mut self.capture,
                            pass_index,
                            self.selected.as_ref(),
                            self.clusters,
                            probe.as_ref(),
                        )?;
                        for mut list in groups {
                            list.batches.start = original_rank(&list.draws[0]);
                            compiled.indirect.push(list);
                        }
                    } else {
                        let key = shader_index.compute_key("instance_cull", &[])?;
                        let pipeline = pipeline_cache.get_or_build_compute(device, shaders, key)?;
                        let list = submit::encode(
                            device,
                            visibility,
                            pipeline,
                            &culled.frustum,
                            &candidates,
                            &run,
                            start,
                            &mut self.capture,
                            pass_index,
                            self.selected.as_ref(),
                            resources,
                            probe.as_ref(),
                        )?;
                        for (cmd, draw) in list.draws.into_iter().enumerate() {
                            let rank = original_rank(&draw);
                            compiled.indirect.push(submit::IndirectList {
                                batches: rank..rank + 1,
                                draws: vec![draw],
                                first_command: cmd as u32,
                                cluster: None,
                                commands: list.commands.clone(),
                                visible: list.visible.clone(),
                            });
                        }
                    }
                }
            }
            let pages = &mut compiled.indirect[begin..];
            pages.sort_unstable_by_key(|p| p.batches.start);
            let mut preceding = 0;
            for list in pages {
                let start = preceding + direct_ranks.partition_point(|&r| r < list.batches.start);
                list.batches = start..start + list.draws.len();
                preceding += list.draws.len();
            }
            report.direct_items = items.len();
            if storage {
                storage_lists.push(list_id);
            }
            self.capture.report.passes.push(report);
        }
        if let Some((inst_buf, inst_bytes)) = resources.draw_instances.flush(device)? {
            for list_id in storage_lists {
                if let Some(compiled) = self.system.compiled_mut(list_id) {
                    compiled.draw_instances = Some((inst_buf.clone(), inst_bytes));
                }
            }
        }

        Ok(())
    }
}

fn can_coalesce_draws(a: &DrawItem, b: &DrawItem) -> bool {
    if a.group0_idx != b.group0_idx
        || a.pipeline_idx != b.pipeline_idx
        || a.stencil_ref != b.stencil_ref
        || a.material_group_idx != b.material_group_idx
        || a.object_group_idx != b.object_group_idx
    {
        return false;
    }
    let (
        DrawBindingMode::Storage {
            first_instance: a_first,
            instance_count: a_count,
        },
        DrawBindingMode::Storage {
            first_instance: b_first,
            instance_count: b_count,
        },
    ) = (a.binding_mode, b.binding_mode);
    if b_first != a_first.saturating_add(a_count) || a_count.checked_add(b_count).is_none() {
        return false;
    }
    match (&a.geometry, &b.geometry) {
        (
            DrawGeometry::IndexedMesh {
                offsets: ao,
                vertex_buffer: avb,
                vertex_bytes: avlen,
                prev_vertex_buffer: apvb,
                index_buffer: aib,
                index_bytes: ailen,
                first_index: afi,
                index_count: aic,
                base_vertex: abv,
            },
            DrawGeometry::IndexedMesh {
                offsets: bo,
                vertex_buffer: bvb,
                vertex_bytes: bvlen,
                prev_vertex_buffer: bpvb,
                index_buffer: bib,
                index_bytes: bilen,
                first_index: bfi,
                index_count: bic,
                base_vertex: bbv,
            },
        ) => {
            ao == bo
                && avb.same_resource(bvb)
                && avlen == bvlen
                && match (apvb, bpvb) {
                    (None, None) => true,
                    (Some(x), Some(y)) => x.same_resource(y),
                    _ => false,
                }
                && aib.same_resource(bib)
                && ailen == bilen
                && afi == bfi
                && aic == bic
                && abv == bbv
        }
    }
}

fn coalesce_consecutive_draws(items: &mut Vec<DrawItem>) {
    if items.len() <= 1 {
        return;
    }
    let mut write = 0usize;
    for read in 1..items.len() {
        if can_coalesce_draws(&items[write], &items[read]) {
            let DrawBindingMode::Storage {
                instance_count: add_count,
                ..
            } = items[read].binding_mode;
            let DrawBindingMode::Storage { instance_count, .. } = &mut items[write].binding_mode;
            *instance_count += add_count;
        } else {
            write += 1;
            if write != read {
                items.swap(write, read);
            }
        }
    }
    items.truncate(write + 1);
}

#[cfg(test)]
mod shadow_instance_tests {
    use super::*;

    #[test]
    fn split_ranges_reuse_one_slot_even_when_interleaved_after_sorting() {
        let mut buf = DrawInstanceBuffer::new();
        let mut first = StorageInstance::Pending(DrawInstance {
            object_index: 15,
            material_index: 9,
        });
        let mut second = StorageInstance::Pending(DrawInstance {
            object_index: 27,
            material_index: 5,
        });
        assert_eq!(buf.push(DrawInstance::default()).unwrap(), 0);
        assert_eq!(first.slot(&mut buf).unwrap(), 1);
        assert_eq!(second.slot(&mut buf).unwrap(), 2);
        assert_eq!(first.slot(&mut buf).unwrap(), 1);
        assert_eq!(second.slot(&mut buf).unwrap(), 2);
        assert_eq!(buf.used_instances(), 3);
    }
}
