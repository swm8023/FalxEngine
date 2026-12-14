//! Forward PBR rendering features: PrePass, ForwardOpaque, OpaqueSnapshot, Transparent,
//! plus draw preparation and deferred per-pass BindGroup resolution.
mod queue;
mod setup;
pub(crate) use queue::FrameQueue;

use crate::fileloader::{
    cooked::AlphaMode,
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3};
use crate::render::cache::{GpuResourceCache, SharedGpuMesh};
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    BackgroundDraws, DeferredForwardDraw, ForwardDraw, PackedLights, PackedPunctual, PbrShaders,
    Pipeline, PipelineExecEnv, PipelineKey, RenderFeature, SceneDepthRead, SceneTextures,
    ScreenDraw, VIEW_UNIFORM_BYTES, ViewBuildContext, pack_view_uniform, planar, post, shadow,
};
use crate::render::graph::{
    AttachmentAccess, FromBlackboard, RenderGraph, ResourceStateFlags, RgHandle, RgPassParams,
    TextureTag,
};
use crate::render::pbr::{PbrPass, matrix_bytes};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

// Shader selection depends on four properties, not on individual textures.
// Prewarm populates the same table used to record every camera this frame.
#[derive(Default)]
pub(crate) struct ForwardKeys(HashMap<(AssetUid, bool, AlphaMode, bool), PipelineKey>);

impl ForwardKeys {
    pub(crate) fn lookup(
        &mut self,
        shaders: PbrShaders<'_>,
        material: &crate::render::cache::GpuMaterial,
    ) -> Result<PipelineKey> {
        use std::collections::hash_map::Entry;
        let args = (
            material.shader_uid,
            material.use_base_color_texture,
            material.alpha_mode,
            material.double_sided,
        );
        match self.0.entry(args) {
            Entry::Occupied(e) => Ok(*e.get()),
            Entry::Vacant(e) => {
                let (uid, textured, alpha, both) = args;
                Ok(*e.insert(shaders.forward(uid, textured, alpha, both)?))
            }
        }
    }
}

/// Shared by the primary view and all its captures. Deliberately scoped to
/// a single pass so texture hot reload and asset versions need no invalidation.
#[derive(Clone)]
struct PreparedMaterial {
    key: PipelineKey,
    shader_uid: AssetUid,
    alpha: AlphaMode,
    double_sided: bool,
    transmissive: bool,
    mat_buf: gfx::Buffer,
    bc_view: gfx::TextureView,
    norm_view: gfx::TextureView,
    mr_view: gfx::TextureView,
    occ_view: gfx::TextureView,
    emi_view: gfx::TextureView,
    detail_view: gfx::TextureView,
    mat_sampler: gfx::Sampler,
}

pub(crate) struct ViewMaterials<'a> {
    pub keys: &'a mut ForwardKeys,
    resolved: HashMap<AssetUid, PreparedMaterial>,
}

impl<'a> ViewMaterials<'a> {
    pub(crate) fn new(keys: &'a mut ForwardKeys) -> Self {
        Self {
            keys,
            resolved: HashMap::new(),
        }
    }
}

impl PreparedMaterial {
    fn resolve(
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        cache: &mut GpuResourceCache,
        pass: &PbrPass,
        mat_uid: AssetUid,
        keys: &mut ForwardKeys,
    ) -> Result<Self> {
        let (mat_buf, shader_uid, key, alpha, double_sided, transmissive, tex_uids) = {
            let m = cache.material(device, &pass.assets, mat_uid)?;
            (
                m.uniform_buffer.clone(),
                m.shader_uid,
                keys.lookup(shaders, m)?,
                m.alpha_mode,
                m.double_sided,
                m.transmissive,
                [
                    m.base_color_tex,
                    m.normal_tex,
                    m.mr_tex,
                    m.occlusion_tex,
                    m.emissive_tex,
                    m.detail_tex,
                ],
            )
        };

        let resolve_tex = |cache: &mut GpuResourceCache,
                           uid: Option<AssetUid>,
                           fallback_kind: u8|
         -> Result<(gfx::TextureView, Option<gfx::Sampler>)> {
            if let Some(u) = uid
                && let Some(gt) = cache.texture_by_uid(device, &pass.assets, u)?
            {
                return Ok((gt.view.clone(), Some(gt.sampler.clone())));
            }
            let fb = cache.fallbacks();
            let v = match fallback_kind {
                1 => fb.flat_normal_view.clone(),
                2 => fb.black_view.clone(),
                _ => fb.white_view.clone(),
            };
            Ok((v, None))
        };

        let (bc_view, bc_samp) = resolve_tex(cache, tex_uids[0], 0)?;
        let (norm_view, _) = resolve_tex(cache, tex_uids[1], 1)?;
        let (mr_view, _) = resolve_tex(cache, tex_uids[2], 0)?;
        let occ_view = if tex_uids[3] == tex_uids[2] {
            mr_view.clone()
        } else {
            resolve_tex(cache, tex_uids[3], 0)?.0
        };
        let (emi_view, _) = resolve_tex(cache, tex_uids[4], 2)?;
        let (detail_view, _) = resolve_tex(cache, tex_uids[5], 2)?;
        let fb = cache.fallbacks();
        let mat_sampler = bc_samp.unwrap_or_else(|| fb.linear_sampler.clone());
        Ok(Self {
            key,
            shader_uid,
            alpha,
            double_sided,
            transmissive,
            mat_buf,
            bc_view,
            norm_view,
            mr_view,
            occ_view,
            emi_view,
            detail_view,
            mat_sampler,
        })
    }
}

