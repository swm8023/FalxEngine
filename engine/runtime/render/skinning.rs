use super::{
    graph::{BufferTag, PassBuilder, RenderGraph, ResourceStateFlags as State, RgHandle},
    resource::{GpuMesh, SharedGpuMesh},
    shader::PbrShaders,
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
            .shaders
            .iter()
            .flat_map(|s| s.variants.iter())
            .find(|v| v.role == "skinning")
            .ok_or_else(|| Error("missing skinning shader".into()))?;
        let stage = shaders.stage(variant, Stage::Compute)?;
        let module = stage.create_module(device, "GLB skinning", [64, 1, 1])?;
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
            shader: stage.as_gpu(&module),
            layout: std::slice::from_ref(&layout),
            workgroup_size: [64, 1, 1],
        })?;
        Ok(Self { pipeline, layout })
    }
}

/// Double-buffered ping-pong skinning state so `velocity_skinned_opaque` can read both
/// `curr_vertex_buffer` (Slot 0) and `prev_vertex_buffer` (Slot 2) with zero extra dispatches.
struct Instance {
    source: AssetUid,
    version: u64,
    palette: gfx::Buffer,
    count: usize,
    outputs: [gfx::Buffer; 2],
    groups: [gfx::Bindings; 2],
    write_idx: usize,
    has_prev: bool,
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
            let out0 = device.buffer(
                mesh.vertex_bytes,
                Usage::STORAGE | Usage::VERTEX | Usage::COPY_SRC,
            )?;
            let out1 = device.buffer(
                mesh.vertex_bytes,
                Usage::STORAGE | Usage::VERTEX | Usage::COPY_SRC,
            )?;
            let make_group = |output: &gfx::Buffer| -> Result<gfx::Bindings> {
                device.bind_group(
                    &program.layout,
                    &[&mesh.vertex_buffer, weights, &palette, output]
                        .into_iter()
                        .enumerate()
                        .map(|(i, b)| gpu::BindingEntry {
                            binding: i as u32,
                            resource: gpu::Binding::Buffer(b),
                        })
                        .collect::<Vec<_>>(),
                )
            };
            let group0 = make_group(&out0)?;
            let group1 = make_group(&out1)?;
            self.instances.insert(
                key,
                Instance {
                    source: uid,
                    version: mesh.version,
                    palette,
                    count,
                    outputs: [out0, out1],
                    groups: [group0, group1],
                    write_idx: 0,
                    has_prev: false,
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

        let curr_idx = instance.write_idx;
        let prev_idx = if instance.has_prev { 1 - curr_idx } else { curr_idx };
        let curr_out = instance.outputs[curr_idx].clone();
        let prev_out = instance.outputs[prev_idx].clone();
        let curr_group = instance.groups[curr_idx].clone();
        instance.has_prev = true;
        instance.write_idx = 1 - curr_idx;

        let dispatch = Dispatch {
            pipeline: program.pipeline.clone(),
            group: curr_group,
            buffers: [
                (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
                (weights.clone(), *weight_bytes),
                (instance.palette.clone(), count as u64 * 64),
                (curr_out.clone(), mesh.vertex_bytes),
            ],
        };
        let mut result = mesh.clone();
        result.vertex_buffer = curr_out;
        result.prev_vertex_buffer = Some(prev_out);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        shader_v2::{CompiledStageRef, CompiledVariant, ShaderEntry, ShaderLibraryV2, StageBlob},
        uid::AssetUid,
    };
    use crate::render::graph::tests::FakeDevice;
    use crate::rhi::gpu::Device as _;

    #[test]
    fn dual_buffer_skin_cache_ping_pongs_curr_and_prev_vertex_buffers() {
        let device = FakeDevice::default_wgpu_like();
        let mut lib = ShaderLibraryV2::default();
        let blob = lib.intern_blob(StageBlob::from_wgsl("fn cs() {}".into()));
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("test", "skin"),
            path: "engine/skinning.shader.toml".into(),
            name: "Skinning".into(),
            variants: vec![CompiledVariant {
                pass: "skinning".into(),
                role: "skinning".into(),
                variant_key_hash: 0,
                values: Default::default(),
                bindings: vec![],
                stages: vec![CompiledStageRef {
                    kind: Stage::Compute,
                    entry: "cs".into(),
                    blob_index: blob,
                    constants: vec![],
                    inputs: vec![],
                    workgroup_size: [64, 1, 1],
                }],
                capabilities: Default::default(),
                default_render_state: Default::default(),
            }],
            ..Default::default()
        });
        let shaders = PbrShaders::web(&lib);

        let vb = device
            .buffer(
                MeshVertex::STRIDE as u64 * 4,
                Usage::VERTEX | Usage::STORAGE,
            )
            .unwrap();
        let ib = device.buffer(16, Usage::INDEX).unwrap();
        let wb = device.buffer(128, Usage::STORAGE).unwrap();
        let mesh = GpuMesh {
            weights: Some((wb, 0, 128)),
            version: 1,
            vertex_buffer: vb,
            prev_vertex_buffer: None,
            vertex_bytes: MeshVertex::STRIDE as u64 * 4,
            index_buffer: ib,
            index_bytes: 16,
            submeshes: vec![],
            aabb_min: [-1.0; 3],
            aabb_max: [1.0; 3],
            vram_bytes: MeshVertex::STRIDE as u64 * 4 + 16 + 128,
        };
        let pose = SkinPose(Arc::from([Mat4::IDENTITY]));
        let mesh_uid = AssetUid::deterministic("test", "hero");
        let mut cache = SkinCache::default();

        // Frame 0: prev == curr (no motion smear on first frame).
        cache.begin();
        let (f0, _) = cache
            .prepare(&device, shaders, (1, 42), mesh_uid, &mesh, &pose)
            .unwrap();
        assert!(f0.vertex_buffer.same_resource(f0.prev_vertex_buffer.as_ref().unwrap()));

        // Frame 1: curr swaps to output[1], prev points to frame 0's output[0].
        cache.begin();
        let (f1, _) = cache
            .prepare(&device, shaders, (1, 42), mesh_uid, &mesh, &pose)
            .unwrap();
        assert!(!f1.vertex_buffer.same_resource(&f0.vertex_buffer));
        assert!(f1.prev_vertex_buffer.as_ref().unwrap().same_resource(&f0.vertex_buffer));

        // Frame 2: curr returns to output[0], prev points to frame 1's output[1].
        cache.begin();
        let (f2, _) = cache
            .prepare(&device, shaders, (1, 42), mesh_uid, &mesh, &pose)
            .unwrap();
        assert!(f2.vertex_buffer.same_resource(&f0.vertex_buffer));
        assert!(f2.prev_vertex_buffer.as_ref().unwrap().same_resource(&f1.vertex_buffer));
    }
}
