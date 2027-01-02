//! Independent screen-space post-processing `RenderFeature`s coordinated exclusively via
//! `PostChainState` on the RenderGraph `Blackboard`. Each feature allocates its own transient
//! targets and small `GpuUniform` payload only when enabled, and binds resources via
//! `#[derive(RgPassParams)]` + `common::add_fullscreen_pass`.
use super::*;
use crate::foundation::Error;

/// Ordered list of post-processing features executed after transparency under the `PostProcess` scope.
pub const POST_FEATURES: &[&(dyn RenderFeature + Sync)] = &[
    &FogFeature,
    &TemporalFeature,
    &AutoExposureFeature,
    &DepthOfFieldFeature,
    &MotionBlurFeature,
    &BloomFeature,
    &LocalExposureFeature,
    &CUSTOM_POST_BEFORE_TONEMAP,
    &ColorFeature,
    &CUSTOM_POST_AFTER_TONEMAP,
    &FinalFeature,
];

pub const CUSTOM_POST_BEFORE_TRANSPARENCY: CustomPostFeature =
    CustomPostFeature(crate::fileloader::shader_v2::PostStage::BeforeTransparency);
pub const CUSTOM_POST_BEFORE_TONEMAP: CustomPostFeature =
    CustomPostFeature(crate::fileloader::shader_v2::PostStage::BeforeTonemap);
pub const CUSTOM_POST_AFTER_TONEMAP: CustomPostFeature =
    CustomPostFeature(crate::fileloader::shader_v2::PostStage::AfterTonemap);

fn create_post_tex(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    name: &str,
    size: Size,
) -> RgHandle<TextureTag> {
    graph.create_texture(name, RgTextureDesc::d2(size[0], size[1], SCENE_COLOR))
}

fn require_depth(chain: &PostChainState, role: &str) -> Result<RgHandle<TextureTag>> {
    chain
        .depth
        .ok_or_else(|| Error(format!("missing prepass depth for post pass '{role}'")))
}

fn require_velocity(chain: &PostChainState, role: &str) -> Result<RgHandle<TextureTag>> {
    chain
        .velocity
        .ok_or_else(|| Error(format!("missing velocity texture for post pass '{role}'")))
}

// ---------------------------------------------------------------------------
// 1. Pre-opaque Screen-Space Ambient Occlusion
// ---------------------------------------------------------------------------

pub struct PostPreAoFeature;

impl RenderFeature for PostPreAoFeature {
    fn name(&self) -> &'static str {
        "PostPreAoFeature"
    }

    fn prepare(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        if view
            .prepared
            .post
            .as_ref()
            .is_some_and(|post| post.plan.ao)
        {
            scene.screen_ao = Some(graph.create_texture(
                "ScreenAO",
                RgTextureDesc::d2(view.size[0], view.size[1], SCENE_COLOR),
            ));
        }
        Ok(())
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.ao {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let depth = require_depth(&chain, "post_ao")?;
        let screen_ao = chain
            .screen_ao
            .ok_or_else(|| Error("AO requires a prepared ScreenAO target".into()))?;

        let ubo = post.frame.ao_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let ao_key = view.shader_index.fullscreen_key("post_ao", SCENE_COLOR, &[])?;
        let denoise_key = view
            .shader_index
            .fullscreen_key("post_denoise", SCENE_COLOR, &[])?;

        let ao_size = if post.plan.ao_full_res {
            view.size
        } else {
            half(view.size)
        };
        let mut scoped = graph.scope("PostAO");
        let visibility = create_post_tex(&mut scoped, "Post_visibility", ao_size);

        common::add_fullscreen_pass(
            &mut scoped,
            "PostAO",
            visibility,
            PostAoParams {
                params: params_buf.clone(),
                depth_tex: depth,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&ao_key),
        )?;
        common::add_fullscreen_pass(
            &mut scoped,
            "PostAODenoise",
            screen_ao,
            PostDenoiseParams {
                params: params_buf,
                depth_tex: depth,
                src: visibility,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&denoise_key),
        )
    }
}

// ---------------------------------------------------------------------------
// 2. Volumetric Fog & Sunlit Dust Motes
// ---------------------------------------------------------------------------

pub struct FogFeature;

