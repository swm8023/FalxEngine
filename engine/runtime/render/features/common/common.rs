//! Reusable general-purpose passes built directly on RenderGraph v2.
use crate::fileloader::shader::Binding;
use crate::foundation::Result;
use crate::render::graph::{
    AttachmentAccess, PassContext, RenderGraph, ResourceStateFlags, RgHandle, RgPassParams,
    TextureTag,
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
/// reusing RenderGraph's cross-frame `FrameBindGroupCache` without cloning pipeline metadata.
pub fn add_fullscreen_pass<'a, Env, P>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    target: RgHandle<TextureTag>,
    params: P,
    lookup: impl Fn(&Env) -> Result<(&gfx::GraphicsPipeline, &gpu::BindGroupLayout, &[Binding])> + 'a,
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
/// optional read-only depth-stencil attachment, optional stencil reference, and custom vertex/instance counts.
pub fn add_fullscreen_pass_with_state<'a, Env, P>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    target: RgHandle<TextureTag>,
    state: FullscreenPassState,
    params: P,
    lookup: impl Fn(&Env) -> Result<(&gfx::GraphicsPipeline, &gpu::BindGroupLayout, &[Binding])> + 'a,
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
        let bindings = ctx.build_params_bind_group_with::<P, _>(&bound, |env| {
            let (_, layout, reflection) = lookup(env)?;
            Ok((layout, reflection))
        })?;
        let (rp, env) = ctx.split_raster_and_env()?;
        let (pipeline, _, _) = lookup(env)?;
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, &bindings);
        if let Some(sref) = state.stencil_ref {
            rp.set_stencil_reference(sref);
        }
        rp.draw(0..state.vertices, 0..state.instances);
        Ok(())
    });
    Ok(())
}

/// Records a RenderGraph compute pass bound via `#[derive(RgPassParams)]` and cached in
/// RenderGraph's cross-frame `FrameBindGroupCache`.
pub fn add_compute_pass<'a, Env, P>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    params: P,
    dispatch: [u32; 3],
    lookup: impl Fn(&Env) -> Result<(&gpu::ComputePipeline, &gpu::BindGroupLayout, &[Binding])> + 'a,
) -> Result<()>
where
    P: RgPassParams + 'a,
    P::Bound: 'a,
{
    let mut pass = graph.add_compute_pass(name);
    let bound = pass.bind_params(params)?;
    pass.execute(move |ctx| {
        let bindings = ctx.build_params_bind_group_with::<P, _>(&bound, |env| {
            let (_, layout, reflection) = lookup(env)?;
            Ok((layout, reflection))
        })?;
        let (cs, env) = ctx.split_compute_and_env()?;
        let (pipeline, _, _) = lookup(env)?;
        cs.set_pipeline(pipeline);
        cs.set_bind_group(0, &bindings);
        cs.dispatch(dispatch);
        Ok(())
    });
    Ok(())
}

/// Records a simple fullscreen blit/copy pass sampling `src` into `dst`.
pub fn add_blit_pass<'a, Env>(
    graph: &mut RenderGraph<'a, Env>,
    name: impl Into<String>,
    src: RgHandle<TextureTag>,
    dst: RgHandle<TextureTag>,
    pipeline: gfx::GraphicsPipeline,
    build_bindings: impl FnOnce(&gfx::TextureView, &mut PassContext<'_, Env>) -> Result<gfx::Bindings>
        + 'a,
) {
    let mut pass = graph.add_raster_pass(name);
    let src_read = pass.read_texture(src, ResourceStateFlags::SHADER_READ_PS);
    pass.use_color_target(0, dst, AttachmentAccess::WriteOverwrite);
    pass.execute(move |ctx| {
        let res = ctx.resources();
        let view = res.texture_srv(src_read)?;
        let bindings = build_bindings(view, ctx)?;
        let rp = ctx.render_pass()?;
        rp.set_pipeline(&pipeline);
        rp.set_bind_group(0, &bindings);
        rp.draw(0..3, 0..1);
        Ok(())
    });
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
