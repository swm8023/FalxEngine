//! Frame-level `FrameRendererLists` managing two-stage early coarse culling, per-view Pass
//! Group 0 resources, Setup filter registration, and Post-Cull parallel list compilation.

use super::queue::MaterialSummary;
use super::*;
use crate::render::graph::{RenderGraph, RgResolvedResources};
use crate::render::scene_draw::{
    CompiledRendererList, CullFrustum, CullObjectMeta, CullViewKind, DrawBindingMode, DrawGeometry,
    DrawItem, DrawPayload, FilterObjectMeta, FilterSubmeshMeta, MatchedDrawList,
    ObjectUniformData, ParallelRunner, PassTag, RegisteredRendererList, RendererListFilter,
    RendererListSystem, SortContext, SortKey, SortKeyInput, SortMode, ViewCull,
    filter_visible_draws,
};
use crate::scene::AssetStore;
use std::collections::HashMap;

/// Pass-level IBL and shadow sampler resources bound once in `@group(0)`.
#[derive(Clone)]
pub struct ForwardIblResources {
    pub irr_view: gfx::TextureView,
    pub pre_view: gfx::TextureView,
    pub brdf_view: gfx::TextureView,
    pub ibl_sampler: gfx::Sampler,
    pub shadow_sampler: gfx::Sampler,
}

/// Pass-level Group 0 resources for one planar mirror or refractive lens capture.
#[derive(Clone)]
pub struct PlanarCaptureResources {
    pub near_view_buf: gfx::Buffer,
    pub near_depth_buf: Option<gfx::Buffer>,
    pub far_view_buf: Option<gfx::Buffer>,
    pub far_depth_buf: Option<gfx::Buffer>,
    pub sky: Option<SkyDraw>,
}

/// Pass-level Group 0 resources prepared once per view (no per-object or per-material data).
pub struct ViewPassResources {
    pub forward_group0_pipe: PipelineKey,
    pub primary_view_buf: gfx::Buffer,
    pub ibl: ForwardIblResources,
    pub primary_sky: Option<SkyDraw>,
    pub planar_views: Vec<PlanarCaptureResources>,
    pub clip_depth: bool,
}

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
    cull: ViewCull,
    filter_objects: Vec<Option<FilterObjectMeta>>,
    object_records: Vec<Option<ViewObjectRecord>>,
    material_summaries: HashMap<AssetUid, MaterialSummary>,
    planar_receivers: Vec<([f32; 4], [f32; 4])>,
    planar_color_handles: Vec<RgHandle<TextureTag>>,
    opaque_snapshot_handle: Option<RgHandle<TextureTag>>,
    assets: AssetStore,
}

/// Coordinates all `RendererList` instances across every view in a RenderGraph frame.
pub struct FrameRendererLists {
    pub system: RendererListSystem,
    runner: ParallelRunner,
    views: Vec<Option<ViewSceneContext>>,
    list_owners: Vec<Option<usize>>,
    list_group0_pipes: Vec<Vec<PipelineKey>>,
}

impl Default for FrameRendererLists {
    fn default() -> Self {
        Self::new(ParallelRunner::new())
    }
}

impl FrameRendererLists {
    pub fn new(runner: ParallelRunner) -> Self {
        Self {
            system: RendererListSystem::new(),
            runner,
            views: Vec::new(),
            list_owners: Vec::new(),
            list_group0_pipes: Vec::new(),
        }
    }

