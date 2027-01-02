//! Normal-Z depth reduction and prediction. Depth is a declared graph input.
//! Previous depth can delay work only. A current-frame test must confirm every rejection.
use super::SubmissionMode;
use crate::{
    foundation::{Result, math::Mat4},
    render::{
        draw_resources::DrawResources,
        features::{PipelineExecEnv, ViewBuildContext},
        graph::{
            BufferTag, GpuUniform, RenderGraph, ResourceStateFlags as State, RgHandle,
            RgPassParams, SystemShaderContract, TextureTag,
        },
        scene_draw::PassTag,
        shader::{ComputePipelineKey, PbrShaders, PipelineCache, ShaderIndex},
    },
    rhi::{gfx, gpu},
};
use std::collections::HashMap;

#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
struct Reduction {
    pub src: [u32; 4],
    pub dst: [u32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
struct Query {
    pub old_vp: [[f32; 4]; 4],
    pub vp: [[f32; 4]; 4],
    pub config: [u32; 4],
}
#[derive(RgPassParams)]
struct Build {
    #[rg(read_cs, name = "depth")]
    depth: RgHandle<TextureTag>,
    #[rg(storage_write, name = "pyramid")]
    pyramid: RgHandle<BufferTag>,
    #[rg(uniform_pod=Reduction,name="reduction")]
    reduction: gfx::Buffer,
}
#[derive(RgPassParams)]
struct Test {
    #[rg(storage_read, name = "old_depth")]
    old_depth: RgHandle<BufferTag>,
    #[rg(storage_read, name = "cur_depth")]
    cur_depth: RgHandle<BufferTag>,
    #[rg(storage_write, name = "records")]
    records: RgHandle<BufferTag>,
    #[rg(uniform_pod=Query,name="query")]
    query: gfx::Buffer,
    #[rg(storage_read, name = "geometry")]
    geometry: RgHandle<BufferTag>,
}
pub(crate) const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "hiz",
        collect_bindings: Build::collect_schema,
        keywords: &[],
    }
}
pub(crate) const fn test_contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "hiz_test",
        collect_bindings: Test::collect_schema,
        keywords: &[],
    }
}

#[derive(Clone)]
pub(crate) struct History {
    key: u64,
    buffer: gfx::Buffer,
    size: [u32; 2],
    vp: Mat4,
    projection: Mat4,
    number: u64,
}
/// Read the exact level-zero samples written after the last depth pass.
/// The sampled depth atlas uses the same reduction kernel at level zero,
/// without requiring COPY_SRC on a platform's depth/stencil attachment.
pub(crate) async fn read_depth(
    device: &dyn gpu::Device,
    view: &History,
    shadow: Option<&crate::render::features::shadow::Atlas>,
    index: &ShaderIndex,
    pipelines: &PipelineCache,
) -> Result<(Vec<u8>, Vec<u8>)> {
    use gpu::BufferUsage as U;
    let bytes = u64::from(view.size[0]) * u64::from(view.size[1]) * 4;
    let mut encoder = device.encoder();
    let mut planes = vec![(view.buffer.clone(), bytes)];
    if let Some(atlas) = shadow {
        let [w, h] = atlas.size();
        let len = u64::from(w) * u64::from(h) * 4;
        let limits = device
            .indirect_limits()
            .ok_or_else(|| crate::foundation::Error("no compute limits".into()))?;
        crate::foundation::ensure(
            len <= limits
                .storage_binding_bytes
                .min(device.capabilities().max_buffer_size)
                && w.div_ceil(8) <= limits.workgroups_per_dimension
                && h.div_ceil(8) <= limits.workgroups_per_dimension,
            "atlas exceeds diagnostic dispatch limits",
        )?;
        let depth = device.buffer(len, U::STORAGE | U::COPY_SRC)?;
        let config = Reduction {
            src: [w, h, 0, 0],
            dst: [w, h, 0, 0],
        };
        let bytes = config.as_bytes();
        let uniform = device.buffer(bytes.len() as u64, U::UNIFORM | U::COPY_DST)?;
        device.upload_buffer(&uniform, 0, bytes)?;
        let pipe = pipelines.compute(&index.compute_key("hiz", &[])?)?;
        let group = device.bind_group(
            &pipe.layouts[0],
            &[
                gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Texture(&atlas.persistent.view),
                },
                gpu::BindingEntry {
                    binding: 1,
                    resource: gpu::Binding::Buffer(&depth),
                },
                gpu::BindingEntry {
                    binding: 2,
                    resource: gpu::Binding::Buffer(&uniform),
                },
            ],
        )?;
        {
            let mut pass = encoder.compute_pass("ReadShadowDepth");
            pass.set_pipeline(&pipe.raw);
            pass.set_bind_group(0, &group);
            pass.dispatch([w.div_ceil(8), h.div_ceil(8), 1]);
        }
        planes.push((depth, len));
    }
    let mut staging = Vec::new();
    for (src, n) in planes {
        let dst = device.buffer(n, U::MAP_READ | U::COPY_DST)?;
        encoder.copy_buffer(&src, 0, &dst, 0, n);
        staging.push((dst, n));
    }
    let ticket = device.queue().submit(vec![encoder.finish()])?;
    let mut samples = Vec::new();
    for (dst, n) in staging {
        samples.push(device.read_buffer(&dst, 0..n, ticket).await?);
    }
    Ok((samples.remove(0), samples.pop().unwrap_or_default()))
}

