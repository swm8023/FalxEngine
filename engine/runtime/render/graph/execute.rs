use super::handle::{BufferTag, RgExported, RgRead, RgWrite, SubresourceRange, TextureTag};
use super::params::{FrameBindGroupCache, NameBindCollector, RgPassParams};
use super::resource::{BufferNode, RgBufferSlice, TextureNode};
use crate::fileloader::shader::Binding;
use crate::foundation::{Error, Result, ensure};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

pub(crate) enum PassCommandTarget<'cmd> {
    Raster(&'cmd mut gpu::RenderPass<'cmd>),
    Compute(&'cmd mut gpu::ComputePass<'cmd>),
    Copy(&'cmd mut gpu::CommandEncoder),
    /// Used in unit tests and dry-run verification without an active GPU pass.
    None,
}

/// Controlled execution context passed to every pass callback.
/// Enforces generation + pass_id token validation and split borrows of RHI pass and `Env`.
pub struct PassContext<'ctx, Env> {
    pub(crate) device: &'ctx dyn gpu::Device,
    pub(crate) pass_id: u16,
    pub(crate) generation: u16,
    pub(crate) strict_validation: bool,
    pub(crate) textures: &'ctx [TextureNode],
    pub(crate) buffers: &'ctx [BufferNode],
    pub(crate) subresource_views: &'ctx HashMap<(u16, SubresourceRange), gfx::TextureView>,
    pub(crate) bind_cache: &'ctx mut FrameBindGroupCache,
    pub(crate) collector: &'ctx mut NameBindCollector,
    pub(crate) command: PassCommandTarget<'ctx>,
    pub(crate) env: &'ctx mut Env,
}

impl<'ctx, Env> PassContext<'ctx, Env> {
    pub fn device(&self) -> &dyn gpu::Device {
        self.device
    }

    pub fn pass_id(&self) -> u16 {
        self.pass_id
    }

    pub fn env(&self) -> &Env {
        self.env
    }

    pub fn env_mut(&mut self) -> &mut Env {
        self.env
    }