/// Resolve geometry once for all cameras of one PBR pass. Custom vertex shaders
/// may displace even fully transparent meshes beyond their imported bounds.
pub(crate) struct PreparedMesh {
    pub mesh: SharedGpuMesh,
    pub static_vertices: bool,
    pub world_center: Vec3,
    pub world_extent: Vec3,
}

fn world_bounds(model: Mat4, min: [f32; 3], max: [f32; 3]) -> (Vec3, Vec3) {
    let lo = Vec3::from_array(min);
    let hi = Vec3::from_array(max);
    let center = model.transform_point3((lo + hi) * 0.5);
    let half = (hi - lo) * 0.5;
    let extent = model.x_axis.truncate().abs() * half.x
        + model.y_axis.truncate().abs() * half.y
        + model.z_axis.truncate().abs() * half.z;
    (center, extent)
}

impl PreparedMesh {
    pub(crate) fn new(mesh: SharedGpuMesh, model: Mat4, static_vertices: bool) -> Self {
        let (world_center, world_extent) = world_bounds(model, mesh.aabb_min, mesh.aabb_max);
        Self {
            mesh,
            static_vertices,
            world_center,
            world_extent,
        }
    }
}

// Each view (including mirrors and lenses) shades the same world-space geometry.
// Only reject lights which would fail *every* fragment's distance or facing test.
// Keep the mask zero for custom vertex deformation or uncertain bounds.
fn excluded_lights(center: Vec3, extent: Vec3, lights: &[PackedPunctual]) -> u32 {
    if !center.is_finite() || !extent.is_finite() || extent.min_element() < 0. {
        return 0;
    }
    let padding = 0.0001 + 16. * f32::EPSILON * (center.abs() + extent).max_element();
    let padded = extent + Vec3::splat(padding);
    let mut mask = 0;
    for (i, light) in lights.iter().enumerate() {
        let [x, y, z, kind] = light.pos_kind;
        let [dx, dy, dz, range] = light.dir_range;
        let delta = Vec3::new(x, y, z) - center;
        let closest = (delta.abs() - padded).max(Vec3::ZERO);
        let direction = Vec3::new(dx, dy, dz);
        let range = range.max(0.001);
        if closest.length_squared() > range * range
            || (kind > 2.5 && delta.dot(direction) > padded.dot(direction.abs()))
        {
            mask |= 1 << i;
        }
    }
    mask
}

pub struct PreparedForward {
    pub visibility_draws: Vec<ForwardDraw>,
    pub pre_draws: Vec<ForwardDraw>,
    pub opaque_draws: Vec<DeferredForwardDraw>,
    pub background: BackgroundDraws,
}

