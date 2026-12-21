//! Frame-level `FrameRendererLists` managing two-stage early coarse culling, visible-union
//! object preparation, Setup filter registration, and Post-Cull parallel SRP-Batcher compilation.

use super::queue::MaterialSummary;
use super::view_pass;
use super::*;
use crate::fileloader::shader::{MaterialAbi, ObjectAbi};
use crate::render::features::{PbrShaders, PipelineCache, ShaderIndex};
use crate::render::graph::{RenderGraph, RgResolvedResources};
use crate::render::scene_draw::{
    CompiledRendererList, CullFrustum, CullObjectMeta, CullViewKind, DrawBindingMode, DrawGeometry,
    DrawInstance, DrawItem, DrawPayload, FilterObjectMeta, FilterSubmeshMeta, MatchedDrawList,
    ObjectStorageBindGroupCache, ObjectUniformData, ParallelRunner, PassTag,
    PersistentObjectStorage, RegisteredRendererList, RendererListFilter, RendererListSystem,
    SortContext, SortKey, SortKeyInput, SortMode, ViewCull, filter_visible_draws,
};
use crate::scene::AssetStore;
use std::collections::{HashMap, HashSet};

struct ViewObjectRecord {
    mesh: SharedGpuMesh,
    standard_vertices: bool,
    model: Mat4,
    normal_to_world: Mat4,
    previous_model: Mat4,
    has_previous: bool,
    lightmap_uv: [f32; 4],
    lighting: [f32; 4],
    lightmap_view: gfx::TextureView,
    mesh_sort_id: u32,
}

struct ViewSceneContext {
    view_key: u64,
    cull: ViewCull,
    filter_objects: Vec<Option<FilterObjectMeta>>,
    object_records: Vec<Option<ViewObjectRecord>>,
    material_summaries: HashMap<AssetUid, MaterialSummary>,
    forward_only: HashSet<AssetUid>,
    layered: HashSet<AssetUid>,
    excess_mirrors: bool,
    planar_receivers: Vec<([f32; 4], [f32; 4])>,
    planar_color_handles: Vec<RgHandle<TextureTag>>,
    opaque_snapshot_handle: Option<RgHandle<TextureTag>>,
    assets: AssetStore,
}

struct ResolvedDraw {
    pkey: PipelineKey,
    mat_group: Option<(gfx::Bindings, u32)>,
    obj_group: (gfx::Bindings, u32),
    storage_instance: Option<DrawInstance>,
    legacy_object_offset: u32,
}

