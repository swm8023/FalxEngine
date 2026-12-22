use super::{
    cache::{GpuMesh, SharedGpuMesh},
    features::PbrShaders,
    graph::{BufferTag, PassBuilder, RenderGraph, ResourceStateFlags as State, RgHandle},
};
use crate::{
    ecs::Component,
    fileloader::{cooked::MeshVertex, shader::Stage, uid::AssetUid},
    foundation::{Error, Result, ensure},
    rhi::{
        gfx,
        gpu::{self, BufferUsage as Usage},
    },
};
use glam::Mat4;
use std::{collections::HashMap, sync::Arc};

/// Component on a skinned mesh instance. The source vertices are immutable.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct SkinPose(pub Arc<[Mat4]>);

struct Program {
    pipeline: gpu::ComputePipeline,
    layout: gpu::BindGroupLayout,
}
impl Program {
    fn new(device: &dyn gpu::Device, shaders: PbrShaders<'_>) -> Result<Self> {
        let variant = shaders
            .library
            .variants
            .iter()
            .find(|s| s.role == "skinning")
            .ok_or_else(|| Error("missing skinning shader".into()))?;
        let stage = shaders.stage(variant, Stage::Compute)?;
        let layout =
            device.bind_group_layout(&[0, 1, 2, 3].map(|binding| gpu::BindingLayoutEntry {
                binding,
                visibility: gpu::ShaderStages::COMPUTE,
                kind: gpu::BindingKind::Storage {
                    read_only: binding != 3,
                },
                has_dynamic_offset: false,
            }))?;
        let pipeline = device.compute_pipeline(&gpu::ComputePipelineDesc {
            label: "GLB skinning",
            shader: stage.as_gpu(),
            layout: std::slice::from_ref(&layout),
            workgroup_size: [64, 1, 1],
        })?;
        Ok(Self { pipeline, layout })
    }
}

struct Instance {
    source: AssetUid,
    version: u64,
    palette: gfx::Buffer,
    count: usize,
    output: gfx::Buffer,
    group: gfx::Bindings,
    used: bool,
}

#[derive(Default)]
pub(crate) struct SkinCache {
    program: Option<Program>,
    instances: HashMap<(u64, u64), Instance>,
}
pub(crate) struct Dispatch {
    pipeline: gpu::ComputePipeline,
    group: gfx::Bindings,
    buffers: [(gfx::Buffer, u64); 4],
}
impl SkinCache {
    pub(crate) fn warm(&mut self, device: &dyn gpu::Device, shaders: PbrShaders<'_>) -> Result<()> {
        if self.program.is_none() {
            self.program = Some(Program::new(device, shaders)?);
        }
        Ok(())
    }

    pub fn begin(&mut self) {
        self.instances.retain(|_, v| std::mem::take(&mut v.used));
    }
    pub fn prepare(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: (u64, u64),
        uid: AssetUid,
        mesh: &GpuMesh,
        pose: &SkinPose,
    ) -> Result<(SharedGpuMesh, Dispatch)> {
        let (weights, limit, weight_bytes) = mesh
            .weights
            .as_ref()
            .ok_or_else(|| Error("missing skin weights".into()))?;
        ensure(
            pose.0.len() > *limit && pose.0.iter().all(|m| m.is_finite()),
            "invalid skin palette",
        )?;
        self.warm(device, shaders)?;
        let program = self.program.as_ref().unwrap();
        let count = pose.0.len();
        if self
            .instances
            .get(&key)
            .is_none_or(|v| v.source != uid || v.version != mesh.version || v.count != count)
        {
            let palette = device.buffer(count as u64 * 64, Usage::STORAGE | Usage::COPY_DST)?;
            let output = device.buffer(
                mesh.vertex_bytes,
                Usage::STORAGE | Usage::VERTEX | Usage::COPY_SRC,
            )?;
            let group = device.bind_group(
                &program.layout,
                &[&mesh.vertex_buffer, weights, &palette, &output]
                    .into_iter()
                    .enumerate()
                    .map(|(i, b)| gpu::BindingEntry {
                        binding: i as u32,
                        resource: gpu::Binding::Buffer(b),
                    })
                    .collect::<Vec<_>>(),
            )?;
            self.instances.insert(
                key,
                Instance {
                    source: uid,
                    version: mesh.version,
                    palette,
                    count,
                    output,
                    group,
                    used: true,
                },
            );
        }
        let instance = self.instances.get_mut(&key).unwrap();
        instance.used = true;
        let bytes: Vec<_> = pose
            .0
            .iter()
            .flat_map(|m| m.to_cols_array())
            .flat_map(f32::to_le_bytes)
            .collect();
        device.upload_buffer(&instance.palette, 0, &bytes)?;
        let dispatch = Dispatch {
            pipeline: program.pipeline.clone(),
            group: instance.group.clone(),
            buffers: [
                (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
                (weights.clone(), *weight_bytes),
                (instance.palette.clone(), count as u64 * 64),
                (instance.output.clone(), mesh.vertex_bytes),
            ],
        };
        let mut result = mesh.clone();
        result.vertex_buffer = instance.output.clone();
        Ok((SharedGpuMesh::new(result), dispatch))
    }
}

struct Outputs(Vec<RgHandle<BufferTag>>);
pub(crate) fn schedule<E>(graph: &mut RenderGraph<'_, E>, jobs: Vec<Dispatch>) {
    if jobs.is_empty() {
        return;
    }
    let mut scope = graph.scope("Skinning");
    let mut outputs = Vec::new();
    for (i, job) in jobs.into_iter().enumerate() {
        let groups = (job.buffers[0].1 / MeshVertex::STRIDE as u64).div_ceil(64) as u32;
        let mut handles = Vec::new();
        for (n, (buffer, size)) in job.buffers.into_iter().enumerate() {
            let state = if n == 3 {
                State::VERTEX_BUFFER
            } else {
                State::SHADER_READ_CS
            };
            handles.push(scope.import_buffer(format!("Skin_{i}_{n}"), buffer, size, state, state));
        }
        let mut p = scope.add_compute_pass(format!("Skinning_{i}"));
        for &h in &handles[..3] {
            p.read_buffer(h, State::SHADER_READ_CS);
        }
        p.write_buffer(handles[3], State::STORAGE_WRITE_CS);
        outputs.push(handles[3]);
        p.execute(move |ctx| {
            let pass = ctx.compute_pass()?;
            pass.set_pipeline(&job.pipeline);
            pass.set_bind_group(0, &job.group);
            pass.dispatch([groups, 1, 1]);
            Ok(())
        });
    }
    scope.blackboard_mut().insert(Outputs(outputs));
}
pub(crate) fn read_vertices<E>(pass: &mut PassBuilder<'_, '_, E>) {
    if let Some(outputs) = pass.blackboard().get::<Outputs>() {
        for handle in outputs.0.clone() {
            pass.read_buffer(handle, State::VERTEX_BUFFER);
        }
    }
}