impl RenderFeature for FogFeature {
    fn name(&self) -> &'static str {
        "FogFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.fog {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let depth = require_depth(&chain, "post_scatter")?;
        let params_buf = match &post.atmosphere_buf {
            Some(buf) => buf.clone(),
            None => {
                let ubo = post
                    .frame
                    .atmosphere_uniform(&view.pass.post_process, post.local_fog_mask);
                view.resources.uniform_pod(view.device, &ubo)?
            }
        };
        let scatter_key = view
            .shader_index
            .fullscreen_key("post_scatter", SCENE_COLOR, &[])?;
        let local = post.local_fog_mask != 0;
        let fog_role = if local { "post_fog_local" } else { "post_fog" };
        let fog_key = view
            .shader_index
            .fullscreen_key(fog_role, SCENE_COLOR, &[])?;
        let draw_dust = post.plan.dust && post.has_shadow_sun;
        let dust_key = if draw_dust {
            Some(post_dust_key(view.shader_index, SCENE_COLOR)?)
        } else {
            None
        };

        let mut scoped = graph.scope("Fog");
        let sun_cascades = view
            .prepared
            .view_pass_data
            .as_ref()
            .and_then(|data| data.ibl.sun_cascades.as_ref())
            .unwrap_or(&params_buf)
            .clone();
        let atmosphere = || PostScatterParams {
            sun_cascades: sun_cascades.clone(),
            params: params_buf.clone(),
            depth_tex: depth,
            sun_depth: chain.shadow_atlas,
        };
        let scatter = create_post_tex(&mut scoped, "Post_scatter", half(view.size));
        common::add_fullscreen_pass(
            &mut scoped,
            "FogScatter",
            scatter,
            atmosphere(),
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&scatter_key),
        )?;

        let local_scatter = if local {
            let key = view
                .shader_index
                .fullscreen_key("post_local_scatter", SCENE_COLOR, &[])?;
            let view_data = view
                .prepared
                .view_pass_data
                .as_ref()
                .ok_or_else(|| Error("local fog requires the primary view".into()))?;
            let tex = create_post_tex(&mut scoped, "Post_local_scatter", half(half(view.size)));
            common::add_fullscreen_pass(
                &mut scoped,
                "FogLocalScatter",
                tex,
                PostLocalScatterParams {
                    atmosphere: atmosphere(),
                    fog_view: view_data.primary_view_buf.clone(),
                    tiles: FogTiles,
                },
                move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&key),
            )?;
            Some(tex)
        } else {
            None
        };

        let fog_out = create_post_tex(&mut scoped, "Post_fog", view.size);
        {
            enum FogBound {
                Sun(PostFogParamsBound),
                Local(PostFogLocalParamsBound),
            }
            let mut pass = scoped.add_raster_pass("FogComposite");
            let fog = PostFogParams {
                params: params_buf.clone(),
                src: chain.color,
                depth_tex: depth,
                aux: scatter,
            };
            let fog_bound = match local_scatter {
                Some(local_scatter) => {
                    FogBound::Local(pass.bind_params(PostFogLocalParams { fog, local_scatter })?)
                }
                None => FogBound::Sun(pass.bind_params(fog)?),
            };
            let dust_bound = if let Some(dk) = dust_key {
                Some((
                    dk,
                    pass.bind_params(PostDustParams {
                        sun_cascades,
                        params: params_buf,
                        depth_tex: depth,
                        sun_depth: chain.shadow_atlas,
                    })?,
                ))
            } else {
                None
            };
            pass.use_color_target(0, fog_out, AttachmentAccess::WriteOverwrite);
            pass.execute(move |ctx| {
                let fog_bg = match &fog_bound {
                    FogBound::Sun(bound) => {
                        ctx.build_params_bind_group_with::<PostFogParams, _>(bound, |env| {
                            let (_, layout, reflection) =
                                env.pipelines.fullscreen_entry(&fog_key)?;
                            Ok((layout, reflection))
                        })?
                    }
                    FogBound::Local(bound) => ctx
                        .build_params_bind_group_with::<PostFogLocalParams, _>(bound, |env| {
                            let (_, layout, reflection) =
                                env.pipelines.fullscreen_entry(&fog_key)?;
                            Ok((layout, reflection))
                        })?,
                };
                let dust_bg = if let Some((dk, ref db)) = dust_bound {
                    Some((
                        dk,
                        ctx.build_params_bind_group_with::<PostDustParams, _>(db, |env| {
                            let (_, layout, reflection) = env.pipelines.fullscreen_entry(&dk)?;
                            Ok((layout, reflection))
                        })?,
                    ))
                } else {
                    None
                };
                let (rp, env) = ctx.split_raster_and_env()?;
                let (fog_pipe, _, _) = env.pipelines.fullscreen_entry(&fog_key)?;
                rp.set_pipeline(fog_pipe);
                rp.set_bind_group(0, &fog_bg);
                rp.draw(0..3, 0..1);
                if let Some((dk, bg)) = dust_bg {
                    let (dust_pipe, _, _) = env.pipelines.fullscreen_entry(&dk)?;
                    rp.set_pipeline(dust_pipe);
                    rp.set_bind_group(0, &bg);
                    rp.draw(0..6, 0..DUST_INSTANCES);
                }
                Ok(())
            });
        }
        scoped.blackboard_mut().require_mut::<PostChainState>()?.color = fog_out;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 3. Temporal Anti-Aliasing & History Extraction