    pub fn render_pass(&mut self) -> Result<&mut gpu::RenderPass<'ctx>> {
        match &mut self.command {
            PassCommandTarget::Raster(rp) => Ok(*rp),
            _ => Err(Error("current pass is not a Raster pass".into())),
        }
    }

    pub fn compute_pass(&mut self) -> Result<&mut gpu::ComputePass<'ctx>> {
        match &mut self.command {
            PassCommandTarget::Compute(cp) => Ok(*cp),
            _ => Err(Error("current pass is not a Compute pass".into())),
        }
    }

    pub fn copy_encoder(&mut self) -> Result<&mut gpu::CommandEncoder> {
        match &mut self.command {
            PassCommandTarget::Copy(enc) => Ok(*enc),
            _ => Err(Error("current pass is not a Copy pass".into())),
        }
    }

    pub fn split_raster_and_env(&mut self) -> Result<(&mut gpu::RenderPass<'ctx>, &mut Env)> {
        match &mut self.command {
            PassCommandTarget::Raster(rp) => Ok((*rp, self.env)),
            _ => Err(Error("current pass is not a Raster pass".into())),
        }
    }

    pub fn split_compute_and_env(&mut self) -> Result<(&mut gpu::ComputePass<'ctx>, &mut Env)> {
        match &mut self.command {
            PassCommandTarget::Compute(cp) => Ok((*cp, self.env)),
            _ => Err(Error("current pass is not a Compute pass".into())),
        }
    }

    pub fn split_copy_and_env(&mut self) -> Result<(&mut gpu::CommandEncoder, &mut Env)> {
        match &mut self.command {
            PassCommandTarget::Copy(enc) => Ok((*enc, self.env)),
            _ => Err(Error("current pass is not a Copy pass".into())),
        }
    }

    fn check_token(&self, generation: u16, pass_id: u16, kind: &str) -> Result<()> {
        ensure(
            generation == self.generation,
            &format!("stale {kind} handle from another RenderGraph frame"),
        )?;
        if self.strict_validation {
            ensure(
                pass_id == self.pass_id,
                &format!(
                    "{kind} token declared in pass {pass_id} cannot be used inside pass {}",
                    self.pass_id
                ),
            )?;
        }
        Ok(())
    }

    pub fn texture_srv(&self, token: RgRead<TextureTag>) -> Result<&gfx::TextureView> {
        self.check_token(token.handle.generation, token.pass_id, "texture read")?;
        if !token.subresource.is_whole()
            && let Some(view) = self
                .subresource_views
                .get(&(token.handle.index, token.subresource))
        {
            return Ok(view);
        }
        let node = self
            .textures
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_view.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical view in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn texture_uav(&self, token: RgWrite<TextureTag>) -> Result<&gfx::TextureView> {
        self.check_token(token.handle.generation, token.pass_id, "texture write")?;
        if !token.subresource.is_whole()
            && let Some(view) = self
                .subresource_views
                .get(&(token.handle.index, token.subresource))
        {
            return Ok(view);
        }
        let node = self
            .textures
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_view.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical view in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn texture_raw_read(&self, token: RgRead<TextureTag>) -> Result<&gfx::Texture> {
        self.check_token(token.handle.generation, token.pass_id, "texture read")?;
        let node = self
            .textures
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_texture.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical texture object in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn texture_raw_write(&self, token: RgWrite<TextureTag>) -> Result<&gfx::Texture> {
        self.check_token(token.handle.generation, token.pass_id, "texture write")?;
        let node = self
            .textures
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_texture.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical texture object in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn buffer_read(&self, token: RgRead<BufferTag>) -> Result<&RgBufferSlice> {
        self.check_token(token.handle.generation, token.pass_id, "buffer read")?;
        let node = self
            .buffers
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid buffer handle index".into()))?;
        node.physical.as_ref().ok_or_else(|| {
            Error(format!(
                "buffer '{}' has no physical slice in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn buffer_write(&self, token: RgWrite<BufferTag>) -> Result<&RgBufferSlice> {
        self.check_token(token.handle.generation, token.pass_id, "buffer write")?;
        let node = self
            .buffers
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid buffer handle index".into()))?;
        node.physical.as_ref().ok_or_else(|| {
            Error(format!(
                "buffer '{}' has no physical slice in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    /// Resolves a `#[derive(RgPassParams)]` parameter block into a cached `gfx::Bindings`.
    pub fn build_params_bind_group<P: RgPassParams>(
        &mut self,
        bound: &P::Bound,
        layout: &gpu::BindGroupLayout,
        reflection: &[Binding],
    ) -> Result<gfx::Bindings> {
        let mut collector = std::mem::take(self.collector);
        collector.clear();
        let write_result = P::write_bindings(bound, self, &mut collector);
        let result = write_result.and_then(|()| {
            self.bind_cache
                .get_or_build(self.device, layout, reflection, &collector)
        });
        *self.collector = collector;
        result
    }
}

/// Receipt outputs returned after `compile_and_execute`.
#[derive(Default)]
pub struct RgOutputs {
    pub(crate) generation: u16,
    pub(crate) textures: Vec<Option<(gfx::Texture, gfx::TextureView)>>,
    pub(crate) buffers: Vec<Option<RgBufferSlice>>,
    pub(crate) executed_pass_count: usize,
    pub(crate) render_pass_group_count: usize,
}

impl RgOutputs {
    pub fn executed_pass_count(&self) -> usize {
        self.executed_pass_count
    }

    pub fn render_pass_group_count(&self) -> usize {
        self.render_pass_group_count
    }

    pub fn take_texture(
        &mut self,
        receipt: RgExported<TextureTag>,
    ) -> Result<(gfx::Texture, gfx::TextureView)> {
        ensure(
            receipt.generation == self.generation,
            "stale texture export receipt",
        )?;
        self.textures
            .get_mut(usize::from(receipt.export_index))
            .and_then(Option::take)
            .ok_or_else(|| Error("exported texture receipt already taken or missing".into()))
    }

    pub fn take_buffer(&mut self, receipt: RgExported<BufferTag>) -> Result<RgBufferSlice> {
        ensure(
            receipt.generation == self.generation,
            "stale buffer export receipt",
        )?;
        self.buffers
            .get_mut(usize::from(receipt.export_index))
            .and_then(Option::take)
            .ok_or_else(|| Error("exported buffer receipt already taken or missing".into()))
    }
}
