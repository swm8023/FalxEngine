//! Frame-level `FrameRendererLists` managing two-stage early coarse culling, visible-union
//! object preparation, Setup filter registration, and Post-Cull parallel SRP-Batcher 2.0 compilation.

use super::queue::MaterialSummary;
use super::view_pass::{self, ViewPassResources};
use super::{PreparedMesh, excluded_lights};
use crate::fileloader::{
    cooked::{AlphaMode, CookedTextureDimension},
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3};
use crate::render::draw_resources::DrawResources;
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

struct ViewObjectRecord {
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
    pkey: PipelineKey,
    mat_group: Option<(gfx::Bindings, u32)>,
    obj_group: (gfx::Bindings, u32),
    storage_instance: Option<StorageInstance>,
    stencil_ref: Option<u8>,
}

/// Coordinates all `RendererList` instances across every view in a RenderGraph frame.
#[derive(Default)]
pub struct FrameRendererLists {
    pub system: RendererListSystem,
    views: Vec<Option<ViewSceneContext>>,
    list_owners: Vec<Option<usize>>,
    list_group0_pipe: Vec<Option<PipelineKey>>,
    pub(crate) incomplete_shadows: HashSet<u64>,
}

impl FrameRendererLists {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn group0_pipe(&self, list_id: u16) -> Option<PipelineKey> {
        self.list_group0_pipe
            .get(list_id as usize)
            .copied()
            .flatten()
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
        let mut cull_objects = Vec::with_capacity(pass.objects.len());
        for (obj_idx, obj) in pass.objects.iter().enumerate() {
            let Some(prepared) = meshes[obj_idx].as_ref() else {
                continue;
            };
            // The scene snapshot can still carry the bind-pose box. The
            // prepared bounds correspond to the actual vertex stream.
            cull_objects.push(CullObjectMeta {
                object_index: obj_idx as u32,
                object_key: obj.object_key,
                world_center: prepared.world_center.to_array(),
                world_extent: prepared.world_extent.to_array(),
                cullable: prepared.cullable,
                cast_shadow: obj.cast_shadow,
                render_layer_mask: obj.render_layer_mask,
                model: obj.model,
                local_aabb_min: prepared.mesh.aabb_min,
                local_aabb_max: prepared.mesh.aabb_max,
            });
        }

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
        let dirty_local_shadows = shadow_frustums.iter().any(|f| !f.orthographic);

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
        let mut mesh_id_map: HashMap<usize, u32> = HashMap::new();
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
                    submesh_index: sub_idx as u16,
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
            let vb_key = prepared.mesh.vertex_buffer.resource_key();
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
                submeshes,
            });
            // Fine index blocks are built from bind-pose triangles only.
            let shadow_blocks = if dirty_local_shadows
                && obj.cast_shadow
                && prepared.cullable
                && prepared.mesh.prev_vertex_buffer.is_none()
            {
                cache.shadow_blocks(obj.mesh.uid, &prepared.mesh)
            } else {
                None
            };
            object_records[obj_idx] = Some(ViewObjectRecord {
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

    fn match_list(&self, view_idx: usize, filter: &RendererListFilter) -> MatchedDrawList {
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
        let mut matched = self.match_list(view_idx, &filter);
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
        if alive_list_ids.is_empty() {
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

        let make_object_data = |rec: &ViewObjectRecord, surface_flags: u32| ObjectUniformData {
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
        };

        // Pass 1: On-demand PSO resolution + persistent ObjectStorage upsert.
        #[derive(Clone, Copy)]
        struct PreparedDraw<'a> {
            pkey: PipelineKey,
            object_slot: u32,
            planar_view: Option<&'a gfx::TextureView>,
        }
        self.list_group0_pipe.clear();
        let mut prepared_draws: HashMap<u16, Vec<Option<PreparedDraw<'_>>>> =
            HashMap::with_capacity(alive_list_ids.len());
        let mut touched_storage_views: HashSet<u64> = HashSet::new();
        let mut storage_object_slots: HashMap<(u64, u64, Option<u16>), u32> = HashMap::new();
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
            let mut first_g0_pipe: Option<PipelineKey> = None;

            for (ref_idx, r) in matched.refs.iter().enumerate() {
                let Some(rec) = view
                    .object_records
                    .get(r.object_index as usize)
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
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
                let receiver_idx = if primary_fwd { r.planar_index } else { None };
                let mut surface_flags = pack_object_flags(false, false, false, receiver_idx);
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
                let Some(pipe) =
                    pipeline_cache.prepare_draw(device, shaders, pkey, &empty_layout)?
                else {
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
                    && !shader_entry.layout.params.is_empty()
                {
                    let _ = cache.sync_material_v2(
                        &view.assets,
                        r.material_uid,
                        &shader_entry.layout,
                    )?;
                }

                if first_g0_pipe.is_none() {
                    first_g0_pipe = Some(pkey);
                }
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
                let variant = (surface_flags != 0).then_some(surface_flags as u16);
                let skey = (view.view_key, r.object_key, variant);
                let object_slot = *storage_object_slots.entry(skey).or_insert_with(|| {
                    let data = make_object_data(rec, surface_flags);
                    object_storages
                        .get_mut(&view.view_key)
                        .expect("storage initialized")
                        .upsert((r.object_key, variant), &data)
                });
                draws[ref_idx] = Some(PreparedDraw {
                    pkey,
                    object_slot,
                    planar_view,
                });
            }

            if let Some(g0) = first_g0_pipe {
                let slot = list_id as usize;
                if self.list_group0_pipe.len() <= slot {
                    self.list_group0_pipe.resize(slot + 1, None);
                }
                self.list_group0_pipe[slot] = Some(g0);
            }
            prepared_draws.insert(list_id, draws);
        }

        // Pass 2: Flush dirty ObjectStorage buffers and the single global MaterialHeap once per
        // frame, then resolve reflection-driven @group(1) Material & @group(2) Object BindGroups.
        let _ = cache.flush_material_heap(device)?;
        let mut view_storage_bufs: HashMap<u64, gfx::Buffer> =
            HashMap::with_capacity(touched_storage_views.len());
        for &view_key in &touched_storage_views {
            if let Some(storage) = object_storages.get_mut(&view_key)
                && let Some(buf) = storage.flush(device)?
            {
                view_storage_bufs.insert(view_key, buf);
            }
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
                    let (bg, slot, sort_id) = cache.material_v2_group(
                        device,
                        &view.assets,
                        r.material_uid,
                        &shader_entry.layout,
                        g1_layout,
                        pipe.bindings(1),
                    )?;
                    (Some((bg, sort_id)), slot)
                };

                // Canonical @group(2) Object Storage BindGroup.
                let Some(g2_layout) = pipe.layout(2) else {
                    continue;
                };
                let Some(objects_buf) = view_storage_bufs.get(&view.view_key) else {
                    continue;
                };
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

                out_draws[ref_idx] = Some(ResolvedDraw {
                    pkey,
                    mat_group,
                    obj_group,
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
                let mut local_pipe_map: HashMap<PipelineKey, u16> = HashMap::new();
                let mut out_mat_groups: Vec<gfx::Bindings> = Vec::new();
                let mut local_mat_map: HashMap<usize, u16> = HashMap::new();
                let mut out_obj_groups: Vec<gfx::Bindings> = Vec::new();
                let mut local_obj_map: HashMap<usize, u16> = HashMap::new();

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
                        let idx = out_pipelines.len() as u16;
                        out_pipelines.push(pipe.raw.clone());
                        idx
                    });

                    let (material_group_idx, material_sort_id) = if let Some((bg, sort_id)) =
                        rd.mat_group.as_ref()
                    {
                        let idx = *local_mat_map.entry(bg.resource_key()).or_insert_with(|| {
                            let idx = out_mat_groups.len() as u16;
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
                            let idx = out_obj_groups.len() as u16;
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
                        instance_slot: ref_idx as u32,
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
                            pipeline_idx,
                            material_group_idx,
                            object_group_idx,
                            binding_mode,
                            stencil_ref: rd.stencil_ref,
                            geometry: DrawGeometry::IndexedMesh {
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

                if filter.sort_mode != SortMode::None {
                    items.sort_unstable_by_key(|item| item.sort_key);
                }

                Ok(CompiledRendererList {
                    pipelines: out_pipelines,
                    material_groups: out_mat_groups,
                    object_groups: out_obj_groups,
                    draw_instances: None,
                    active_shading_models,
                    payload: DrawPayload::Indexed(items),
                })
            },
        )?;

        // Pass 4: Pack Vertex Slot 1 `DrawInstanceBuffer` sequentially in sorted draw order.
        let mut storage_lists = Vec::new();
        for &list_id in alive_list_ids {
            let Some(resolved_draws) = resolved_lists.get_mut(&list_id) else {
                continue;
            };
            let Some(compiled) = self.system.compiled_mut(list_id) else {
                continue;
            };
            let DrawPayload::Indexed(items) = &mut compiled.payload;
            let mut list_has_storage = false;
            for item in items.iter_mut() {
                if let DrawBindingMode::Storage { instance_slot } = &mut item.binding_mode {
                    let ref_idx = *instance_slot as usize;
                    if let Some(inst) = resolved_draws
                        .get_mut(ref_idx)
                        .and_then(Option::as_mut)
                        .and_then(|rd| rd.storage_instance.as_mut())
                    {
                        *instance_slot = inst.slot(&mut resources.draw_instances)?;
                        list_has_storage = true;
                    }
                }
            }
            if list_has_storage {
                storage_lists.push(list_id);
            }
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