// ---------------------------------------------------------------------------

pub struct TemporalFeature;

impl RenderFeature for TemporalFeature {
    fn name(&self) -> &'static str {
        "TemporalFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.temporal {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let depth = require_depth(&chain, "post_taa")?;
        let velocity = require_velocity(&chain, "post_taa")?;
        let ubo = post.frame.taa_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let taa_key = post_taa_key(view.shader_index, post.plan.taa_reactive)?;
        let taa_slot = post.next.taa_slot;

        let mut scoped = graph.scope("Temporal");
        let taa_out = create_post_tex(&mut scoped, "Post_taa", view.size);
        scoped.extract_history(taa_out, taa_slot, ResourceStateFlags::SHADER_READ_PS)?;
        common::add_fullscreen_pass(
            &mut scoped,
            "TemporalAA",
            taa_out,
            PostTaaParams {
                params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: chain.color,
                depth_tex: depth,
                velocity,
                history: RgTextureOrExternal::from_option(chain.old_taa, &globals.black_view),
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&taa_key),
        )?;
        scoped.blackboard_mut().require_mut::<PostChainState>()?.color = taa_out;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 4. Auto-Exposure Histogram & Eye Adaptation
// ---------------------------------------------------------------------------

pub struct AutoExposureFeature;

impl RenderFeature for AutoExposureFeature {
    fn name(&self) -> &'static str {
        "AutoExposureFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.exposure {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let ubo = post.frame.exposure_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let hist_key = view
            .shader_index
            .fullscreen_key("post_histogram", SCENE_COLOR, &[])?;
        let adapt_key = view
            .shader_index
            .fullscreen_key("post_adapt", SCENE_COLOR, &[])?;
        let adapt_slot = post.next.adapt_slot;

        let mut scoped = graph.scope("AutoExposure");
        let bins = create_post_tex(&mut scoped, "Post_bins", [64, 1]);
        common::add_fullscreen_pass(
            &mut scoped,
            "ExposureHistogram",
            bins,
            PostHistogramParams { src: chain.color },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&hist_key),
        )?;

        let adapt = create_post_tex(&mut scoped, "Post_adapt", [1, 1]);
        scoped.extract_history(adapt, adapt_slot, ResourceStateFlags::SHADER_READ_PS)?;
        common::add_fullscreen_pass(
            &mut scoped,
            "ExposureAdapt",
            adapt,
            PostAdaptParams {
                params: params_buf,
                src: bins,
                aux: RgTextureOrExternal::from_option(chain.old_adapt, &globals.white_view),
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&adapt_key),
        )?;
        scoped
            .blackboard_mut()
            .require_mut::<PostChainState>()?
            .auto_exposure = Some(adapt);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 5. Depth of Field (CoC Lens -> Bokeh -> Full-Res Composite)
// ---------------------------------------------------------------------------

pub struct DepthOfFieldFeature;

impl RenderFeature for DepthOfFieldFeature {
    fn name(&self) -> &'static str {
        "DepthOfFieldFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.dof {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let depth = require_depth(&chain, "post_lens")?;
        let ubo = post.frame.dof_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let lens_key = view
            .shader_index
            .fullscreen_key("post_lens", SCENE_COLOR, &[])?;
        let bokeh_key = view
            .shader_index
            .fullscreen_key("post_bokeh", SCENE_COLOR, &[])?;
        let dof_key = view
            .shader_index
            .fullscreen_key("post_dof", SCENE_COLOR, &[])?;

