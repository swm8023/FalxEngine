//! Reusable general-purpose passes built directly on RenderGraph v2.
use crate::fileloader::shader::Binding;
use crate::foundation::Result;
use crate::render::graph::{
    AttachmentAccess, RenderGraph, RgHandle, RgPassParams, TextureTag,
};
use crate::rhi::{gfx, gpu};

/// Explicit draw & attachment configuration for [`add_fullscreen_pass_with_state`].
#[derive(Clone, Copy, Debug)]
pub struct FullscreenPassState {
    pub color_access: AttachmentAccess<[f32; 4]>,
    pub depth_readonly: Option<RgHandle<TextureTag>>,
    pub stencil_ref: Option<u32>,
    pub vertices: u32,
    pub instances: u32,
}

impl Default for FullscreenPassState {
    fn default() -> Self {
        Self {
            color_access: AttachmentAccess::WriteOverwrite,
            depth_readonly: None,
            stencil_ref: None,
            vertices: 3,
            instances: 1,
        }
    }
}

/// Records a fullscreen triangle pass (`0..3`) with automatic `LoadOp::DontCare` overwrite semantics,
/// supporting multi-group `#[derive(RgPassParams)]` (`0..N`) cached in `FrameBindGroupCache`.
pub fn add_fullscreen_pass<'a, Env, P>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    target: RgHandle<TextureTag>,
    params: P,
    lookup: impl Fn(&Env) -> Result<(&gfx::GraphicsPipeline, &[gpu::BindGroupLayout], &[Vec<Binding>])>
        + 'a,
) -> Result<()>
where
    P: RgPassParams + 'a,
    P::Bound: 'a,
{
    add_fullscreen_pass_with_state(
        graph,
        name,
        target,
        FullscreenPassState::default(),
        params,
        lookup,
    )
}

/// Records a fullscreen / instanced screen-space raster pass with explicit color access,
/// optional read-only depth-stencil attachment, optional stencil reference, multi-group
/// bindings (`0..N`), and custom vertex/instance counts.
pub fn add_fullscreen_pass_with_state<'a, Env, P>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    target: RgHandle<TextureTag>,
    state: FullscreenPassState,
    params: P,
    lookup: impl Fn(&Env) -> Result<(&gfx::GraphicsPipeline, &[gpu::BindGroupLayout], &[Vec<Binding>])>
        + 'a,
) -> Result<()>
where
    P: RgPassParams + 'a,
    P::Bound: 'a,
{
    let mut pass = graph.add_raster_pass(name);
    let bound = pass.bind_params(params)?;
    pass.use_color_target(0, target, state.color_access);
    if let Some(depth) = state.depth_readonly {
        pass.use_depth_readonly(depth);
    }
    pass.execute(move |ctx| {
        let groups = ctx.build_params_bind_groups_with::<P, _>(&bound, |env| {
            let (_, layouts, bindings) = lookup(env)?;
            Ok((layouts, bindings))
        })?;
        let (rp, env) = ctx.split_raster_and_env()?;
        let (pipeline, _, _) = lookup(env)?;
        rp.set_pipeline(pipeline);
        for (group_idx, bg) in &groups {
            rp.set_bind_group(*group_idx, bg);
        }
        if let Some(sref) = state.stencil_ref {
            rp.set_stencil_reference(sref);
        }
        rp.draw(0..state.vertices, 0..state.instances);
        Ok(())
    });
    Ok(())
}

/// Records a RenderGraph compute pass bound via multi-group `#[derive(RgPassParams)]` (`0..N`)
/// and cached in RenderGraph's cross-frame `FrameBindGroupCache`.
pub fn add_compute_pass<'a, Env, P>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    params: P,
    dispatch: [u32; 3],
    lookup: impl Fn(&Env) -> Result<(&gpu::ComputePipeline, &[gpu::BindGroupLayout], &[Vec<Binding>])>
        + 'a,
) -> Result<()>
where
    P: RgPassParams + 'a,
    P::Bound: 'a,
{
    let mut pass = graph.add_compute_pass(name);
    let bound = pass.bind_params(params)?;
    pass.execute(move |ctx| {
        let groups = ctx.build_params_bind_groups_with::<P, _>(&bound, |env| {
            let (_, layouts, bindings) = lookup(env)?;
            Ok((layouts, bindings))
        })?;
        let (cs, env) = ctx.split_compute_and_env()?;
        let (pipeline, _, _) = lookup(env)?;
        cs.set_pipeline(pipeline);
        for (group_idx, bg) in &groups {
            cs.set_bind_group(*group_idx, bg);
        }
        cs.dispatch(dispatch);
        Ok(())
    });
    Ok(())
}

/// Records an explicit clear-only pass on `target`.
pub fn add_clear_pass<'a, Env>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    target: RgHandle<TextureTag>,
    color: [f32; 4],
) {
    let mut pass = graph.add_raster_pass(name);
    pass.use_color_target(0, target, AttachmentAccess::WriteClear(color));
    pass.execute(|_| Ok(()));
}