/// Builds per-view uniform uploads and draw lists for either the primary camera or a planar capture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_view_draws(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
    pipelines: &HashMap<PipelineKey, Pipeline>,
    cache: &mut GpuResourceCache,
    resources: &mut DrawResources,
    pass: &PbrPass,
    meshes: &[PreparedMesh],
    size: [u32; 2],
    shadow_size: u32,
    lights: &PackedLights,
    shadow_view: &gfx::TextureView,
    prev_post: Option<&post::ViewPostState>,
    post_plan: Option<&post::ViewPostPlan>,
    reuse_depth: bool,
    view_proj: Mat4,
    camera: planar::Camera<'_>,
    animation_seconds: f32,
    mut update: Option<&mut shadow::Update<'_>>,
    object_uniforms: &mut Vec<gfx::Buffer>,
    materials: &mut ViewMaterials<'_>,
) -> Result<PreparedForward> {
    let mut eye = Vec3::from_array(pass.camera.eye);
    let mut forward = (Vec3::from_array(pass.camera.look_at) - eye).normalize_or_zero();
    let (primary, capture) = match camera {
        planar::Camera::Primary(p) => (Some(p), None),
        planar::Camera::Capture(view) => {
            eye = view.eye;
            forward = view.forward;
            (None, Some(view))
        }
    };
    let pre = post_plan.and_then(|p| p.geometry.as_ref());
    let exposure = if post_plan.is_some() || capture.is_some() {
        1.0
    } else {
        pass.exposure
    };
    let inv_view_proj = view_proj.inverse();

    let PackedLights {
        sun_dir,
        sun_color,
        shadow_enabled,
        shadow_bias,
        shadow_vp,
        ref punctual,
        sun_radius,
        ..
    } = *lights;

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

    let has_ssr = post_plan.is_some_and(|p| p.ssr_history.is_some());
    let mut view_bytes = pack_view_uniform(
        view_proj,
        shadow_vp,
        eye.to_array(),
        sun_dir,
        sun_radius,
        lights.sun_baked,
        sun_color,
        punctual.len() as u32,
        shadow_enabled,
        shadow_bias,
        1.0 / shadow_size as f32,
        pass.environment.ambient_color,
        pass.environment.ambient_intensity,
        pass.environment.ibl_intensity,
        pre_max_mip,
        exposure,
        has_ibl,
        punctual,
        animation_seconds,
        post_plan.map_or(0., |p| p.next.sample_phase()),
        pass.environment.probe,
        if capture.is_some() && pass.post_process.fog {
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
    let mut upload_view = |plane: [f32; 4], transform: [f32; 4]| {
        view_bytes.truncate(VIEW_UNIFORM_BYTES - 32);
        for x in plane.into_iter().chain(transform) {
            view_bytes.extend_from_slice(&x.to_le_bytes());
        }
        debug_assert_eq!(view_bytes.len(), VIEW_UNIFORM_BYTES);
        resources.uniform(device, &view_bytes)
    };
    let view_buf = if let Some(view) = capture {
        upload_view(view.plane.to_array(), view.capture.to_array())?
    } else {
        upload_view([0.; 4], [0.; 4])?
    };
    let mut receiver_uniforms = Vec::new();
    if let Some(primary) = primary {
        for view in &primary.views {
            receiver_uniforms.push(upload_view(
                view.receiver.to_array(),
                view.transform.to_array(),
            )?);
        }
    }

    let clipped = capture.is_some() && reuse_depth;
    let depth_uniform = if let Some(v) = capture.filter(|_| clipped) {
        let (matrix, plane) = (v.view_proj, v.plane.to_array());
        let mut bytes = Vec::with_capacity(80);
        bytes.extend_from_slice(&matrix_bytes(matrix));
        for component in plane {
            bytes.extend_from_slice(&component.to_le_bytes());
        }
        Some(resources.uniform(device, &bytes)?)
    } else {
        None
    };

    let mut background = BackgroundDraws::default();
    let mut visibility_draws = Vec::new();
    let mut opaque_draws = Vec::new();
    let mut pre_draws = Vec::new();

    let row = resources.begin_view(pass.objects.len());
    for (object_index, obj) in pass.objects.iter().enumerate() {
        let prepared = &meshes[object_index];
        let m = &prepared.mesh;
        let clip = prepared
            .static_vertices
            .then(|| planar::ObjectClip::new(view_proj, obj.model, capture.map(|v| v.plane)));
        let culled = clip
            .as_ref()
            .is_some_and(|c| !c.visible(m.aabb_min, m.aabb_max));
        if culled && capture.is_some() {
            continue;
        }
        let surface_idx = primary.and_then(|p| p.surfaces.get(&obj.object_key).copied());
        let map = obj.lightmap.filter(|m| {
            m.baked_model
                .is_none_or(|a| obj.model.abs_diff_eq(Mat4::from_cols_array(&a), 0.0001))
        });
        let mut lightmap = None;
        if let Some(m) = map
            && m.scale > 0.
            && let Some(texture) = cache.texture_by_uid(device, &pass.assets, m.texture)?
        {
            lightmap = Some(texture.view.clone());
        }
        let scale = map.filter(|_| lightmap.is_some()).map_or(0., |m| m.scale);
        let obj_buf = if capture.is_some() {
            object_uniforms[object_index].clone()
        } else {
            let mut obj_bytes = Vec::with_capacity(if pre.is_some() { 240 } else { 160 });
            obj_bytes.extend_from_slice(&matrix_bytes(obj.model));
            obj_bytes.extend_from_slice(&matrix_bytes(obj.normal_to_world));
            let excluded = if prepared.static_vertices {
                excluded_lights(prepared.world_center, prepared.world_extent, punctual)
            } else {
                0
            };
            for value in map.map_or([0.; 4], |m| m.uv_transform).into_iter().chain([
                scale,
                u8::from(obj.receive_shadow) as f32,
                (excluded & 0xffff) as f32,
                (excluded >> 16) as f32,
            ]) {
                obj_bytes.extend_from_slice(&value.to_le_bytes());
            }
            if pre.is_some() {
                post::append_previous(&mut obj_bytes, prev_post, pass, size, obj);
            }
            let obj_buf = resources.uniform(device, &obj_bytes)?;
            object_uniforms.push(obj_buf.clone());
            obj_buf
        };

        // Captures share the main view's uniform rows, including off-camera
        // geometry. A caster outside the camera can still affect an atlas tile.
        let shadow_update = update.is_some() && obj.cast_shadow;
        if culled && !shadow_update {
            continue;
        }
        let (vb, vbytes, ib, ibytes, submeshes) = (
            &m.vertex_buffer,
            m.vertex_bytes,
            &m.index_buffer,
            m.index_bytes,
            &m.submeshes,
        );

        let slots = resources.object(row + object_index, submeshes.len());
        for (slot_idx, sub) in submeshes.iter().enumerate() {
            let slot = (obj.object_key, slot_idx);
            if capture.is_some_and(|v| v.excluded == Some(slot)) {
                continue;
            }
            let skip_view = culled
                || (submeshes.len() > 1
                    && clip
                        .as_ref()
                        .is_some_and(|c| !c.visible(sub.aabb_min, sub.aabb_max)));
            if skip_view && !shadow_update {
                continue;
            }
            let lens_idx = primary.and_then(|p| p.lenses.get(&slot).copied());
            let mat_uid = obj
                .materials
                .get(slot_idx)
                .and_then(|o| *o)
                .map(|h| h.uid)
                .or(sub.default_material)
                .unwrap_or_else(builtin_uids::default_material);

            let material = match materials.resolved.entry(mat_uid) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(PreparedMaterial::resolve(
                        device,
                        shaders,
                        cache,
                        pass,
                        mat_uid,
                        materials.keys,
                    )?)
                }
            };
            let PreparedMaterial {
                key: mut fkey,
                shader_uid,
                alpha,
                double_sided,
                transmissive,
                mat_buf,
                bc_view,
                norm_view,
                mr_view,
                occ_view,
                emi_view,
                detail_view,
                mat_sampler,
            } = material.clone();
            let fb = cache.fallbacks();
            let shadow_sampler = fb.shadow_sampler.clone();
            let lm_view = lightmap.clone().unwrap_or_else(|| fb.white_view.clone());

            let use_mask = alpha == AlphaMode::Mask;
            let transparent = matches!(alpha, AlphaMode::Blend | AlphaMode::Additive);
            let make_static_draw = |pipe: &Pipeline, bindings| ForwardDraw {
                pipeline: pipe.raw.clone(),
                bindings,
                vertex_buffer: vb.clone(),
                vertex_bytes: vbytes,
                index_buffer: ib.clone(),
                index_bytes: ibytes,
                first_index: sub.first_index,
                index_count: sub.index_count,
                base_vertex: sub.base_vertex,
            };

            if !transparent
                && obj.cast_shadow
                && let Some(batch) = update.as_deref_mut()
                && let Some(key) = shaders.shadow(use_mask, double_sided)
            {
                let pipe = &pipelines[&key];
                for tile in &mut batch.tiles {
                    if !tile.visible(obj.model, sub.aabb_min, sub.aabb_max) {
                        continue;
                    }
                    let bindings = batch.resources.bindings(
                        device,
                        pipe,
                        &[
                            ("shadow", &tile.uniform),
                            ("object", &obj_buf),
                            ("surface", &mat_buf),
                        ],
                        &[("albedo", &bc_view)],
                        &[("linear_sampler", &mat_sampler)],
                    )?;
                    tile.draws.push(make_static_draw(pipe, bindings));
                }
            }
            if skip_view {
                continue;
            }
            if !transparent
                && let Some(shadow_view_buf) = depth_uniform.as_ref()
                && let Some(key) = shaders.shadow(true, double_sided)
            {
                let pipe = &pipelines[&key];
                let bindings = slots[slot_idx * 2].get(
                    device,
                    pipe,
                    &[
                        ("shadow", shadow_view_buf),
                        ("object", &obj_buf),
                        ("surface", &mat_buf),
                    ],
                    &[("albedo", &bc_view)],
                    &[("linear_sampler", &mat_sampler)],
                )?;
                visibility_draws.push(make_static_draw(pipe, bindings));
            }
            if let Some(pre) = pre
                && !transparent
            {
                let pipe = &pipelines[&pre.pipeline(shaders, double_sided)?];
                let flags = usize::from(use_mask)
                    + 2 * usize::from(shader_uid == builtin_uids::lit_shader());
                let bindings = slots[slot_idx * 2].get(
                    device,
                    pipe,
                    &[
                        ("geometry", &pre.uniform),
                        ("instance", &obj_buf),
                        ("surface", &mat_buf),
                        ("mask", &pre.masks[flags]),
                    ],
                    &[("albedo", &bc_view)],
                    &[("linear_sampler", &mat_sampler)],
                )?;
                pre_draws.push(make_static_draw(pipe, bindings));
            }

            fkey.reuse_depth = reuse_depth && !transparent;
            let planar_index = if transmissive { lens_idx } else { surface_idx };
            let chosen_view_buf = planar_index
                .and_then(|idx| receiver_uniforms.get(idx))
                .cloned()
                .unwrap_or_else(|| view_buf.clone());

            let deferred = DeferredForwardDraw {
                pipeline_key: fkey,
                slot_row: row + object_index,
                slot_index: slot_idx,
                slot_count: submeshes.len(),
                view_buf: chosen_view_buf,
                obj_buf: obj_buf.clone(),
                mat_buf,
                bc_view,
                norm_view,
                mr_view,
                occ_view,
                emi_view,
                detail_view,
                lightmap_view: lm_view,
                shadow_view: shadow_view.clone(),
                irr_view: irr_view.clone(),
                pre_view: pre_view.clone(),
                brdf_view: brdf_view.clone(),
                mat_sampler,
                shadow_sampler,
                ibl_sampler: ibl_sampler.clone(),
                planar_index,
                transmissive,
                vertex_buffer: vb.clone(),
                vertex_bytes: vbytes,
                index_buffer: ib.clone(),
                index_bytes: ibytes,
                first_index: sub.first_index,
                index_count: sub.index_count,
                base_vertex: sub.base_vertex,
            };

            if transparent {
                let center =
                    (Vec3::from_array(sub.aabb_min) + Vec3::from_array(sub.aabb_max)) * 0.5;
                let z = (obj.model.transform_point3(center) - eye).dot(forward);
                background.transparent.push((z, deferred));
            } else {
                opaque_draws.push(deferred);
            }
        }
    }

    background.transparent.sort_by(|a, b| b.0.total_cmp(&a.0));
    background.sky = if let Some(sk) = shaders.skybox()
        && let Some(sp) = pipelines.get(&sk)
    {
        let mut sky_bytes = Vec::with_capacity(112);
        sky_bytes.extend_from_slice(&matrix_bytes(inv_view_proj));
        for f in [
            eye.x,
            eye.y,
            eye.z,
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
        let bg = resources.bindings(
            device,
            sp,
            &[("sky", &sky_buf)],
            &[("skybox_map", &sky_view)],
            &[("skybox_sampler", &ibl_sampler)],
        )?;
        Some(ScreenDraw {
            pipeline: sp.raw.clone(),
            bindings: bg,
        })
    } else {
        None
    };

    Ok(PreparedForward {
        visibility_draws,
        pre_draws,
        opaque_draws,
        background,
    })
}

/// Resolves deferred graph-managed SRVs (AO / SSR / Planar / OpaqueSnapshot) via `DrawResources`
/// and records every forward draw call onto the active `gpu::RenderPass`.
#[allow(clippy::too_many_arguments)]
pub fn record_deferred_draws(
    device: &dyn gpu::Device,
    rp: &mut gpu::RenderPass<'_>,
    env: &mut PipelineExecEnv<'_>,
    draws: &[DeferredForwardDraw],
    screen_ao: Option<&gfx::TextureView>,
    refl_depth: Option<&gfx::TextureView>,
    refl_vel: Option<&gfx::TextureView>,
    refl_hist: Option<&gfx::TextureView>,
    snapshot: Option<&gfx::TextureView>,
    planar_views: &[Option<gfx::TextureView>],
) -> Result<()> {
    for d in draws {
        let fp = &env.pipelines[&d.pipeline_key];
        let planar_view = if let Some(idx) = d.planar_index
            && let Some(Some(v)) = planar_views.get(idx)
        {
            v
        } else if d.transmissive {
            snapshot.unwrap_or(&env.black_view)
        } else {
            &env.black_view
        };
        let slots = env.resources.object(d.slot_row, d.slot_count);
        let bg = slots[d.slot_index * 2 + 1].get(
            device,
            fp,
            &[
                ("view", &d.view_buf),
                ("object", &d.obj_buf),
                ("material", &d.mat_buf),
            ],
            &[
                ("base_color_texture", &d.bc_view),
                ("normal_texture", &d.norm_view),
                ("mr_texture", &d.mr_view),
                ("occlusion_texture", &d.occ_view),
                ("emissive_texture", &d.emi_view),
                ("detail_texture", &d.detail_view),
                ("reflection_depth", refl_depth.unwrap_or(&d.shadow_view)),
                ("reflection_velocity", refl_vel.unwrap_or(&env.black_view)),
                ("reflection_history", refl_hist.unwrap_or(&env.black_view)),
                ("planar_color", planar_view),
                ("lightmap", &d.lightmap_view),
                ("shadow_map", &d.shadow_view),
                ("irradiance_map", &d.irr_view),
                ("prefilter_map", &d.pre_view),
                ("brdf_lut", &d.brdf_view),
                ("screen_ao", screen_ao.unwrap_or(&env.white_view)),
            ],
            &[
                ("base_color_sampler", &d.mat_sampler),
                ("shadow_sampler", &d.shadow_sampler),
                ("ibl_sampler", &d.ibl_sampler),
            ],
        )?;
        rp.set_pipeline(&fp.raw);
        rp.set_bind_group(0, &bg);
        rp.set_vertex_buffer(0, &d.vertex_buffer, 0..d.vertex_bytes);
        rp.set_index_buffer(&d.index_buffer, 0..d.index_bytes, gpu::IndexFormat::U32);
        rp.draw_indexed(
            d.first_index..d.first_index + d.index_count,
            d.base_vertex,
            0..1,
        );
    }
    Ok(())
}

/// Depth (+ optional velocity) geometry pre-pass required by AO / TAA / SSR / Fog / DOF / MotionBlur.
pub struct PrePassFeature;

impl RenderFeature for PrePassFeature {
    fn prepare(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        view.prepare_post(graph, scene)
    }

    fn name(&self) -> &'static str {
        "PrePassFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(role) = view
            .post_prepared
            .as_ref()
            .and_then(|p| p.geometry.as_ref())
            .map(|g| g.role)
        else {
            return Ok(());
        };
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let pre_draws = view
            .forward_prepared
            .as_mut()
            .map(|f| std::mem::take(&mut f.pre_draws))
            .unwrap_or_default();
        let depth_target = scene.prepass_depth.unwrap_or(scene.depth);

        let mut pass = graph.add_raster_pass(role);
        if let Some(vel) = scene.velocity {
            pass.use_color_target(0, vel, AttachmentAccess::WriteClear([0.0; 4]));
        }
        pass.use_depth_stencil(depth_target, AttachmentAccess::WriteClear(1.0));
        pass.execute(move |ctx| {
            let rp = ctx.render_pass()?;
            for d in &pre_draws {
                d.record(rp);
            }
            Ok(())
        });
        Ok(())
    }
}