        let h = half(view.size);
        let mut scoped = graph.scope("DepthOfField");
        let lens = create_post_tex(&mut scoped, "Post_lens", h);
        common::add_fullscreen_pass(
            &mut scoped,
            "DofLens",
            lens,
            PostLensParams {
                params: params_buf.clone(),
                src: chain.color,
                depth_tex: depth,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&lens_key),
        )?;

        let bokeh = create_post_tex(&mut scoped, "Post_bokeh", h);
        common::add_fullscreen_pass(
            &mut scoped,
            "DofBokeh",
            bokeh,
            PostBokehParams {
                params: params_buf.clone(),
                post_sampler: globals.clamp_sampler.clone(),
                src: lens,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&bokeh_key),
        )?;

        let focused = create_post_tex(&mut scoped, "Post_focused", view.size);
        common::add_fullscreen_pass(
            &mut scoped,
            "DofComposite",
            focused,
            PostDofParams {
                params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: chain.color,
                depth_tex: depth,
                aux: bokeh,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&dof_key),
        )?;
        scoped.blackboard_mut().require_mut::<PostChainState>()?.color = focused;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 6. Camera & Per-Object Motion Blur
// ---------------------------------------------------------------------------

pub struct MotionBlurFeature;

impl RenderFeature for MotionBlurFeature {
    fn name(&self) -> &'static str {
        "MotionBlurFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.motion_blur {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let depth = require_depth(&chain, "post_motion")?;
        let velocity = require_velocity(&chain, "post_motion")?;
        let ubo = post.frame.motion_blur_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let motion_key = view
            .shader_index
            .fullscreen_key("post_motion", SCENE_COLOR, &[])?;

        let mut scoped = graph.scope("MotionBlur");
        let motion_out = create_post_tex(&mut scoped, "Post_motion", view.size);
        common::add_fullscreen_pass(
            &mut scoped,
            "MotionBlur",
            motion_out,
            PostMotionParams {
                params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: chain.color,
                depth_tex: depth,
                velocity,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&motion_key),
        )?;
        scoped.blackboard_mut().require_mut::<PostChainState>()?.color = motion_out;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 7. Bloom & Lens Flare Pyramid
// ---------------------------------------------------------------------------

pub struct BloomFeature;

impl RenderFeature for BloomFeature {
    fn name(&self) -> &'static str {
        "BloomFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.bloom {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let ubo = post.frame.bloom_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let bright_key = post_bright_key(view.shader_index, post.plan.flare)?;
        let down_key = view
            .shader_index
            .fullscreen_key("post_down", SCENE_COLOR, &[])?;
        let up_key = view
            .shader_index
            .fullscreen_key("post_up", SCENE_COLOR, &[])?;

        let h = half(view.size);
        let q = half(h);
        let e = half(q);

        let mut scoped = graph.scope("Bloom");
        let bright = create_post_tex(&mut scoped, "Post_bright", h);
        common::add_fullscreen_pass(
            &mut scoped,
            "BloomBright",
            bright,
            PostBrightParams {
                params: params_buf.clone(),
                post_sampler: globals.clamp_sampler.clone(),
                src: chain.color,
                auto_tex: RgTextureOrExternal::from_option(
                    chain.auto_exposure,
                    &globals.white_view,
                ),
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&bright_key),
        )?;

        let quarter = create_post_tex(&mut scoped, "Post_quarter", q);
        common::add_fullscreen_pass(
            &mut scoped,
            "BloomDownQuarter",
            quarter,
            PostDownParams {
                post_sampler: globals.clamp_sampler.clone(),
                src: bright,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&down_key),
        )?;

        let eighth = create_post_tex(&mut scoped, "Post_eighth", e);
        common::add_fullscreen_pass(
            &mut scoped,
            "BloomDownEighth",
            eighth,
            PostDownParams {
                post_sampler: globals.clamp_sampler.clone(),
                src: quarter,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&down_key),
        )?;

        let up_quarter = create_post_tex(&mut scoped, "Post_up", q);
        common::add_fullscreen_pass(
            &mut scoped,
            "BloomUpQuarter",
            up_quarter,
            PostUpParams {
                params: params_buf.clone(),
                post_sampler: globals.clamp_sampler.clone(),
                src: eighth,
                aux: quarter,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&up_key),
        )?;