    pub fn group0_pipes(&self, list_id: u16) -> &[PipelineKey] {
        self.list_group0_pipes
            .get(list_id as usize)
            .map(Vec::as_slice)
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
    /// Planar mirrors/lenses) and builds Pass-level Group 0 uniforms + filter metadata.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_view(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        pipelines: &HashMap<PipelineKey, Pipeline>,
        cache: &mut GpuResourceCache,
        resources: &mut DrawResources,
        pass: &PbrPass,
        meshes: &[Option<PreparedMesh>],
        material_summaries: HashMap<AssetUid, MaterialSummary>,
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
            ViewCull::stage1(&self.runner, &cull_objects, primary_frustum, &shadow_frustums)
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
            let mut caps = planar::prepare_captures(pass, view_proj, size, lenses, Some(primary_visible));
            if !caps.views.is_empty() {
                let descs = planar::stage2_cull_descs(&caps, pass.camera.near, pass.camera.far);
                let ids = view_cull.append_views(&self.runner, &cull_objects, &descs);
                planar::assign_stage2_cull_ids(&mut caps, &ids);
                scene.planar_colors = planar::allocate_planar_handles(graph, &mut caps);
            }
            caps
        } else {
            planar::Captures::default()
        };

        let clip_depth = !custom_vertices
            && (pass.post_process.enabled() || !captures.surfaces.is_empty())
            && shaders.shadow(true, false).is_some();

        // 4. Build FilterObjectMeta and ViewObjectRecord (no GPU per-object buffer upload yet!).
        let default_white = cache.fallbacks().white_view.clone();
        let mut filter_objects = vec![None; pass.objects.len()];
        let mut object_records: Vec<Option<ViewObjectRecord>> =
            (0..pass.objects.len()).map(|_| None).collect();
        let mut mesh_id_map: HashMap<usize, u32> = HashMap::new();
        let mut next_mesh_id = 1u32;

