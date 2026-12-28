//! Pass-level `@group(0)` view uniform, IBL, skybox, and planar capture resource builders.
//! Extracted out of `FrameRendererLists` to isolate per-view Pass uniform assembly from
//! coarse culling and `RendererList` compilation.

use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3, Vec4};
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    MAX_PLANAR_RECEIVERS, PackedLights, SCENE_COLOR, SkyDraw, VIEW_UNIFORM_BYTES,
    pack_user_globals, pack_view_uniform, planar, post,
};
use crate::render::pbr::{PbrPass, matrix_bytes};
use crate::render::resource::GpuResourceCache;
use crate::render::shader::{PipelineCache, ShaderIndex};
use crate::rhi::{gfx, gpu};

/// Pass-level IBL and shadow sampler resources bound once in `@group(0)`.
#[derive(Clone)]
pub struct ForwardIblResources {
    pub irr_view: gfx::TextureView,
    pub irradiance_volume: Option<gfx::Buffer>,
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
    pub primary_view_buf: gfx::Buffer,
    pub user_globals_buf: gfx::Buffer,
    pub ibl: ForwardIblResources,
    pub primary_sky: Option<SkyDraw>,
    pub planar_views: Vec<PlanarCaptureResources>,
    pub clip_depth: bool,
}

/// Builds Pass-level `@group(0)` uniform buffers, IBL views, skybox draws, and planar capture
/// view/depth uniforms once per view, returning `(ViewPassResources, planar_receivers)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_view_pass_resources(
    device: &dyn gpu::Device,
    shader_index: &ShaderIndex,
    pipelines: &PipelineCache,
    cache: &mut GpuResourceCache,
    resources: &mut DrawResources,
    pass: &PbrPass,
    lights: &PackedLights,
    view_proj: Mat4,
    eye: Vec3,
    shadow_size: u32,
    post_plan: Option<&post::ViewPostPlan>,
    captures: &planar::Captures,
    clip_depth: bool,
    animation_seconds: f32,
    prev_animation_seconds: f32,
    frame_number: u64,
    scene_color_format: gfx::Format,
) -> Result<(ViewPassResources, Vec<([f32; 4], [f32; 4])>)> {
    let (sky_view, irr_view, pre_view, pre_max_mip, brdf_view, ibl_sampler, has_ibl, irradiance_volume, atlas_offset) =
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
                gpu_ibl.irradiance_volume.clone(),
                gpu_ibl.local_reflections_offset,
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
                None,
                0,
            )
        };
    let shadow_sampler = cache.fallbacks().shadow_sampler.clone();
    let ibl = ForwardIblResources {
        irr_view,
        irradiance_volume,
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
                         transform: [f32; 4],
                         receivers: &[([f32; 4], [f32; 4])]|
     -> Result<gfx::Buffer> {
        let exposure = if pass.post_process.enabled() && post_plan.is_some() || is_capture {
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
            atlas_offset,
            pass.global_params.baked_lighting_blend,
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
        for i in 0..MAX_PLANAR_RECEIVERS {
            let (rec_plane, rec_tr) = receivers.get(i).copied().unwrap_or(([0.0; 4], [0.0; 4]));
            for x in rec_plane.into_iter().chain(rec_tr) {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
        pass.baked_light_occlusion.append_uniform(
            &mut bytes,
            vp,
            is_capture.then(|| Vec4::from_array(plane)),
            post_plan
                .filter(|_| !is_capture && pass.post_process.taa)
                .map(|p| (p.next.jitter, p.next.size)),
        );
        debug_assert_eq!(bytes.len(), VIEW_UNIFORM_BYTES);
        resources.uniform(device, &bytes)
    };

    let make_sky = |resources: &mut DrawResources,
                    vp: Mat4,
                    cam_eye: Vec3,
                    exposure: f32,
                    color_format: gfx::Format|
     -> Result<Option<SkyDraw>> {
        let Some(sk) = shader_index
            .skybox(color_format)
            .filter(|k| pipelines.contains_key(k))
        else {
            return Ok(None);
        };
        let sky_buf = resources.uniform_pod(
            device,
            &crate::render::features::SkyViewGpu {
                inv_view_projection: vp.inverse().to_cols_array_2d(),
                eye: [cam_eye.x, cam_eye.y, cam_eye.z, 1.0],
                params: [
                    pass.environment.skybox_intensity,
                    exposure,
                    has_ibl,
                    if pass.environment.probe.is_some() {
                        1.0
                    } else {
                        0.0
                    },
                ],
                ambient_color: [
                    pass.environment.ambient_color[0] * pass.environment.ambient_intensity,
                    pass.environment.ambient_color[1] * pass.environment.ambient_intensity,
                    pass.environment.ambient_color[2] * pass.environment.ambient_intensity,
                    1.0,
                ],
            },
        )?;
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

    let planar_receivers: Vec<([f32; 4], [f32; 4])> = captures
        .views
        .iter()
        .map(|pv| (pv.receiver.to_array(), pv.transform.to_array()))
        .collect();
    let primary_view_buf = make_view_buf(
        resources,
        view_proj,
        eye,
        false,
        [0.0; 4],
        [0.0; 4],
        &planar_receivers,
    )?;
    let primary_exposure = if pass.post_process.enabled() && post_plan.is_some() {
        1.0
    } else {
        pass.exposure
    };
    let primary_sky = make_sky(
        resources,
        view_proj,
        eye,
        primary_exposure,
        scene_color_format,
    )?;

    let mut planar_views = Vec::with_capacity(captures.views.len());
    for pv in &captures.views {
        let near_view_buf = make_view_buf(
            resources,
            pv.view_proj,
            pv.eye,
            true,
            pv.plane.to_array(),
            pv.capture.to_array(),
            &[],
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
        let (far_view_buf, far_depth_buf, sky_vp, sky_eye) = if let Some(far) = pv.diverging() {
            let fvb = make_view_buf(
                resources,
                far.view_proj,
                far.eye,
                true,
                far.plane.to_array(),
                far.capture.to_array(),
                &[],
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
        let sky = make_sky(resources, sky_vp, sky_eye, 1.0, SCENE_COLOR)?;
        planar_views.push(PlanarCaptureResources {
            near_view_buf,
            near_depth_buf,
            far_view_buf,
            far_depth_buf,
            sky,
        });
    }

    let user_globals_bytes = pack_user_globals(
        animation_seconds,
        prev_animation_seconds,
        pass.dt,
        frame_number,
        &pass.global_params,
    );
    let user_globals_buf = resources.uniform(device, &user_globals_bytes)?;

    Ok((
        ViewPassResources {
            primary_view_buf,
            user_globals_buf,
            ibl,
            primary_sky,
            planar_views,
            clip_depth,
        },
        planar_receivers,
    ))
}