        let glow = create_post_tex(&mut scoped, "Post_glow", h);
        common::add_fullscreen_pass(
            &mut scoped,
            "BloomUpHalf",
            glow,
            PostUpParams {
                params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: up_quarter,
                aux: bright,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&up_key),
        )?;

        scoped
            .blackboard_mut()
            .require_mut::<PostChainState>()?
            .bloom_glow = Some(glow);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 8. Local Exposure Moments & Guided Filter
// ---------------------------------------------------------------------------

pub struct LocalExposureFeature;

impl RenderFeature for LocalExposureFeature {
    fn name(&self) -> &'static str {
        "LocalExposureFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.local_exposure {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let ubo = post.frame.local_exposure_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let moments_key = view
            .shader_index
            .fullscreen_key("post_moments", SCENE_COLOR, &[])?;
        let guided_key = view
            .shader_index
            .fullscreen_key("post_guided", SCENE_COLOR, &[])?;

        let q = half(half(view.size));
        let mut scoped = graph.scope("LocalExposure");
        let moments = create_post_tex(&mut scoped, "Post_moments", q);
        common::add_fullscreen_pass(
            &mut scoped,
            "LocalExposureMoments",
            moments,
            PostMomentsParams {
                params: params_buf.clone(),
                src: chain.color,
                auto_tex: RgTextureOrExternal::from_option(
                    chain.auto_exposure,
                    &globals.white_view,
                ),
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&moments_key),
        )?;

        let guided = create_post_tex(&mut scoped, "Post_guided", half(q));
        common::add_fullscreen_pass(
            &mut scoped,
            "LocalExposureGuided",
            guided,
            PostGuidedParams {
                params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: moments,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&guided_key),
        )?;

        scoped
            .blackboard_mut()
            .require_mut::<PostChainState>()?
            .local_guided = Some(guided);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 9. Color Grading, ACES Filmic, Vignette & Chromatic Aberration
// ---------------------------------------------------------------------------

pub struct ColorFeature;

impl RenderFeature for ColorFeature {
    fn name(&self) -> &'static str {
        "ColorFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.enabled {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let ubo = post.frame.color_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let color_key = post_color_key(view.shader_index, post.plan.filmic)?;

        let mut scoped = graph.scope("Color");
        let display = create_post_tex(&mut scoped, "Post_display", view.size);
        common::add_fullscreen_pass(
            &mut scoped,
            "ColorGrading",
            display,
            PostColorParams {
                color_params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: chain.color,
                auto_tex: RgTextureOrExternal::from_option(
                    chain.auto_exposure,
                    &globals.white_view,
                ),
                glow: RgTextureOrExternal::from_option(chain.bloom_glow, &globals.black_view),
                aux: RgTextureOrExternal::from_option(chain.local_guided, &globals.black_view),
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&color_key),
        )?;
        scoped.blackboard_mut().require_mut::<PostChainState>()?.color = display;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 10. Final Sharpen, Film Grain & Display Output Transfer
// ---------------------------------------------------------------------------

pub struct FinalFeature;

impl RenderFeature for FinalFeature {
    fn name(&self) -> &'static str {
        "FinalFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.prepared.post.as_ref() else {
            return Ok(());
        };
        if !post.plan.enabled {
            return Ok(());
        }
        let chain = graph.blackboard().require::<PostChainState>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let ubo = post.frame.final_uniform(&view.pass.post_process);
        let params_buf = view.resources.uniform_pod(view.device, &ubo)?;
        let final_key = post_final_key(view.shader_index, chain.output_format)?;