        for (obj_idx, obj) in pass.objects.iter().enumerate() {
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

        // 5. Build Pass-level Group 0 resources (View uniform, IBL, Skybox, Planar capture views).
        let (sky_view, irr_view, pre_view, pre_max_mip, brdf_view, ibl_sampler, has_ibl) =
            if let Some(ibl_h) = pass.environment.ibl
                && let Some(gpu_ibl) = cache.ibl(device, &pass.assets, ibl_h)?
            {
                (
                    gpu_ibl.skybox_view.clone(),
                    gpu_ibl.irradiance_view.clone(),
                    gpu_ibl.prefilter_view.clone(),
                    gpu_ibl.prefilter_max_mip,
                    gpu_ibl.brdf_lut_view.clone(),
                    gpu_ibl.sampler.clone(),
                    1.0_f32,
                )
            } else {
                let fb = cache.fallbacks();
                (
                    fb.neutral_cube_view.clone(),
                    fb.neutral_cube_view.clone(),
                    fb.neutral_cube_view.clone(),
                    0.0_f32,
                    fb.white_view.clone(),
                    fb.clamp_sampler.clone(),
                    0.0_f32,
                )
            };
        let shadow_sampler = cache.fallbacks().shadow_sampler.clone();
        let ibl = ForwardIblResources {
            irr_view,
            pre_view,
            brdf_view,
            ibl_sampler: ibl_sampler.clone(),
            shadow_sampler,
        };

        let make_view_buf = |resources: &mut DrawResources,
                             vp: Mat4,
                             cam_eye: Vec3,
                             is_capture: bool,
                             plane: [f32; 4],
                             transform: [f32; 4]|
         -> Result<gfx::Buffer> {
            let exposure = if post_plan.is_some() || is_capture {
                1.0
            } else {
                pass.exposure
            };
            let has_ssr = !is_capture && post_plan.is_some_and(|p| p.ssr_history.is_some());
            let mut bytes = pack_view_uniform(
                vp,
                lights.shadow_vp,
                cam_eye.to_array(),
                lights.sun_dir,
                lights.sun_radius,
                lights.sun_baked,
                lights.sun_color,
                lights.punctual.len() as u32,
                lights.shadow_enabled,
                lights.shadow_bias,
                1.0 / shadow_size as f32,
                pass.environment.ambient_color,
                pass.environment.ambient_intensity,
                pass.environment.ibl_intensity,
                pre_max_mip,
                exposure,
                has_ibl,
                &lights.punctual,
                animation_seconds,
                post_plan.map_or(0., |p| p.next.sample_phase()),
                pass.environment.probe,
                if is_capture && pass.post_process.fog {
                    let [r, g, b] = pass.post_process.exterior_color;
                    [r, g, b, -pass.post_process.exterior_density]
                } else {
                    [
                        pass.camera.near,
                        pass.camera.far,
                        pass.post_process.ssr_distance,
                        if has_ssr {
                            pass.post_process.ssr_strength
                        } else {
                            0.
                        },
                    ]
                },
            );
            for x in plane.into_iter().chain(transform) {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            debug_assert_eq!(bytes.len(), VIEW_UNIFORM_BYTES);
            resources.uniform(device, &bytes)
        };

        let make_sky = |resources: &mut DrawResources,
                        vp: Mat4,
                        cam_eye: Vec3,
                        exposure: f32|
         -> Result<Option<SkyDraw>> {
            let Some(sk) = shaders.skybox().filter(|k| pipelines.contains_key(k)) else {
                return Ok(None);
            };
            let mut sky_bytes = Vec::with_capacity(112);
            sky_bytes.extend_from_slice(&matrix_bytes(vp.inverse()));
            for f in [
                cam_eye.x,
                cam_eye.y,
                cam_eye.z,
                1.0,
                pass.environment.skybox_intensity,
                exposure,
                has_ibl,
                if pass.environment.probe.is_some() {
                    1.0
                } else {
                    0.0
                },
                pass.environment.ambient_color[0] * pass.environment.ambient_intensity,
                pass.environment.ambient_color[1] * pass.environment.ambient_intensity,
                pass.environment.ambient_color[2] * pass.environment.ambient_intensity,
                1.0,
            ] {
                sky_bytes.extend_from_slice(&f.to_le_bytes());
            }
            let sky_buf = resources.uniform(device, &sky_bytes)?;
            Ok(Some(SkyDraw {
                pipeline_key: sk,
                sky_buf,
                sky_view: sky_view.clone(),
                sampler: ibl_sampler.clone(),
            }))
        };

        let make_clip_depth_buf = |resources: &mut DrawResources,
                                   vp: Mat4,
                                   plane: [f32; 4]|
         -> Result<gfx::Buffer> {
            let mut bytes = Vec::with_capacity(80);
            bytes.extend_from_slice(&matrix_bytes(vp));
            for c in plane {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
            resources.uniform(device, &bytes)
        };

        let primary_view_buf = make_view_buf(resources, view_proj, eye, false, [0.0; 4], [0.0; 4])?;
        let primary_exposure = if post_plan.is_some() { 1.0 } else { pass.exposure };
        let primary_sky = make_sky(resources, view_proj, eye, primary_exposure)?;

        let mut planar_views = Vec::with_capacity(captures.views.len());
        let mut planar_receivers = Vec::with_capacity(captures.views.len());
        for pv in &captures.views {
            planar_receivers.push((pv.receiver.to_array(), pv.transform.to_array()));
            let near_view_buf = make_view_buf(
                resources,
                pv.view_proj,
                pv.eye,
                true,
                pv.plane.to_array(),
                pv.capture.to_array(),
            )?;
            let near_depth_buf = if clip_depth {
                Some(make_clip_depth_buf(
                    resources,
                    pv.view_proj,
                    pv.plane.to_array(),
                )?)
            } else {
                None
            };
            let (far_view_buf, far_depth_buf, sky_vp, sky_eye) =
                if let Some(far) = pv.diverging() {
                    let fvb = make_view_buf(
                        resources,
                        far.view_proj,
                        far.eye,
                        true,
                        far.plane.to_array(),
                        far.capture.to_array(),
                    )?;
                    let fdb = if clip_depth {
                        Some(make_clip_depth_buf(
                            resources,
                            far.view_proj,
                            far.plane.to_array(),
                        )?)
                    } else {
                        None
                    };
                    (Some(fvb), fdb, far.view_proj, far.eye)
                } else {
                    (None, None, pv.view_proj, pv.eye)
                };
            let sky = make_sky(resources, sky_vp, sky_eye, 1.0)?;
            planar_views.push(PlanarCaptureResources {
                near_view_buf,
                near_depth_buf,
                far_view_buf,
                far_depth_buf,
                sky,
            });
        }

        let forward_group0_pipe = shaders.forward(
            builtin_uids::lit_shader(),
            false,
            AlphaMode::Opaque,
            false,
        )?;

        if self.views.len() <= view_idx {
            self.views.resize_with(view_idx + 1, || None);
        }
        self.views[view_idx] = Some(ViewSceneContext {
            cull: view_cull,
            filter_objects,
            object_records,
            material_summaries,
            planar_receivers,
            planar_color_handles: scene.planar_colors.clone(),
            opaque_snapshot_handle: None,
            assets: pass.assets.clone(),
        });
        let _ = &mut captures;
        Ok((
            captures,
            ViewPassResources {
                forward_group0_pipe,
                primary_view_buf,
                ibl,
                primary_sky,
                planar_views,
                clip_depth,
            },
        ))
    }

    /// Setup-time filter matching against the view's precomputed `ViewCull` result.
    pub fn register_list(
        &mut self,
        view_idx: usize,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        name: &str,
        filter: RendererListFilter,
    ) -> RegisteredRendererList {
        let matched = self
            .views
            .get(view_idx)
            .and_then(Option::as_ref)
            .and_then(|view| {
                view.cull
                    .get(filter.cull_view)
                    .map(|cull| filter_visible_draws(cull, &view.filter_objects, &filter))
            })
            .unwrap_or_default();
        let reg = self.system.register_list(graph, name, filter, matched);
        let slot = reg.list_id as usize;
        if self.list_owners.len() <= slot {
            self.list_owners.resize(slot + 1, None);
        }
        self.list_owners[slot] = Some(view_idx);
        reg
    }

    /// Post-cull batch preparation executed strictly for surviving non-empty renderer lists:
    /// 1. Packs unique visible objects into `ObjectUniformSlab` once & uploads in a single transfer.
    /// 2. Resolves cached Group 1 (Material) and Group 2 (Object + dynamic offset) BindGroups.
    /// 3. Builds and sorts every surviving `CompiledRendererList` in parallel via `ParallelRunner`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_alive_lists(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        pipelines: &HashMap<PipelineKey, Pipeline>,
        cache: &mut GpuResourceCache,
        resources: &mut DrawResources,
        alive_list_ids: &[u16],
        resolved: &RgResolvedResources<'_>,
    ) -> Result<()> {
        if alive_list_ids.is_empty() {
            return Ok(());
        }
        let caps = device.capabilities();
        let is_tile_based = caps.is_tile_based;
        let black_view = cache.fallbacks().black_view.clone();
        let empty_bind_group = cache.fallbacks().empty_bind_group.clone();

        // Helper: determine whether a list renders the primary camera (eligible for planar receiver
        // transforms and opaque snapshot binding) vs a planar capture / shadow / prepass.
        let is_primary_forward = |view: &ViewSceneContext, filter: &RendererListFilter| -> bool {
            filter.pass_tag == PassTag::Forward
                && view
                    .cull
                    .get(filter.cull_view)
                    .is_some_and(|c| c.kind == CullViewKind::Primary)
        };

        // Pass A: pack unique visible (view_idx, object_index, planar_receiver_idx) into ObjectUniformSlab.
        type SlabKey = (usize, u32, Option<u16>);
        let mut slab_offsets: HashMap<SlabKey, u32> = HashMap::new();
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
            let use_receiver = is_primary_forward(view, filter);
            for r in &matched.refs {
                let receiver_idx = if use_receiver { r.planar_index } else { None };
                let skey = (view_idx, r.object_index, receiver_idx);
                if slab_offsets.contains_key(&skey) {
                    continue;
                }
                let Some(rec) = view
                    .object_records
                    .get(r.object_index as usize)
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
                let (planar_plane, planar_tr) = receiver_idx
                    .and_then(|pi| view.planar_receivers.get(pi as usize).copied())
                    .unwrap_or(([0.0; 4], [0.0; 4]));
                let data = ObjectUniformData {
                    model: rec.model,
                    normal_to_world: rec.normal_to_world,
                    lightmap_uv: rec.lightmap_uv,
                    lighting: rec.lighting,
                    previous_model: rec.previous_model,
                    flags: [
                        u8::from(rec.has_previous) as f32,
                        u8::from(rec.standard_vertices) as f32,
                        0.0,
                        0.0,
                    ],
                    planar_receiver_plane: planar_plane,
                    planar_receiver_transform: planar_tr,
                };
                let offset = resources.object_slab.push(&data)?;
                slab_offsets.insert(skey, offset);
            }
        }
        let Some(slab_buf) = resources.object_slab.flush(device)? else {
            return Ok(());
        };
        let slab_stride = resources.object_slab.stride();

        // Pass B: resolve unique PipelineKeys, cached Group 1 (Material), and cached Group 2 (Object)
        // BindGroups into read-only lookup maps so Pass C runs lock-free in parallel.
        let mut pso_sort_ids: HashMap<PipelineKey, u32> = HashMap::new();
        let mut next_pso_id = 1u32;

        type MatGroupKey = (usize, AssetUid, bool);
        let mut mat_groups: HashMap<MatGroupKey, (u32, gfx::Bindings)> = HashMap::new();
        let mut next_mat_id = 1u32;

        type ObjGroupKey = (usize, usize, usize);
        let mut obj_groups: HashMap<ObjGroupKey, (u32, gfx::Bindings)> = HashMap::new();
        let mut next_obj_id = 1u32;

        let mut resolved_draw_keys: HashMap<(u16, usize), PipelineKey> = HashMap::new();
        let mut list_pass_group_indices: HashMap<(u16, PipelineKey), u16> = HashMap::new();
        self.list_group0_pipes.clear();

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
            let mut g0_layout_to_idx: HashMap<usize, u16> = HashMap::new();
            let mut g0_pipes: Vec<PipelineKey> = Vec::new();
            let primary_fwd = is_primary_forward(view, filter);
            let snapshot_view = if primary_fwd {
                view.opaque_snapshot_handle
                    .and_then(|h| resolved.texture_view(h))
            } else {
                None
            };
            let is_cutout_pass = matches!(
                filter.pass_tag,
                PassTag::ShadowDepth | PassTag::ShadowMask | PassTag::PlanarDepth | PassTag::PreDepth | PassTag::Velocity
            );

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
                let Some(pkey) = shaders.resolve_pass(
                    summary.shader_uid,
                    filter.pass_tag,
                    summary.use_base_color_texture,
                    summary.alpha_mode,
                    summary.double_sided,
                    filter.reuse_depth,
                    None,
                )?
                else {
                    continue;
                };
                let Some(pipe) = pipelines.get(&pkey) else {
                    continue;
                };
                resolved_draw_keys.insert((list_id, ref_idx), pkey);
                let g0_layout_key = pipe.layout(0).map_or(0, |l| l.resource_key());
                let pass_group_idx = *g0_layout_to_idx.entry(g0_layout_key).or_insert_with(|| {
                    let idx = g0_pipes.len() as u16;
                    g0_pipes.push(pkey);
                    idx
                });
                list_pass_group_indices.insert((list_id, pkey), pass_group_idx);
                pso_sort_ids.entry(pkey).or_insert_with(|| {
                    let id = next_pso_id;
                    next_pso_id = next_pso_id.saturating_add(1);
                    id
                });

                // Group 1 (Material): cross-frame cached on GpuResourceCache.
                let g1_bindings = pipe.bindings(1);
                if !g1_bindings.is_empty()
                    && let Some(g1_layout) = pipe.layout(1)
                {
                    let mkey = (g1_layout.resource_key(), r.material_uid, is_cutout_pass);
                    if !mat_groups.contains_key(&mkey) {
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
                        let id = next_mat_id;
                        next_mat_id = next_mat_id.saturating_add(1);
                        mat_groups.insert(mkey, (id, bg));
                    }
                }

                // Group 2 (Object + dynamic offset + optional lightmap/planar_color).
                let g2_bindings = pipe.bindings(2);
                if !g2_bindings.is_empty()
                    && let Some(g2_layout) = pipe.layout(2)
                    && let Some(rec) = view
                        .object_records
                        .get(r.object_index as usize)
                        .and_then(Option::as_ref)
                {
                    let planar_view: &gfx::TextureView = if primary_fwd {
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
                    let uses_lm = g2_bindings.iter().any(|b| b.name == "lightmap");
                    let uses_pl = g2_bindings.iter().any(|b| b.name == "planar_color");
                    let okey = (
                        g2_layout.resource_key(),
                        if uses_lm {
                            rec.lightmap_view.resource_key()
                        } else {
                            0
                        },
                        if uses_pl {
                            planar_view.resource_key()
                        } else {
                            0
                        },
                    );
                    if !obj_groups.contains_key(&okey) {
                        let bg = resources.object_groups.get_or_create_for_bindings(
                            device,
                            g2_layout,
                            g2_bindings,
                            &slab_buf,
                            slab_stride,
                            &rec.lightmap_view,
                            planar_view,
                        )?;
                        let id = next_obj_id;
                        next_obj_id = next_obj_id.saturating_add(1);
                        obj_groups.insert(okey, (id, bg));
                    }
                }
            }

            if !g0_pipes.is_empty() {
                let slot = list_id as usize;
                if self.list_group0_pipes.len() <= slot {
                    self.list_group0_pipes.resize_with(slot + 1, Vec::new);
                }
                self.list_group0_pipes[slot] = g0_pipes;
            }
        }

