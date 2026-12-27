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
    &ColorFeature,
    &FinalFeature,
];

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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&ao_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&denoise_key),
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
        let atmosphere = || PostScatterParams {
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&scatter_key),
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
                move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&key),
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
        let taa_key = view
            .shader_index
            .fullscreen_key("post_taa", SCENE_COLOR, &[])?;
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&taa_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&hist_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&adapt_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&lens_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&bokeh_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&dof_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&motion_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&bright_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&down_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&down_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&up_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&up_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&moments_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&guided_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&color_key),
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&final_key),
        )
    }
}