        let mut scoped = graph.scope("Final");
        common::add_fullscreen_pass(
            &mut scoped,
            "PostFinal",
            chain.output,
            PostFinalParams {
                final_params: params_buf,
                post_sampler: globals.clamp_sampler,
                src: chain.color,
            },
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&final_key),
        )
    }
}

// ---------------------------------------------------------------------------
// 11. Programmable Custom Post-Process (`eval_post`) Chain Feature
// ---------------------------------------------------------------------------

use crate::environment::render_params::CustomPostEntry;
use crate::fileloader::{
    material_v2::{ParamValue, ResolvedMaterialV2},
    shader_v2::{MaterialLayout, ParamType, PostStage},
};
use crate::render::features::OFFSCREEN;
use crate::render::resource::GpuResourceCache;

struct ResolvedCustomPost {
    entry: CustomPostEntry,
    mat: std::sync::Arc<ResolvedMaterialV2>,
    stage: PostStage,
    order: i32,
    original_index: usize,
}

fn collect_stage_custom_posts(
    view: &ViewBuildContext<'_>,
    stage: PostStage,
) -> Vec<ResolvedCustomPost> {
    let mut active = Vec::new();
    for (idx, entry) in view.pass.custom_post_passes.iter().enumerate() {
        if entry.material.is_nil() || !entry.weight.is_finite() || entry.weight <= 0.0 {
            continue;
        }
        let Ok((_, _, mat)) =
            GpuResourceCache::resolve_material_asset(&view.pass.assets, entry.material)
        else {
            continue;
        };
        // Resolve with a placeholder format to read stage & post_order; exact format key
        // is resolved per-pass below once chain length is known.
        let Some((_, entry_stage, order)) = view.shader_index.custom_post_entry(&mat, SCENE_COLOR)
        else {
            continue;
        };
        if entry_stage != stage {
            continue;
        }
        active.push(ResolvedCustomPost {
            entry: entry.clone(),
            mat,
            stage: entry_stage,
            order,
            original_index: idx,
        });
    }
    active.sort_by_key(|item| (item.order, item.original_index));
    active
}

/// Returns `true` when at least one active custom `eval_post` pass will execute at `stage`
/// (with a compiled pipeline ready for `final_format`).
pub fn has_active_custom_post(
    view: &ViewBuildContext<'_>,
    stage: PostStage,
    final_format: gfx::Format,
) -> bool {
    let active = collect_stage_custom_posts(view, stage);
    if active.is_empty() {
        return false;
    }
    let last_idx = active.len() - 1;
    active.iter().enumerate().any(|(i, item)| {
        let fmt = if i == last_idx {
            final_format
        } else {
            OFFSCREEN
        };
        view.shader_index
            .custom_post_entry(&item.mat, fmt)
            .is_some_and(|(key, _, _)| view.pipelines.contains_key(&key))
    })
}

fn apply_custom_post_overrides(
    mat: &mut ResolvedMaterialV2,
    overrides: &[(String, ParamValue)],
    layout: &MaterialLayout,
) {
    for (raw_key, raw_val) in overrides {
        let target_param = layout
            .params
            .iter()
            .find(|p| p.name == *raw_key)
            .or_else(|| match raw_key.as_str() {
                "tint" => layout
                    .params
                    .iter()
                    .find(|p| matches!(p.name.as_str(), "color" | "tint_color")),
                "intensity" => layout
                    .params
                    .iter()
                    .find(|p| matches!(p.name.as_str(), "strength" | "amount")),
                _ => None,
            });
        let Some(param) = target_param else {
            continue;
        };
        let coerced = match (param.ty, raw_val) {
            (ParamType::Vec3, ParamValue::Vec4([r, g, b, _])) => ParamValue::Vec3([*r, *g, *b]),
            (ParamType::Vec4, ParamValue::Vec3([r, g, b])) => ParamValue::Vec4([*r, *g, *b, 1.0]),
            (ParamType::F32, ParamValue::F32(v)) => ParamValue::F32(*v),
            (ParamType::I32, ParamValue::I32(v)) => ParamValue::I32(*v),
            (ParamType::U32, ParamValue::U32(v)) => ParamValue::U32(*v),
            (ParamType::Bool, ParamValue::Bool(v)) => ParamValue::Bool(*v),
            (ParamType::Vec2, ParamValue::Vec2(v)) => ParamValue::Vec2(*v),
            (ParamType::Vec3, ParamValue::Vec3(v)) => ParamValue::Vec3(*v),
            (ParamType::Vec4, ParamValue::Vec4(v)) => ParamValue::Vec4(*v),
            (ParamType::Mat4, ParamValue::Mat4(v)) => ParamValue::Mat4(*v),
            _ => continue,
        };
        mat.params.insert(param.name.clone(), coerced);
    }
}

/// Executes programmable `domain(post_process)` (`eval_post`) materials at one of the three
/// fixed pipeline injection points (`BeforeTransparency`, `BeforeTonemap`, `AfterTonemap`).
pub struct CustomPostFeature(pub PostStage);

impl RenderFeature for CustomPostFeature {
    fn name(&self) -> &'static str {
        match self.0 {
            PostStage::BeforeTransparency => "CustomPostBeforeTransparencyFeature",
            PostStage::BeforeTonemap => "CustomPostBeforeTonemapFeature",
            PostStage::AfterTonemap => "CustomPostAfterTonemapFeature",
        }
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let active = collect_stage_custom_posts(view, self.0);
        if active.is_empty() {
            return Ok(());
        }
        let post_enabled = view.prepared.post.is_some() && view.pass.post_process.enabled();
        let mut scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let globals = graph.blackboard().require::<FrameGlobals>()?.clone();
        let has_chain = graph.blackboard().get::<PostChainState>().is_some();