struct Level {
    uniform: gfx::Buffer,
    dispatch: [u32; 3],
}
pub(crate) struct View {
    old: Option<History>,
    now: History,
    levels: Vec<Level>,
    key: ComputePipelineKey,
    pub supplement: Option<u16>,
    pub later: Option<gpu::CommandEncoder>,
    token: RgHandle<BufferTag>,
}
#[derive(Default)]
pub(crate) struct Occlusion {
    pub enabled: bool,
    pub capture: bool,
    pub number: u64,
    pub histories: HashMap<u64, History>,
    pub views: HashMap<usize, View>,
}
pub(crate) fn plan<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    view: &mut ViewBuildContext<'_>,
) -> Result<bool> {
    let ctx = &mut view.frame_lists.hiz;
    let cull = ctx.enabled && view.frame_lists.capture.report.actual == SubmissionMode::Gpu;
    if !cull && !ctx.capture {
        return Ok(false);
    }
    let (Ok(key), Ok(_), Some(limits)) = (
        view.shader_index.compute_key("hiz", &[]),
        view.shader_index.compute_key("hiz_test", &[]),
        view.device.indirect_limits(),
    ) else {
        return Ok(false);
    };
    let [w, h] = view.size;
    if w == 0
        || h == 0
        || w.div_ceil(8) > limits.workgroups_per_dimension
        || h.div_ceil(8) > limits.workgroups_per_dimension
    {
        return Ok(false);
    }
    let mut dst = [w, h, 0, 0];
    let mut src = dst;
    let mut levels = Vec::new();
    let bytes = loop {
        let [x, y, start, level] = dst;
        let end = u64::from(start) + u64::from(x) * u64::from(y);
        if end * 4
            > limits
                .storage_binding_bytes
                .min(view.device.capabilities().max_buffer_size)
                .min(u32::MAX as u64)
        {
            return Ok(false);
        }
        levels.push(Level {
            uniform: view
                .resources
                .uniform_pod(view.device, &Reduction { src, dst })?,
            dispatch: [x.div_ceil(8), y.div_ceil(8), 1],
        });
        if x == 1 && y == 1 {
            break end * 4;
        }
        src = dst;
        dst = [x.div_ceil(2), y.div_ceil(2), end as u32, level + 1];
    };
    let projection = view
        .pass
        .camera
        .viewport_projection(w as f32 / h as f32, view.pass.orthographic_height)
        .view_projection();
    let old = ctx
        .histories
        .get(&view.pass.view_key)
        .filter(|p| {
            cull && p.size == view.size
                && p.number.checked_add(1) == Some(ctx.number)
                && p.projection == projection
        })
        .cloned();
    let valid = old.is_some();
    if !cull {
        levels.truncate(1);
    }
    let buffer = view.device.labeled_buffer(
        "HiZ",
        bytes,
        gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_SRC,
    )?;
    let token = graph.import_buffer(
        "HiZ",
        buffer.clone(),
        bytes,
        State::SHADER_READ_CS,
        State::SHADER_READ_CS,
    );
    let now = History {
        key: view.pass.view_key,
        buffer,
        size: view.size,
        vp: view.view_proj,
        projection,
        number: ctx.number,
    };
    ctx.views.insert(
        view.view_idx,
        View {
            old,
            now,
            levels,
            key,
            supplement: None,
            later: valid.then(|| view.device.encoder()),
            token,
        },
    );
    Ok(valid)
}