        // Pass C: lock-free parallel build & 64-bit SortKey sorting across all alive lists!
        let views_ref = &self.views;
        let list_owners_ref = &self.list_owners;
        let slab_offsets_ref = &slab_offsets;
        let pso_sort_ids_ref = &pso_sort_ids;
        let mat_groups_ref = &mat_groups;
        let obj_groups_ref = &obj_groups;
        let resolved_draw_keys_ref = &resolved_draw_keys;
        let list_pass_group_indices_ref = &list_pass_group_indices;
        let empty_bind_group_ref = &empty_bind_group;
        let black_key = black_view.resource_key();

        self.system.build_alive_lists(
            &self.runner,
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
                let frustum = cull_res.frustum;
                let primary_fwd =
                    filter.pass_tag == PassTag::Forward && cull_res.kind == CullViewKind::Primary;
                let snapshot_key = if primary_fwd {
                    view.opaque_snapshot_handle
                        .and_then(|h| resolved.texture_view(h))
                        .map(gfx::TextureView::resource_key)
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
                let sort_ctx = SortContext {
                    is_tile_based,
                    reuse_depth: filter.reuse_depth,
                    mode: filter.sort_mode,
                };

                let mut out_pipelines: Vec<gfx::GraphicsPipeline> = Vec::new();
                let mut local_pipe_map: HashMap<PipelineKey, u16> = HashMap::new();
                let mut out_mat_groups: Vec<gfx::Bindings> = Vec::new();
                let mut local_mat_map: HashMap<MatGroupKey, u16> = HashMap::new();
                let mut empty_mat_idx: Option<u16> = None;
                let mut out_obj_groups: Vec<gfx::Bindings> = Vec::new();
                let mut local_obj_map: HashMap<ObjGroupKey, u16> = HashMap::new();

                let mut items = Vec::with_capacity(matched.refs.len());
                for (ref_idx, r) in matched.refs.iter().enumerate() {
                    let Some(&pkey) = resolved_draw_keys_ref.get(&(list_id, ref_idx)) else {
                        continue;
                    };
                    let Some(pipe) = pipelines.get(&pkey) else {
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
                    let receiver_idx = if primary_fwd { r.planar_index } else { None };
                    let Some(&object_offset) =
                        slab_offsets_ref.get(&(view_idx, r.object_index, receiver_idx))
                    else {
                        continue;
                    };

                    let pipeline_idx = *local_pipe_map.entry(pkey).or_insert_with(|| {
                        let idx = out_pipelines.len() as u16;
                        out_pipelines.push(pipe.raw.clone());
                        idx
                    });
                    let pass_group_idx = list_pass_group_indices_ref
                        .get(&(list_id, pkey))
                        .copied()
                        .unwrap_or(0);
                    let pipeline_sort_id = pso_sort_ids_ref.get(&pkey).copied().unwrap_or(0);

                    let (material_group_idx, material_sort_id) =
                        if !pipe.bindings(1).is_empty()
                            && let Some(g1_layout) = pipe.layout(1)
                        {
                            let mkey = (g1_layout.resource_key(), r.material_uid, is_cutout_pass);
                            if let Some((sort_id, bg)) = mat_groups_ref.get(&mkey) {
                                let idx = *local_mat_map.entry(mkey).or_insert_with(|| {
                                    let idx = out_mat_groups.len() as u16;
                                    out_mat_groups.push(bg.clone());
                                    idx
                                });
                                (Some(idx), *sort_id)
                            } else {
                                (None, 0)
                            }
                        } else if pipe.layout(1).is_some() {
                            // Explicitly bind the shared empty BindGroup for pipelines whose
                            // @group(1) slot is padded with an empty BindGroupLayout (e.g.
                            // shadow_depth) so WebGPU/Dawn never sees an unset or stale slot 1.
                            let idx = *empty_mat_idx.get_or_insert_with(|| {
                                let idx = out_mat_groups.len() as u16;
                                out_mat_groups.push(empty_bind_group_ref.clone());
                                idx
                            });
                            (Some(idx), 0)
                        } else {
                            (None, 0)
                        };

                    let g2_bindings = pipe.bindings(2);
                    let Some(g2_layout) = pipe.layout(2) else {
                        continue;
                    };
                    let planar_key = if primary_fwd {
                        if let Some(pi) = r.planar_index
                            && let Some(&handle) = view.planar_color_handles.get(pi as usize)
                            && let Some(v) = resolved.texture_view(handle)
                        {
                            v.resource_key()
                        } else if r.transmissive {
                            snapshot_key.unwrap_or(black_key)
                        } else {
                            black_key
                        }
                    } else {
                        black_key
                    };
                    let uses_lm = g2_bindings.iter().any(|b| b.name == "lightmap");
                    let uses_pl = g2_bindings.iter().any(|b| b.name == "planar_color");
                    let okey = (
                        g2_layout.resource_key(),
                        if uses_lm {
                            rec.lightmap_view.resource_key()
                        } else {
                            0
                        },
                        if uses_pl { planar_key } else { 0 },
                    );
                    let Some((obj_sort_id, obj_bg)) = obj_groups_ref.get(&okey) else {
                        continue;
                    };
                    let object_group_idx = *local_obj_map.entry(okey).or_insert_with(|| {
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
                            pipeline_id: pipeline_sort_id,
                            material_id: material_sort_id,
                            mesh_id: rec.mesh_sort_id,
                            object_group_id: *obj_sort_id,
                            queue_priority: r.queue_priority,
                            stable_tie_breaker: ref_idx as u32,
                        },
                    );

                    let _ = pass_group_idx;
                    items.push(DrawItem {
                        sort_key: sort_key.0,
                        pipeline_idx,
                        material_group_idx,
                        object_group_idx,
                        binding_mode: DrawBindingMode::LegacyUniform { object_offset },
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
        )
    }
}