        let Some(pass_data) = view.prepared.view_pass_data.as_ref() else {
            return Ok(());
        };
        let view_buf = pass_data.primary_view_buf.clone();
        let user_globals_buf = pass_data.user_globals_buf.clone();

        // Filter to entries whose exact pipeline key for this stage is ready in PipelineCache.
        let use_post_chain = post_enabled && self.0 != PostStage::BeforeTransparency && has_chain;
        let write_final_output = !post_enabled && self.0 == PostStage::AfterTonemap;

        let mut ready: Vec<(ResolvedCustomPost, PipelineKey, gfx::Format)> =
            Vec::with_capacity(active.len());
        let total = active.len();
        for (i, item) in active.into_iter().enumerate() {
            let fmt = match self.0 {
                PostStage::BeforeTransparency => scene.scene_color_format,
                PostStage::BeforeTonemap => {
                    if use_post_chain {
                        SCENE_COLOR
                    } else {
                        scene.scene_color_format
                    }
                }
                PostStage::AfterTonemap => {
                    if use_post_chain {
                        SCENE_COLOR
                    } else if i + 1 == total {
                        scene.output_format
                    } else {
                        OFFSCREEN
                    }
                }
            };
            if let Some((key, _, _)) = view.shader_index.custom_post_entry(&item.mat, fmt)
                && view.pipelines.contains_key(&key)
            {
                ready.push((item, key, fmt));
            }
        }
        if ready.is_empty() {
            return Ok(());
        }

        // If some passes were skipped while compiling, ensure the final pass in no-post
        // AfterTonemap mode still targets `scene.output_format`.
        if write_final_output && let Some(last) = ready.last_mut() && last.2 != scene.output_format {
            if let Some((key, _, _)) = view
                .shader_index
                .custom_post_entry(&last.0.mat, scene.output_format)
                && view.pipelines.contains_key(&key)
            {
                last.1 = key;
                last.2 = scene.output_format;
            } else {
                return Ok(());
            }
        }

        let inv_vp = view.view_proj.inverse().to_cols_array_2d();
        let size_f = [view.size[0] as f32, view.size[1] as f32];
        let inv_size = [1.0 / size_f[0].max(1.0), 1.0 / size_f[1].max(1.0)];
        let depth_handle = scene.prepass_depth.unwrap_or(scene.depth);
        let velocity_handle = scene.velocity;
        let gb_a_handle = scene.gb_a.or_else(|| {
            graph
                .blackboard()
                .get::<PostChainState>()
                .and_then(|c| c.gb_a)
        });

        let mut current_color = if use_post_chain {
            graph.blackboard().require::<PostChainState>()?.color
        } else {
            scene.scene_color
        };