pub(crate) fn reduce<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    view: &ViewBuildContext<'_>,
    depth: RgHandle<TextureTag>,
    finish: bool,
) {
    let id = view.view_idx;
    let Some(data) = view.frame_lists.hiz.views.get(&id) else {
        return;
    };
    let token = data.token;
    let name = if finish { "HiZHistory" } else { "HiZCurrent" };
    for n in 0..data.levels.len() {
        let mut pass = graph.add_compute_pass(format!("{name}_{n}"));
        let tex = pass.read_texture(depth, State::SHADER_READ_CS);
        pass.write_buffer(
            token,
            if n == 0 {
                State::STORAGE_WRITE_CS
            } else {
                State::STORAGE_READ_WRITE_CS
            },
        );
        pass.never_cull();
        pass.execute(move |ctx| {
            let device = ctx.device();
            let srv = ctx.texture_srv(tex)?;
            let (cmd, env) = ctx.split_compute_and_env()?;
            let v = &env.frame_lists.hiz.views[&id];
            let level = &v.levels[n];
            let pipe = env.pipelines.compute(&v.key)?;
            let group = device.bind_group(
                &pipe.layouts[0],
                &[
                    gpu::BindingEntry {
                        binding: 0,
                        resource: gpu::Binding::Texture(srv),
                    },
                    gpu::BindingEntry {
                        binding: 1,
                        resource: gpu::Binding::Buffer(&v.now.buffer),
                    },
                    gpu::BindingEntry {
                        binding: 2,
                        resource: gpu::Binding::Buffer(&level.uniform),
                    },
                ],
            )?;
            cmd.set_pipeline(&pipe.raw);
            cmd.set_bind_group(0, &group);
            cmd.dispatch(level.dispatch);
            Ok(())
        });
    }
    if !finish {
        let mut pass = graph.add_copy_pass("HiZRecheck");
        pass.read_buffer(token, State::SHADER_READ_CS);
        pass.never_cull();
        pass.execute(move |ctx| {
            let (cmd, env) = ctx.split_copy_and_env()?;
            if let Some(v) = env.frame_lists.hiz.views.get_mut(&id)
                && let Some(later) = v.later.take()
            {
                cmd.append(later.finish())?;
            }
            Ok(())
        });
    }
}

impl Occlusion {
    pub fn publish(self) -> HashMap<u64, History> {
        self.views
            .into_values()
            .map(|v| (v.now.key, v.now))
            .collect()
    }
    pub fn prepare(
        &self,
        device: &dyn gpu::Device,
        pipelines: &mut PipelineCache,
        shaders: PbrShaders<'_>,
    ) -> Result<()> {
        for v in self.views.values() {
            pipelines.get_or_build_compute(device, shaders, v.key)?;
        }
        Ok(())
    }
}