/// Coordinates all `RendererList` instances across every view in a RenderGraph frame.
#[derive(Default)]
pub struct FrameRendererLists {
    pub system: RendererListSystem,
    /// Material and object storage referenced by the GBuffer's persistent slot IDs.
    pub(super) surfaces: HashMap<usize, (gfx::Buffer, gfx::Buffer)>,
    views: Vec<Option<ViewSceneContext>>,
    list_owners: Vec<Option<usize>>,
    list_group0_pipe: Vec<Option<PipelineKey>>,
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
        layered: HashSet<AssetUid>,
        lenses: &[planar::optics::Lens],
        size: [u32; 2],
        shadow_size: u32,
        lights: &PackedLights,
        view_proj: Mat4,
        prev_post: Option<&post::ViewPostState>,
        post_plan: Option<&post::ViewPostPlan>,
        shadow_update: Option<&mut shadow::Update>,
        enable_planar: bool,
        custom_vertices: bool,
        animation_seconds: f32,
        scene: &mut SceneTextures,
    ) -> Result<(planar::Captures, ViewPassResources)> {
        // 1. Build dense coarse-culling object table from cached world AABBs.
        let mut cull_objects = Vec::with_capacity(pass.objects.len());
        for (obj_idx, obj) in pass.objects.iter().enumerate() {
            let Some(prepared) = meshes[obj_idx].as_ref() else {
                continue;
            };
            let cullable = prepared.static_vertices;
            let (world_center, world_extent) = if obj.bounds_valid {
                (obj.world_center, obj.world_extent)
            } else {
                (
                    prepared.world_center.to_array(),
                    prepared.world_extent.to_array(),
                )
            };
            cull_objects.push(CullObjectMeta {
                object_index: obj_idx as u32,
                object_key: obj.object_key,
                world_center,
                world_extent,
                cullable,
                cast_shadow: obj.cast_shadow,
                render_layer_mask: obj.render_layer_mask,
                model: obj.model,
                local_aabb_min: prepared.mesh.aabb_min,
                local_aabb_max: prepared.mesh.aabb_max,
            });
        }

        // 2. Stage 1 coarse culling: Primary + (only if dirty) Shadow tiles.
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

        let mut view_cull = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewCull::Stage1");
            ViewCull::stage1(runner, &cull_objects, primary_frustum, &shadow_frustums)
        };
        if let Some(update) = shadow_update {
            for (i, tile) in update.tiles.iter_mut().enumerate() {
                tile.cull_view_id = view_cull.shadow_tile_id(i as u16);
            }
        }

        // 3. Stage 2 coarse culling: derive Planar captures strictly from primary-visible objects.
        let mut captures = if enable_planar {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewCull::Stage2Planar");
            let primary_visible = view_cull
                .primary()
                .map(|r| r.visible_objects.as_slice())
                .unwrap_or(&[]);
            let mut caps =
                planar::prepare_captures(pass, view_proj, size, lenses, Some(primary_visible));
            if !caps.views.is_empty() {
                let descs = planar::stage2_cull_descs(&caps, pass.camera.near, pass.camera.far);
                let ids = view_cull.append_views(runner, &cull_objects, &descs);
                planar::assign_stage2_cull_ids(&mut caps, &ids);
                scene.planar_colors = planar::allocate_planar_handles(graph, &mut caps);
            }
            caps
        } else {
            planar::Captures::default()
        };

        let clip_depth = !custom_vertices
            && (pass.post_process.enabled() || !captures.surfaces.is_empty() || scene.reuse_depth)
            && shader_index.planar_depth_key().is_some();

        // 4. Build FilterObjectMeta and ViewObjectRecord STRICTLY for the Stage 1 + Stage 2
        //    visible object union — frustum-culled objects perform zero submesh/light/lightmap work.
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
                let summary = material_summaries
                    .get(&mat_uid)
                    .copied()
                    .unwrap_or(MaterialSummary {
                        shader_uid: builtin_uids::lit_shader(),
                        use_base_color_texture: false,
                        alpha_mode: AlphaMode::Opaque,
                        double_sided: false,
                        transmissive: false,
                    });
                let lens_idx = captures.lenses.get(&(obj.object_key, sub_idx)).copied();
                let planar_index = if summary.transmissive {
                    lens_idx
                } else {
                    surface_idx
                }
                .map(|i| i as u16);
                let local_center =
                    (Vec3::from_array(sub.aabb_min) + Vec3::from_array(sub.aabb_max)) * 0.5;
                let world_center = obj.model.transform_point3(local_center).to_array();
                submeshes.push(FilterSubmeshMeta {
                    submesh_index: sub_idx as u16,
                    material_uid: mat_uid,
                    alpha_mode: summary.alpha_mode,
                    transmissive: summary.transmissive,
                    double_sided: summary.double_sided,
                    planar_index,
                    queue_priority: 0,
                    aabb_min: sub.aabb_min,
                    aabb_max: sub.aabb_max,
                    world_center,
                });
            }

            let map = obj.lightmap.filter(|m| {
                m.baked_model
                    .is_none_or(|a| obj.model.abs_diff_eq(Mat4::from_cols_array(&a), 0.0001))
            });
            let mut lightmap_view = default_white.clone();
            let mut scale = 0.0_f32;
            if let Some(m) = map
                && m.scale > 0.
                && let Some(texture) = cache.texture_by_uid(device, &pass.assets, m.texture)?
            {
                lightmap_view = texture.view.clone();
                scale = m.scale;
            }
            let excluded = if prepared.static_vertices {
                excluded_lights(prepared.world_center, prepared.world_extent, &lights.punctual)
            } else {
                0
            };
            let prev_model = post::previous_model(prev_post, pass, size, obj);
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
                cullable: prepared.static_vertices,
                submeshes,
            });
            object_records[obj_idx] = Some(ViewObjectRecord {
                mesh: prepared.mesh.clone(),
                standard_vertices: prepared.standard_vertices,
                model: obj.model,
                normal_to_world: obj.normal_to_world,
                previous_model: prev_model.unwrap_or(obj.model),
                has_previous: prev_model.is_some(),
                lightmap_uv: map.map_or([0.0; 4], |m| m.uv_transform),
                lighting: [
                    scale,
                    u8::from(obj.receive_shadow) as f32,
                    (excluded & 0xffff) as f32,
                    (excluded >> 16) as f32,
                ],
                lightmap_view,
                mesh_sort_id,
            });
        }

        // 5. Build Pass-level Group 0 resources (View uniform, IBL, Skybox, Planar captures).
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
        )?;

        if self.views.len() <= view_idx {
            self.views.resize_with(view_idx + 1, || None);
        }
        self.views[view_idx] = Some(ViewSceneContext {
            view_key: pass.view_key,
            cull: view_cull,
            filter_objects,
            object_records,
            material_summaries,
            forward_only,
            layered,
            excess_mirrors: captures.surfaces.values().any(|&i| i >= tiles::MAX_MIRRORS),
            planar_receivers,
            planar_color_handles: scene.planar_colors.clone(),
            opaque_snapshot_handle: None,
            assets: pass.assets.clone(),
        });
        let _ = &mut captures;
        Ok((captures, view_pass_res))
    }

    /// Setup-time filter matching against the view's precomputed `ViewCull` result.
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

    /// Select the same MRT count for both fields of a diverging lens.
    pub(in crate::render::features) fn needs_layers(
        &self,
        idx: usize,
        cameras: &[CullViewId],
    ) -> bool {
        let Some(view) = self.views.get(idx).and_then(Option::as_ref) else {
            return false;
        };
        !view.layered.is_empty()
            && cameras
                .iter()
                .filter_map(|&id| view.cull.get(id))
                .any(|cull| {
                    cull.visible_objects
                        .iter()
                        .filter_map(|&i| view.filter_objects[i as usize].as_ref())
                        .flat_map(|obj| &obj.submeshes)
                        .any(|s| view.layered.contains(&s.material_uid))
                })
    }

    /// Partition the visible opaque queue once. Each draw shades exactly once,
    /// including a receiver beyond the resolve's fixed set of mirror bindings.
    pub(in crate::render::features) fn register_opaque(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        name: &str,
        filter: RendererListFilter,
        deferred: bool,
        layered: bool,
    ) -> (RegisteredRendererList, Option<RegisteredRendererList>) {
        let mut matched = self.match_list(view_idx, &filter);
        let mut extra = MatchedDrawList::default();
        if deferred && let Some(view) = self.views.get(view_idx).and_then(Option::as_ref) {
            let primary = filter.cull_view == CullViewId::PRIMARY;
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
            filter.with_deferred(deferred, layered),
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

    /// Post-cull SRP-Batcher compilation executed strictly for surviving non-empty renderer lists:
    /// 1. Resolves PSOs on demand via `PipelineCache::get_or_create`, upserts persistent Storage
    ///    object slots (dirty-only diff), and allocates LegacyUniform slab entries only if needed.
    /// 2. Flushes dirty object/material storage ranges and resolves shared `@group(1)` & `@group(2)`
    ///    BindGroups into lock-free read-only tables.
    /// 3. Builds & sorts every surviving `CompiledRendererList` via the persistent `ParallelRunner`.
    /// 4. Packs sorted Storage `DrawInstance` records into Vertex Buffer Slot 1 in one GPU upload.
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
            matches!(filter.pass_tag, PassTag::Forward | PassTag::Deferred { .. })
                && cull_kind_of(view, filter) == Some(CullViewKind::Primary)
        };
        let is_planar_capture_forward =
            |view: &ViewSceneContext, filter: &RendererListFilter| -> bool {
                filter.pass_tag == PassTag::Forward
                    && matches!(
                        cull_kind_of(view, filter),
                        Some(CullViewKind::PlanarCapture(_) | CullViewKind::PlanarDiverging(_))
                    )
            };

        let make_object_data =
            |view: &ViewSceneContext, rec: &ViewObjectRecord, receiver_idx: Option<u16>| {
                let (planar_plane, planar_tr) = receiver_idx
                    .and_then(|pi| view.planar_receivers.get(pi as usize).copied())
                    .unwrap_or(([0.0; 4], [0.0; 4]));
                ObjectUniformData {
                    model: rec.model,
                    normal_to_world: rec.normal_to_world,
                    lightmap_uv: rec.lightmap_uv,
                    lighting: rec.lighting,
                    previous_model: rec.previous_model,
                    flags: [
                        u8::from(rec.has_previous) as f32,
                        u8::from(rec.standard_vertices) as f32,
                        0.0,
                        receiver_idx.unwrap_or_default() as f32,
                    ],
                    planar_receiver_plane: planar_plane,
                    planar_receiver_transform: planar_tr,
                }
            };

        // Pass 1: On-demand PSO resolution + persistent Storage upsert + lazy LegacyUniform packing.
        self.list_group0_pipe.clear();
        let mut draw_pkeys: HashMap<u16, Vec<Option<PipelineKey>>> =
            HashMap::with_capacity(alive_list_ids.len());
        let mut touched_storage_views: HashSet<u64> = HashSet::new();
        let mut storage_object_slots: HashMap<(u64, u64, Option<u16>), u32> = HashMap::new();
        let mut legacy_slab_offsets: HashMap<(usize, u32, Option<u16>), u32> = HashMap::new();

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

            let mut list_pkeys = vec![None; matched.refs.len()];
            let mut first_g0_pipe: Option<PipelineKey> = None;

            for (ref_idx, r) in matched.refs.iter().enumerate() {
                let summary = view
                    .material_summaries
                    .get(&r.material_uid)
                    .copied()
                    .unwrap_or(MaterialSummary {
                        shader_uid: builtin_uids::lit_shader(),
                        use_base_color_texture: false,
                        alpha_mode: r.alpha_mode,
                        double_sided: r.double_sided,
                        transmissive: r.transmissive,
                    });
                let Some(pkey) = shader_index.resolve_pass(
                    summary.shader_uid,
                    filter.pass_tag,
                    summary.use_base_color_texture,
                    summary.alpha_mode,
                    summary.double_sided,
                    filter.reuse_depth,
                    filter.color_format,
                    filter.depth_format,
                    planar_clip,
                )?
                else {
                    continue;
                };
                let pipe =
                    pipeline_cache.get_or_create(device, shaders, pkey, &empty_layout)?;
                let obj_abi = pipe.object_abi;

                if first_g0_pipe.is_none() {
                    first_g0_pipe = Some(pkey);
                }
                list_pkeys[ref_idx] = Some(pkey);

                let Some(rec) = view
                    .object_records
                    .get(r.object_index as usize)
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
                let receiver_idx = if primary_fwd { r.planar_index } else { None };
                match obj_abi {
                    ObjectAbi::StorageForward
                    | ObjectAbi::StorageDeferred
                    | ObjectAbi::StorageMinimal => {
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
                        let skey = (view.view_key, r.object_key, receiver_idx);
                        if !storage_object_slots.contains_key(&skey) {
                            let data = make_object_data(view, rec, receiver_idx);
                            let slot = object_storages
                                .get_mut(&view.view_key)
                                .expect("storage initialized")
                                .upsert((r.object_key, receiver_idx), &data);
                            storage_object_slots.insert(skey, slot);
                        }
                    }
                    ObjectAbi::LegacyUniform => {
                        let lkey = (view_idx, r.object_index, receiver_idx);
                        if !legacy_slab_offsets.contains_key(&lkey) {
                            let data = make_object_data(view, rec, receiver_idx);
                            let offset = resources.object_slab.push(&data)?;
                            legacy_slab_offsets.insert(lkey, offset);
                        }
                    }
                }
            }

            if let Some(g0) = first_g0_pipe {
                let slot = list_id as usize;
                if self.list_group0_pipe.len() <= slot {
                    self.list_group0_pipe.resize(slot + 1, None);
                }
                self.list_group0_pipe[slot] = Some(g0);
            }
            draw_pkeys.insert(list_id, list_pkeys);
        }

        // Pass 2: Flush dirty persistent ObjectStorage buffers & lazy LegacyUniform slab, then
        // resolve shared @group(1) (Material) & @group(2) (Object) BindGroups.
        let mut view_storage_bufs: HashMap<u64, gfx::Buffer> =
            HashMap::with_capacity(touched_storage_views.len());
        for &view_key in &touched_storage_views {
            if let Some(storage) = object_storages.get_mut(&view_key)
                && let Some(buf) = storage.flush(device)?
            {
                view_storage_bufs.insert(view_key, buf);
            }
        }
        let legacy_slab = if !legacy_slab_offsets.is_empty() {
            resources
                .object_slab
                .flush(device)?
                .map(|buf| (buf, resources.object_slab.stride()))
        } else {
            None
        };

        let mut legacy_mat_sort_ids: HashMap<usize, u32> = HashMap::new();
        let mut next_legacy_mat_sort_id = 1u32 << 16;
        let mut legacy_obj_sort_ids: HashMap<usize, u32> = HashMap::new();
        let mut next_legacy_obj_sort_id = 1u32 << 16;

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
            let Some(list_pkeys) = draw_pkeys.get(&list_id) else {
                continue;
            };
            let primary_fwd = is_primary_forward(view, filter);
            let snapshot_view = if primary_fwd {
                view.opaque_snapshot_handle
                    .and_then(|h| resolved.texture_view(h))
            } else {
                None
            };
            let is_cutout_pass = matches!(
                filter.pass_tag,
                PassTag::ShadowDepth
                    | PassTag::ShadowMask
                    | PassTag::PlanarDepth
                    | PassTag::PreDepth
                    | PassTag::Velocity
            );

            let mut out_draws: Vec<Option<ResolvedDraw>> =
                (0..matched.refs.len()).map(|_| None).collect();

            for (ref_idx, r) in matched.refs.iter().enumerate() {
                let Some(pkey) = list_pkeys[ref_idx] else {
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
                let receiver_idx = if primary_fwd { r.planar_index } else { None };

                // Resolve @group(1) Material BindGroup & material storage slot.
                let (mat_group, material_slot) = match pipe.material_abi {
                    MaterialAbi::None => {
                        let mg = pipe
                            .layout(1)
                            .is_some()
                            .then(|| (empty_bind_group.clone(), 0u32));
                        (mg, 0u32)
                    }
                    MaterialAbi::StorageForward => {
                        let Some(g1_layout) = pipe.layout(1) else {
                            continue;
                        };
                        let (bg, slot, sort_id) = cache.material_storage_forward_group(
                            device,
                            &view.assets,
                            r.material_uid,
                            g1_layout,
                        )?;
                        (Some((bg, sort_id)), slot)
                    }
                    MaterialAbi::StorageCutout => {
                        let Some(g1_layout) = pipe.layout(1) else {
                            continue;
                        };
                        let (bg, slot, sort_id) = cache.material_storage_cutout_group(
                            device,
                            &view.assets,
                            r.material_uid,
                            g1_layout,
                        )?;
                        (Some((bg, sort_id)), slot)
                    }
                    MaterialAbi::LegacyUniform => {
                        let Some(g1_layout) = pipe.layout(1) else {
                            continue;
                        };
                        let g1_bindings = pipe.bindings(1);
                        let bg = if is_cutout_pass {
                            cache.material_cutout_group(
                                device,
                                &view.assets,
                                r.material_uid,
                                g1_layout,
                                g1_bindings,
                            )?
                        } else {
                            cache.material_forward_group(
                                device,
                                &view.assets,
                                r.material_uid,
                                g1_layout,
                                g1_bindings,
                            )?
                        };
                        let sort_id = *legacy_mat_sort_ids
                            .entry(bg.resource_key())
                            .or_insert_with(|| {
                                let id = next_legacy_mat_sort_id;
                                next_legacy_mat_sort_id = next_legacy_mat_sort_id.wrapping_add(1);
                                id
                            });
                        (Some((bg, sort_id)), 0u32)
                    }
                };

                // Resolve @group(2) Object BindGroup & object index / dynamic offset.
                let Some(g2_layout) = pipe.layout(2) else {
                    continue;
                };
                let planar_view: &gfx::TextureView =
                    if primary_fwd && filter.pass_tag == PassTag::Forward {
                        if let Some(pi) = r.planar_index
                            && let Some(&handle) = view.planar_color_handles.get(pi as usize)
                            && let Some(v) = resolved.texture_view(handle)
                        {
                            v
                        } else if r.transmissive {
                            snapshot_view.unwrap_or(&black_view)
                        } else {
                            &black_view
                        }
                    } else {
                        &black_view
                    };

                let (obj_group, object_slot, legacy_object_offset) = match pipe.object_abi {
                    ObjectAbi::StorageForward | ObjectAbi::StorageDeferred => {
                        let Some(objects_buf) = view_storage_bufs.get(&view.view_key) else {
                            continue;
                        };
                        let Some(&slot) =
                            storage_object_slots.get(&(view.view_key, r.object_key, receiver_idx))
                        else {
                            continue;
                        };
                        let groups = object_storage_groups.entry(view.view_key).or_default();
                        let (bg, sort_id) = if pipe.object_abi == ObjectAbi::StorageDeferred
                            || matches!(filter.pass_tag, PassTag::Deferred { .. })
                        {
                            groups.get_or_create_deferred(
                                device,
                                g2_layout,
                                objects_buf,
                                &rec.lightmap_view,
                            )?
                        } else {
                            groups.get_or_create_forward(
                                device,
                                g2_layout,
                                objects_buf,
                                &rec.lightmap_view,
                                planar_view,
                            )?
                        };
                        ((bg, sort_id), slot, 0u32)
                    }
                    ObjectAbi::StorageMinimal => {
                        let Some(objects_buf) = view_storage_bufs.get(&view.view_key) else {
                            continue;
                        };
                        let Some(&slot) =
                            storage_object_slots.get(&(view.view_key, r.object_key, receiver_idx))
                        else {
                            continue;
                        };
                        let (bg, sort_id) = object_storage_groups
                            .entry(view.view_key)
                            .or_default()
                            .get_or_create_minimal(device, g2_layout, objects_buf)?;
                        ((bg, sort_id), slot, 0u32)
                    }
                    ObjectAbi::LegacyUniform => {
                        let Some((slab_buf, slab_stride)) = legacy_slab.as_ref() else {
                            continue;
                        };
                        let Some(&offset) =
                            legacy_slab_offsets.get(&(view_idx, r.object_index, receiver_idx))
                        else {
                            continue;
                        };
                        let bg = resources.object_groups.get_or_create_for_bindings(
                            device,
                            g2_layout,
                            pipe.bindings(2),
                            slab_buf,
                            *slab_stride,
                            &rec.lightmap_view,
                            planar_view,
                        )?;
                        let sort_id = *legacy_obj_sort_ids
                            .entry(bg.resource_key())
                            .or_insert_with(|| {
                                let id = next_legacy_obj_sort_id;
                                next_legacy_obj_sort_id = next_legacy_obj_sort_id.wrapping_add(1);
                                id
                            });
                        ((bg, sort_id), 0u32, offset)
                    }
                };

                let storage_instance = pipe.uses_instance_slot1.then_some(DrawInstance {
                    object_index: object_slot,
                    material_index: material_slot,
                });

                out_draws[ref_idx] = Some(ResolvedDraw {
                    pkey,
                    mat_group,
                    obj_group,
                    storage_instance,
                    legacy_object_offset,
                });
            }

            if matches!(filter.pass_tag, PassTag::Deferred { .. })
                && !self.surfaces.contains_key(&view_idx)
                && let Some(objects) = view_storage_bufs.get(&view.view_key)
                && let Some((materials, _)) = cache.flush_material_storage(device)?
            {
                self.surfaces.insert(view_idx, (materials, objects.clone()));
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

                    let pipeline_idx = *local_pipe_map.entry(rd.pkey).or_insert_with(|| {
                        let idx = out_pipelines.len() as u16;
                        out_pipelines.push(pipe.raw.clone());
                        idx
                    });

                    let (material_group_idx, material_sort_id) =
                        if let Some((bg, sort_id)) = rd.mat_group.as_ref() {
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
                    let object_group_idx =
                        *local_obj_map.entry(obj_bg.resource_key()).or_insert_with(|| {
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

                    // For Storage draws, stash `ref_idx` temporarily so Pass 4 packs
                    // `DrawInstanceBuffer` sequentially in final sorted draw order.
                    let binding_mode = if rd.storage_instance.is_some() {
                        DrawBindingMode::Storage {
                            instance_slot: ref_idx as u32,
                        }
                    } else {
                        DrawBindingMode::LegacyUniform {
                            object_offset: rd.legacy_object_offset,
                        }
                    };

                    items.push(DrawItem {
                        sort_key: sort_key.0,
                        pipeline_idx,
                        material_group_idx,
                        object_group_idx,
                        binding_mode,
                        geometry: DrawGeometry::IndexedMesh {
                            vertex_buffer: rec.mesh.vertex_buffer.clone(),
                            vertex_bytes: rec.mesh.vertex_bytes,
                            index_buffer: rec.mesh.index_buffer.clone(),
                            index_bytes: rec.mesh.index_bytes,
                            first_index: sub.first_index,
                            index_count: sub.index_count,
                            base_vertex: sub.base_vertex,
                        },
                    });
                }

                if filter.sort_mode != SortMode::None {
                    items.sort_unstable_by_key(|item| item.sort_key);
                }

                Ok(CompiledRendererList {
                    pipelines: out_pipelines,
                    material_groups: out_mat_groups,
                    object_groups: out_obj_groups,
                    draw_instances: None,
                    payload: DrawPayload::Indexed(items),
                })
            },
        )?;

        // Pass 4: Pack Vertex Slot 1 `DrawInstanceBuffer` sequentially in sorted draw order
        // across all alive lists and flush in a single GPU transfer.
        let mut storage_lists = Vec::new();
        for &list_id in alive_list_ids {
            let Some(resolved_draws) = resolved_lists.get(&list_id) else {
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
                        .get(ref_idx)
                        .and_then(Option::as_ref)
                        .and_then(|rd| rd.storage_instance)
                    {
                        *instance_slot = resources.draw_instances.push(inst)?;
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