/// Main Forward Opaque shading pass; merges with `SkyboxFeature` and `TransparentFeature`
/// into a single RHI RenderPass whenever no intermediate snapshot/exterior pass intervenes.
pub struct ForwardOpaqueFeature;

impl RenderFeature for ForwardOpaqueFeature {
    fn prepare(
        &self,
        _graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        self.prepare_draws(view, scene.reuse_depth)
    }

    fn name(&self) -> &'static str {
        "ForwardOpaqueFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let draws = view
            .forward_prepared
            .as_mut()
            .map(|f| std::mem::take(&mut f.opaque_draws))
            .unwrap_or_default();
        let clear = view.pass.clear;

        let mut pass = graph.add_raster_pass("ForwardOpaque");
        let _shadow = pass.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
        let ao_tok = scene
            .screen_ao
            .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS));
        let (ssr_hist_tok, refl_depth_tok, refl_vel_tok) = if let Some(hist) = scene.ssr_history {
            (
                Some(pass.read_texture(hist, ResourceStateFlags::SHADER_READ_PS)),
                scene
                    .prepass_depth
                    .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS)),
                scene
                    .velocity
                    .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS)),
            )
        } else {
            (None, None, None)
        };
        let mut planar_toks = vec![None; scene.planar_colors.len()];
        for d in &draws {
            if let Some(idx) = d.planar_index
                && idx < planar_toks.len()
                && planar_toks[idx].is_none()
            {
                planar_toks[idx] = Some(
                    pass.read_texture(scene.planar_colors[idx], ResourceStateFlags::SHADER_READ_PS),
                );
            }
        }

        pass.use_color_target(0, scene.scene_color, AttachmentAccess::WriteClear(clear));
        if scene.reuse_depth {
            pass.use_depth_readonly_from_blackboard::<SceneTextures>()?;
        } else {
            pass.use_depth_stencil_from_blackboard::<SceneTextures>(AttachmentAccess::WriteClear(
                1.0,
            ))?;
        }

        pass.execute(move |ctx| {
            let ao_view = ao_tok.map(|t| ctx.texture_srv(t).cloned()).transpose()?;
            let rd_view = refl_depth_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let rv_view = refl_vel_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let rh_view = ssr_hist_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let mut planar_views = Vec::with_capacity(planar_toks.len());
            for tok in planar_toks {
                planar_views.push(tok.map(|t| ctx.texture_srv(t).cloned()).transpose()?);
            }
            let device = ctx.device();
            let (rp, env) = ctx.split_raster_and_env()?;
            record_deferred_draws(
                device,
                rp,
                env,
                &draws,
                ao_view.as_ref(),
                rd_view.as_ref(),
                rv_view.as_ref(),
                rh_view.as_ref(),
                None,
                &planar_views,
            )
        });
        Ok(())
    }
}