pub(crate) struct Probe {
    pipeline: gpu::ComputePipeline,
    layout: gpu::BindGroupLayout,
    old: History,
    now: History,
    phase: u32,
}
impl View {
    pub fn probe(
        &self,
        device: &dyn gpu::Device,
        pipelines: &mut PipelineCache,
        shaders: PbrShaders<'_>,
        index: &ShaderIndex,
        tag: PassTag,
        list: u16,
    ) -> Result<Option<Probe>> {
        let Some(old) = &self.old else {
            return Ok(None);
        };
        let phase = match tag {
            PassTag::PreDepth | PassTag::Velocity => u32::from(self.supplement == Some(list)),
            PassTag::Forward | PassTag::Deferred => 2,
            _ => return Ok(None),
        };
        let pipe =
            pipelines.get_or_build_compute(device, shaders, index.compute_key("hiz_test", &[])?)?;
        Ok(Some(Probe {
            pipeline: pipe.raw.clone(),
            layout: pipe.layouts[0].clone(),
            old: old.clone(),
            now: self.now.clone(),
            phase,
        }))
    }
}
/// Only the query shape and slot-local buffers survive. Projection,
/// history and the recheck encoder always come from this frame.
pub(super) struct RecordedProbe {
    pipeline: gpu::ComputePipeline,
    layout: gpu::BindGroupLayout,
    phase: u32,
    records: gfx::Buffer,
    count: u32,
    geometry: Option<gfx::Buffer>,
}

impl RecordedProbe {
    pub(super) fn replay(
        &self,
        device: &dyn gpu::Device,
        resources: &mut DrawResources,
        view: &mut View,
        first: &mut gpu::CommandEncoder,
    ) -> Result<()> {
        let query = Probe {
            pipeline: self.pipeline.clone(),
            layout: self.layout.clone(),
            old: view
                .old
                .clone()
                .ok_or_else(|| crate::foundation::Error("missing Hi-Z history".into()))?,
            now: view.now.clone(),
            phase: self.phase,
        };
        let cmd = if query.late() {
            view.later
                .as_mut()
                .ok_or_else(|| crate::foundation::Error("missing Hi-Z recheck encoder".into()))?
        } else {
            first
        };
        query.dispatch(
            device,
            cmd,
            resources,
            &self.records,
            self.count,
            self.geometry.as_ref(),
        )
    }
}

impl Probe {
    pub fn late(&self) -> bool {
        self.phase != 0
    }
    pub fn supplement(&self) -> bool {
        self.phase == 1
    }
    pub fn encode(
        &self,
        device: &dyn gpu::Device,
        cmd: &mut gpu::CommandEncoder,
        resources: &mut DrawResources,
        records: &gfx::Buffer,
        n: u32,
        geometry: Option<&gfx::Buffer>,
    ) -> Result<()> {
        self.dispatch(device, cmd, resources, records, n, geometry)?;
        if resources.cull_pages.recording() {
            resources.cull_pages.record_probe(RecordedProbe {
                pipeline: self.pipeline.clone(),
                layout: self.layout.clone(),
                phase: self.phase,
                records: records.clone(),
                count: n,
                geometry: geometry.cloned(),
            });
        }
        Ok(())
    }
    fn dispatch(
        &self,
        device: &dyn gpu::Device,
        cmd: &mut gpu::CommandEncoder,
        resources: &mut DrawResources,
        records: &gfx::Buffer,
        n: u32,
        geometry: Option<&gfx::Buffer>,
    ) -> Result<()> {
        let [w, h] = self.now.size;
        let stride = if geometry.is_some() { 13 } else { 4 };
        let info = resources.uniform_pod(
            device,
            &Query {
                old_vp: self.old.vp.to_cols_array_2d(),
                vp: self.now.vp.to_cols_array_2d(),
                config: [w, h, stride, self.phase],
            },
        )?;
        let buffers = [
            &self.old.buffer,
            &self.now.buffer,
            records,
            &info,
            geometry.unwrap_or(&self.old.buffer),
        ];
        let entries: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| gpu::BindingEntry {
                binding: i as u32,
                resource: gpu::Binding::Buffer(b),
            })
            .collect();
        let group = device.bind_group(&self.layout, &entries)?;
        let mut pass = cmd.compute_pass("HiZTest");
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group);
        pass.dispatch([n.div_ceil(64), 1, 1]);
        Ok(())
    }
}