        let ready_len = ready.len();
        let mut scoped = graph.scope(self.name());
        for (idx, (item, pipe_key, target_fmt)) in ready.into_iter().enumerate() {
            let req = view
                .shader_index
                .custom_post_requirements(view.shaders.library, pipe_key);
            let mut qword_offset = 0u32;
            let mut group1_bg: Option<gfx::Bindings> = None;

            if req.has_group1 {
                let shader = &view.shaders.library.shaders[pipe_key.shader_idx as usize];
                let pipe = &view.pipelines[&pipe_key];
                if let Some(g1_layout) = pipe.layout(1) {
                    let g1_bindings = pipe.bindings(1);
                    let (bg, qoff, _) = if item.entry.param_overrides.is_empty() {
                        view.cache.material_v2_group(
                            view.device,
                            &view.pass.assets,
                            item.entry.material,
                            &shader.layout,
                            g1_layout,
                            g1_bindings,
                        )?
                    } else {
                        let mut overridden = (*item.mat).clone();
                        apply_custom_post_overrides(
                            &mut overridden,
                            &item.entry.param_overrides,
                            &shader.layout,
                        );
                        let override_uid = AssetUid::deterministic(
                            "custom_post_override",
                            &format!(
                                "{}:{}:{}:{}",
                                view.pass.view_key,
                                item.stage.as_str(),
                                item.entry.material.to_canonical(),
                                idx
                            ),
                        );
                        view.cache.material_v2_group_with_overrides(
                            view.device,
                            &view.pass.assets,
                            override_uid,
                            &overridden,
                            &shader.layout,
                            g1_layout,
                            g1_bindings,
                        )?
                    };
                    qword_offset = qoff;
                    group1_bg = Some(bg);
                }
            }

            let dispatch = PostDispatchGpu {
                inv_vp,
                size_inv_size: [size_f[0], size_f[1], inv_size[0], inv_size[1]],
                near_far_time_weight: [
                    view.pass.camera.near,
                    view.pass.camera.far,
                    globals.animation_seconds,
                    item.entry.weight.clamp(0.0, 1.0),
                ],
                material_flags: [
                    qword_offset,
                    u32::from(req.needs_depth),
                    u32::from(req.needs_velocity && velocity_handle.is_some()),
                    u32::from(req.needs_gbuffer && gb_a_handle.is_some()),
                ],
            };
            let dispatch_buf = view.alloc_uniform_pod(&dispatch)?;

            let is_final_output = write_final_output && idx + 1 == ready_len;
            let dst = if is_final_output {
                scene.output
            } else {
                scoped.create_texture(
                    format!("CustomPost_{}_{idx}", self.0.as_str()),
                    RgTextureDesc::d2(view.size[0], view.size[1], target_fmt),
                )
            };

            let g0_params = CustomPostGroup0Params {
                view: view_buf.clone(),
                post_dispatch: dispatch_buf,
                scene_color: current_color,
                depth_tex: if req.needs_depth {
                    RgTextureOrExternal::from_option(Some(depth_handle), &globals.black_view)
                } else {
                    RgTextureOrExternal::External(globals.black_view.clone())
                },
                velocity_tex: if req.needs_velocity {
                    RgTextureOrExternal::from_option(velocity_handle, &globals.black_view)
                } else {
                    RgTextureOrExternal::External(globals.black_view.clone())
                },
                gb_a: if req.needs_gbuffer {
                    RgTextureOrExternal::from_option(gb_a_handle, &globals.black_view)
                } else {
                    RgTextureOrExternal::External(globals.black_view.clone())
                },
                user_globals: user_globals_buf.clone(),
                sampler_linear_repeat: globals.linear_sampler.clone(),
                sampler_linear_clamp: globals.clamp_sampler.clone(),
                sampler_nearest_clamp: globals.nearest_clamp_sampler.clone(),
                sampler_aniso_repeat: globals.aniso_repeat_sampler.clone(),
            };

            let mut pass = scoped.add_raster_pass(format!(
                "CustomPost_{}_{idx}",
                self.0.as_str()
            ));
            let bound = pass.bind_params(g0_params)?;
            pass.use_color_target(0, dst, AttachmentAccess::WriteOverwrite);
            pass.execute(move |ctx| {
                let bg0 =
                    ctx.build_params_bind_group_with::<CustomPostGroup0Params, _>(&bound, |env| {
                        let (_, layouts, bindings) = env.pipelines.graphics_groups(&pipe_key)?;
                        let layout0 = layouts.first().ok_or_else(|| {
                            crate::foundation::Error(
                                "custom post pipeline missing @group(0) layout".into(),
                            )
                        })?;
                        let bindings0 = bindings.first().map(Vec::as_slice).unwrap_or(&[]);
                        Ok((layout0, bindings0))
                    })?;
                let (rp, env) = ctx.split_raster_and_env()?;
                let (pipeline, _, _) = env.pipelines.graphics_groups(&pipe_key)?;
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, &bg0);
                if let Some(bg1) = group1_bg.as_ref() {
                    rp.set_bind_group(1, bg1);
                }
                rp.draw(0..3, 0..1);
                Ok(())
            });

            current_color = dst;
        }

        if use_post_chain {
            scoped
                .blackboard_mut()
                .require_mut::<PostChainState>()?
                .color = current_color;
        } else if !write_final_output {
            scene.scene_color = current_color;
            scoped.blackboard_mut().insert(scene);
            if let Some(chain) = scoped.blackboard_mut().get_mut::<PostChainState>() {
                chain.color = current_color;
            }
        }
        Ok(())
    }
}