#[derive(RgPassParams)]
struct OpaqueSnapshotParams {
    #[rg(read_ps, name = "src")]
    src: RgHandle<TextureTag>,
    #[rg(from_blackboard)]
    depth: FromBlackboard<SceneDepthRead>,
}

/// Captures HDR opaque + sky radiance for transmissive glass refraction using
/// `#[derive(RgPassParams)]` + `#[rg(from_blackboard)]`.
pub struct OpaqueSnapshotFeature;

impl RenderFeature for OpaqueSnapshotFeature {
    fn prepare(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        if view.has_transmitting {
            scene.opaque_snapshot = Some(graph.create_texture(
                "OpaqueSnapshot",
                crate::render::graph::RgTextureDesc::d2(
                    view.size[0],
                    view.size[1],
                    super::SCENE_COLOR,
                ),
            ));
        }
        Ok(())
    }

    fn name(&self) -> &'static str {
        "OpaqueSnapshotFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let Some(snapshot_tex) = scene.opaque_snapshot else {
            return Ok(());
        };
        let pipe_key = view.shaders.opaque_snapshot()?;
        let pipe = &view.pipelines[&pipe_key];
        let raw_pipe = pipe.raw.clone();
        let layout = pipe.layout.clone();
        let reflection = pipe.bindings.clone();

        let mut pass = graph.add_raster_pass("OpaqueSnapshot");
        let bound = pass.bind_params(OpaqueSnapshotParams {
            src: scene.scene_color,
            depth: FromBlackboard::new(),
        })?;
        pass.use_color_target(0, snapshot_tex, AttachmentAccess::WriteOverwrite);
        pass.execute(move |ctx| {
            let bindings =
                ctx.build_params_bind_group::<OpaqueSnapshotParams>(&bound, &layout, &reflection)?;
            let rp = ctx.render_pass()?;
            rp.set_pipeline(&raw_pipe);
            rp.set_bind_group(0, &bindings);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        Ok(())
    }
}

