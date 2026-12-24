use super::execute::PassContext;
use super::pass::PassBuilder;
use super::resource::RgBufferSlice;
use crate::fileloader::shader::{Binding, BindingKind};
use crate::foundation::{Error, Result};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

pub use falx_rg_macros::RgPassParams;

/// Backend-agnostic parameter binder bridging `RgPassParams` to traditional BindGroup or future Bindless.
pub trait RgParamBinder {
    fn bind_texture(&mut self, name: &'static str, view: &gfx::TextureView);
    fn bind_buffer_slice(&mut self, name: &'static str, slice: &RgBufferSlice);
    fn bind_sampler(&mut self, name: &'static str, sampler: &gfx::Sampler);
    fn bind_external_buffer(&mut self, name: &'static str, buffer: &gfx::Buffer);
    fn bind_external_texture(&mut self, name: &'static str, view: &gfx::TextureView);
}

/// Core parameter block contract decoupling RenderGraph from shader reflection.
pub trait RgPassParams: Sized {
    type Bound;

    fn declare<'g, 'a, Env>(self, pass: &mut PassBuilder<'g, 'a, Env>) -> Result<Self::Bound>;

    fn write_bindings<Env>(
        bound: &Self::Bound,
        ctx: &PassContext<'_, Env>,
        binder: &mut dyn RgParamBinder,
    ) -> Result<()>;
}

/// Collects named bindings during pass execution and builds/caches a `gfx::Bindings`
/// against Falx's offline Naga reflection table.
#[derive(Default)]
pub struct NameBindCollector {
    pub textures: Vec<(&'static str, gfx::TextureView)>,
    pub buffer_slices: Vec<(&'static str, RgBufferSlice)>,
    pub external_buffers: Vec<(&'static str, gfx::Buffer)>,
    pub samplers: Vec<(&'static str, gfx::Sampler)>,
}

impl NameBindCollector {
    pub fn clear(&mut self) {
        self.textures.clear();
        self.buffer_slices.clear();
        self.external_buffers.clear();
        self.samplers.clear();
    }

    pub fn build_bind_group(
        &self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        reflection: &[Binding],
    ) -> Result<gfx::Bindings> {
        let mut entries = Vec::with_capacity(reflection.len());
        for slot in reflection {
            let resource = match slot.kind {
                BindingKind::Uniform | BindingKind::Storage { .. } => {
                    if let Some((_, slice)) = self
                        .buffer_slices
                        .iter()
                        .find(|(name, _)| *name == slot.name)
                    {
                        slice.as_binding()
                    } else if let Some((_, buf)) = self
                        .external_buffers
                        .iter()
                        .find(|(name, _)| *name == slot.name)
                    {
                        gpu::Binding::Buffer(buf)
                    } else {
                        return Err(Error(format!(
                            "missing buffer binding '{}' in RgPassParams",
                            slot.name
                        )));
                    }
                }
                BindingKind::Texture2D
                | BindingKind::Texture2DArray
                | BindingKind::Texture3D
                | BindingKind::TextureCube
                | BindingKind::DepthTexture2D => {
                    let (_, view) = self
                        .textures
                        .iter()
                        .find(|(name, _)| *name == slot.name)
                        .ok_or_else(|| {
                            Error(format!(
                                "missing texture binding '{}' in RgPassParams",
                                slot.name
                            ))
                        })?;
                    gpu::Binding::Texture(view)
                }
                BindingKind::Sampler | BindingKind::ComparisonSampler => {
                    let (_, sampler) = self
                        .samplers
                        .iter()
                        .find(|(name, _)| *name == slot.name)
                        .or_else(|| self.samplers.first())
                        .ok_or_else(|| {
                            Error(format!(
                                "missing sampler binding '{}' in RgPassParams",
                                slot.name
                            ))
                        })?;
                    gpu::Binding::Sampler(sampler)
                }
            };
            entries.push(gpu::BindingEntry {
                binding: slot.binding,
                resource,
            });
        }
        device.bind_group(layout, &entries)
    }
}

impl RgParamBinder for NameBindCollector {
    fn bind_texture(&mut self, name: &'static str, view: &gfx::TextureView) {
        self.textures.push((name, view.clone()));
    }

    fn bind_buffer_slice(&mut self, name: &'static str, slice: &RgBufferSlice) {
        self.buffer_slices.push((name, slice.clone()));
    }

    fn bind_sampler(&mut self, name: &'static str, sampler: &gfx::Sampler) {
        self.samplers.push((name, sampler.clone()));
    }

    fn bind_external_buffer(&mut self, name: &'static str, buffer: &gfx::Buffer) {
        self.external_buffers.push((name, buffer.clone()));
    }

    fn bind_external_texture(&mut self, name: &'static str, view: &gfx::TextureView) {
        self.textures.push((name, view.clone()));
    }
}

/// Cross-frame content-verified BindGroup cache avoiding redundant `create_bind_group` calls
/// when identical transient/external views and buffer slices are bound across frames.
#[derive(Default)]
pub struct FrameBindGroupCache {
    device_id: Option<gfx::DeviceId>,
    frame_counter: u64,
    entries: HashMap<u64, Vec<CachedBindGroup>>,
}

struct CachedBindGroup {
    layout: gpu::BindGroupLayout,
    textures: Vec<(&'static str, gfx::TextureView)>,
    buffer_slices: Vec<(&'static str, RgBufferSlice)>,
    external_buffers: Vec<(&'static str, gfx::Buffer)>,
    samplers: Vec<(&'static str, gfx::Sampler)>,
    bindings: gfx::Bindings,
    last_used_frame: u64,
}

impl FrameBindGroupCache {
    pub fn clear(&mut self) {
        self.device_id = None;
        self.entries.clear();
    }

    pub fn entry_count(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }

    /// Advances the cache frame clock and evicts entries unused for more than `max_idle_frames`.
    pub fn advance_frame_and_gc(&mut self, max_idle_frames: u32) {
        let now = self.frame_counter;
        let limit = u64::from(max_idle_frames);
        self.entries.retain(|_, bucket| {
            bucket.retain(|entry| now.saturating_sub(entry.last_used_frame) <= limit);
            !bucket.is_empty()
        });
        self.frame_counter = self.frame_counter.wrapping_add(1);
    }

    pub fn get_or_build(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        reflection: &[Binding],
        collector: &NameBindCollector,
    ) -> Result<gfx::Bindings> {
        let dev_id = device.id();
        if self.device_id != Some(dev_id) {
            self.entries.clear();
            self.device_id = Some(dev_id);
        }
        let key = hash_collector(layout, collector);
        let bucket = self.entries.entry(key).or_default();
        if let Some(hit) = bucket.iter_mut().find(|entry| {
            entry.layout.same_resource(layout)
                && entry.textures.len() == collector.textures.len()
                && entry.buffer_slices.len() == collector.buffer_slices.len()
                && entry.external_buffers.len() == collector.external_buffers.len()
                && entry.samplers.len() == collector.samplers.len()
                && entry
                    .textures
                    .iter()
                    .zip(&collector.textures)
                    .all(|((a, av), (b, bv))| a == b && av.same_resource(bv))
                && entry
                    .buffer_slices
                    .iter()
                    .zip(&collector.buffer_slices)
                    .all(|((a, av), (b, bv))| {
                        a == b
                            && av.buffer.same_resource(&bv.buffer)
                            && av.offset == bv.offset
                            && av.size == bv.size
                    })
                && entry
                    .external_buffers
                    .iter()
                    .zip(&collector.external_buffers)
                    .all(|((a, av), (b, bv))| a == b && av.same_resource(bv))
                && entry
                    .samplers
                    .iter()
                    .zip(&collector.samplers)
                    .all(|((a, av), (b, bv))| a == b && av.same_resource(bv))
        }) {
            hit.last_used_frame = self.frame_counter;
            return Ok(hit.bindings.clone());
        }
        let bindings = collector.build_bind_group(device, layout, reflection)?;
        bucket.push(CachedBindGroup {
            layout: layout.clone(),
            textures: collector.textures.clone(),
            buffer_slices: collector.buffer_slices.clone(),
            external_buffers: collector.external_buffers.clone(),
            samplers: collector.samplers.clone(),
            bindings: bindings.clone(),
            last_used_frame: self.frame_counter,
        });
        Ok(bindings)
    }
}

fn hash_collector(layout: &gpu::BindGroupLayout, collector: &NameBindCollector) -> u64 {
    let mut h = 0xcbf29ce484222325_u64;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x100000001b3);
    };
    let mix_name = |mix: &mut dyn FnMut(u64), name: &str| {
        mix(name.len() as u64);
        for &b in name.as_bytes() {
            mix(u64::from(b));
        }
    };
    mix(layout.resource_key() as u64);

    mix(collector.textures.len() as u64);
    for (name, view) in &collector.textures {
        mix_name(&mut mix, name);
        mix(view.resource_key() as u64);
    }
    mix(collector.buffer_slices.len() as u64);
    for (name, slice) in &collector.buffer_slices {
        mix_name(&mut mix, name);
        mix(slice.buffer.resource_key() as u64);
        mix(slice.offset);
        mix(slice.size);
    }
    mix(collector.external_buffers.len() as u64);
    for (name, buf) in &collector.external_buffers {
        mix_name(&mut mix, name);
        mix(buf.resource_key() as u64);
    }
    mix(collector.samplers.len() as u64);
    for (name, sampler) in &collector.samplers {
        mix_name(&mut mix, name);
        mix(sampler.resource_key() as u64);
    }
    h
}