/// Translucent and refractive glass draws rendered back-to-front over opaque + sky.
pub struct TransparentFeature;

impl RenderFeature for TransparentFeature {
    fn name(&self) -> &'static str {
        "TransparentFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let draws: Vec<DeferredForwardDraw> = view
            .forward_prepared
            .as_mut()
            .map(|f| {
                std::mem::take(&mut f.background.transparent)
                    .into_iter()
                    .map(|(_, d)| d)
                    .collect()
            })
            .unwrap_or_default();
        if draws.is_empty() {
            return Ok(());
        }
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let needs_snapshot = draws.iter().any(|d| d.transmissive);

        let mut pass = graph.add_raster_pass("Transparent");
        let _shadow = pass.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
        let ao_tok = scene
            .screen_ao
            .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS));
        let (ssr_hist_tok, refl_depth_tok, refl_vel_tok) = if let Some(hist) = scene.ssr_history {
            (
                Some(pass.read_texture(hist, ResourceStateFlags::SHADER_READ_PS)),
                scene
                    .prepass_depth
                    .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS)),
                scene
                    .velocity
                    .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS)),
            )
        } else {
            (None, None, None)
        };
        let snapshot_tok = if needs_snapshot {
            scene
                .opaque_snapshot
                .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS))
        } else {
            None
        };
        let mut planar_toks = vec![None; scene.planar_colors.len()];
        for d in &draws {
            if let Some(idx) = d.planar_index
                && idx < planar_toks.len()
                && planar_toks[idx].is_none()
            {
                planar_toks[idx] = Some(
                    pass.read_texture(scene.planar_colors[idx], ResourceStateFlags::SHADER_READ_PS),
                );
            }
        }

        pass.use_color_target(0, scene.scene_color, AttachmentAccess::ReadModifyWrite);
        pass.use_depth_readonly_from_blackboard::<SceneTextures>()?;

        pass.execute(move |ctx| {
            let ao_view = ao_tok.map(|t| ctx.texture_srv(t).cloned()).transpose()?;
            let rd_view = refl_depth_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let rv_view = refl_vel_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let rh_view = ssr_hist_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let snap_view = snapshot_tok
                .map(|t| ctx.texture_srv(t).cloned())
                .transpose()?;
            let mut planar_views = Vec::with_capacity(planar_toks.len());
            for tok in planar_toks {
                planar_views.push(tok.map(|t| ctx.texture_srv(t).cloned()).transpose()?);
            }
            let device = ctx.device();
            let (rp, env) = ctx.split_raster_and_env()?;
            record_deferred_draws(
                device,
                rp,
                env,
                &draws,
                ao_view.as_ref(),
                rd_view.as_ref(),
                rv_view.as_ref(),
                rh_view.as_ref(),
                snap_view.as_ref(),
                &planar_views,
            )
        });
        Ok(())
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::*;
    use crate::foundation::math::Quat;

    #[test]
    fn light_mask_is_conservative_across_both_uniform_halves() {
        let mut lights: [PackedPunctual; 32] = std::array::from_fn(|_| PackedPunctual {
            pos_kind: [2., 0., 0., 1.],
            dir_range: [1., 0., 0., 1.],
            color_intensity: [1.; 4],
            cone_params: [0.; 4],
            area: [0.; 4],
        });
        // Tangent spheres stay eligible, even if the light points away.
        lights[0].pos_kind[0] = 2.005;
        lights[15].pos_kind = [1.5, 0., 0., 3.]; // Entire box behind the emitter
        lights[16].pos_kind = [-1.5, 0., 0., 3.];
        lights[17].pos_kind = [0.5, 0., 0., 3.]; // Plane crosses the box
        lights[31].pos_kind = [1.8, 1.8, 0., 2.];
        let mask = excluded_lights(Vec3::ZERO, Vec3::ONE, &lights);
        assert_eq!(mask, (1 << 31) | (1 << 15) | 1);
        assert_eq!(excluded_lights(Vec3::NAN, Vec3::ONE, &lights), 0);
        assert_eq!(excluded_lights(Vec3::ZERO, Vec3::ONE, &[]), 0);
    }

    #[test]
    fn shared_bounds_enclose_rotated_and_mirrored_instances() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(-0.7, 3., 0.1),
            Quat::from_rotation_y(0.2) * Quat::from_rotation_z(-0.9),
            Vec3::new(3., -2., 1.),
        );
        let (center, half) = world_bounds(model, [-2., -1., 0.], [3., 1., 2.]);
        for x in [-2., 3.] {
            for y in [-1., 1.] {
                for z in [0., 2.] {
                    let p = model.transform_point3(Vec3::new(x, y, z));
                    assert!((p - center).abs().cmple(half + Vec3::splat(1e-5)).all());
                }
            }
        }
    }
}
