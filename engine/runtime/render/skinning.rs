mod bounds;
pub(crate) use bounds::SkinBounds;

use super::{
    features::{PipelineExecEnv, common},
    graph::{
        BufferTag, PassBuilder, RenderGraph, ResourceStateFlags as State, RgHandle, RgPassParams,
        SystemShaderContract,
    },
    pbr::PbrDrawItem,
    resource::{GpuMesh, SharedGpuMesh},
    shader::ShaderIndex,
};
use crate::{
    ecs::Component,
    fileloader::{cooked::MeshVertex, uid::AssetUid},
    foundation::{Error, Result, ensure},
    rhi::{
        gfx,
        gpu::{self, BufferUsage as Usage},
    },
};
use glam::{Mat4, Vec3};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Component on a skinned mesh instance. The source vertices are immutable.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct SkinPose(pub Arc<[Mat4]>);

#[derive(RgPassParams)]
struct SkinningParams {
    #[rg(storage_read, name = "vertices")]
    vertices: RgHandle<BufferTag>,
    #[rg(storage_read, name = "influences")]
    influences: RgHandle<BufferTag>,
    #[rg(storage_read, name = "palette")]
    palette: RgHandle<BufferTag>,
    #[rg(storage_write, name = "deformed")]
    deformed: RgHandle<BufferTag>,
}

pub const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "skinning",
        collect_bindings: SkinningParams::collect_schema,
        keywords: &[],
    }
}

/// Counters for the most recently submitted frame on this device. Instances
/// count (view, object) pairs. Work and bytes count distinct GPU jobs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct SkinningStats {
    pub instances: usize,
    pub primary_visible: usize,
    pub history_resets: usize,
    pub dispatches: usize,
    pub vertices: u64,
    pub palette_bytes: u64,
    /// Live palette and double-buffered vertex allocations, excluding the source mesh.
    pub gpu_bytes: u64,
    /// Jobs with a valid posed box. WPO can still disable rejection in a particular view.
    pub dynamic_bounds: usize,
}

type WorldBounds = (Vec3, Vec3);

/// A buffer pair can serve multiple cameras. Only the spare may be
/// overwritten while the current buffer is still a velocity input.
struct Deformation {
    source: AssetUid,
    version: u64,
    vertex_bytes: u64,
    count: usize,
    palette: gfx::Buffer,
    current: gfx::Buffer,
    spare: gfx::Buffer,
    bounds: Option<([f32; 3], [f32; 3])>,
}

struct History {
    slot: usize,
    visible: bool,
    world: Option<WorldBounds>,
}

impl History {
    fn continuous(&self, world: Option<WorldBounds>) -> bool {
        if !self.visible {
            return false;
        }
        // Treat a jump between disjoint enclosing spheres as a teleport.
        // Use actual posed dimensions so tiny and world-scale rigs agree.
        if let (Some((a, ha)), Some((b, hb))) = (self.world, world) {
            return a.distance(b) <= ha.length() + hb.length();
        }
        true
    }
}

#[derive(Default)]
pub(crate) struct SkinCache {
    history: HashMap<(u64, u64), History>,
    outputs: Vec<Deformation>,
    pub(crate) stats: SkinningStats,
}

struct Dispatch {
    pose: SkinPose,
    buffers: [(gfx::Buffer, u64); 4],
}

/// Owned by FrameQueue. Dropping a prewarm, failed acquire, graph or submit
/// leaves every committed history entry (including missing views) intact.
#[derive(Default)]
pub(crate) struct SkinFrame {
    next: SkinCache,
    jobs: Vec<Dispatch>,
    shared: HashMap<(usize, usize), usize>,
    claimed: HashSet<usize>,
    spares: Option<HashMap<(u64, usize), Vec<usize>>>,
}

pub(crate) struct PreparedSkin {
    pub mesh: SharedGpuMesh,
    pub slot: usize,
    pub world: Option<WorldBounds>,
}

impl SkinCache {
    pub(crate) fn commit(&mut self, frame: SkinFrame) {
        *self = frame.next;
        #[cfg(feature = "profiler")]
        if crate::profiler::is_capturing() {
            let s = self.stats;
            for (name, unit, value) in [
                ("View instances", "", s.instances as u64),
                ("Primary visible", "", s.primary_visible as u64),
                ("History resets", "", s.history_resets as u64),
                ("Dispatches", "", s.dispatches as u64),
                ("Vertices", "", s.vertices),
                ("Palette uploads", "bytes", s.palette_bytes),
                ("GPU buffers", "bytes", s.gpu_bytes),
                ("Posed bounds", "", s.dynamic_bounds as u64),
            ] {
                crate::profile_counter!(
                    crate::profiler::MODULE_RENDERING,
                    "Skinning",
                    name,
                    unit,
                    value
                );
            }
        }
    }
}

impl SkinFrame {
    // A new view may be visited before the continuing view of the same actor.
    // Both the palette and spare are fully overwritten, so their allocation
    // depends only on size. Velocity still comes exclusively from this view's
    // matching history. Build the size index only on a miss, once per frame.
    fn claim_spare<'a>(
        &mut self,
        committed: &'a SkinCache,
        old: Option<&History>,
        vertex_bytes: u64,
        count: usize,
    ) -> Option<&'a Deformation> {
        if self.claimed.len() == committed.outputs.len() {
            return None;
        }
        if let Some(h) = old
            && self.claimed.insert(h.slot)
        {
            return Some(&committed.outputs[h.slot]);
        }
        let spares = self.spares.get_or_insert_with(|| {
            let mut buckets: HashMap<_, Vec<usize>> = HashMap::new();
            for (slot, output) in committed.outputs.iter().enumerate() {
                buckets
                    .entry((output.vertex_bytes, output.count))
                    .or_default()
                    .push(slot);
            }
            buckets
        });
        let slots = spares.get_mut(&(vertex_bytes, count))?;
        while let Some(slot) = slots.pop() {
            if self.claimed.insert(slot) {
                return Some(&committed.outputs[slot]);
            }
        }
        None
    }

    pub(crate) fn prepare(
        &mut self,
        device: &dyn gpu::Device,
        committed: &SkinCache,
        view_key: u64,
        obj: &PbrDrawItem,
        mesh: &GpuMesh,
        pose: &SkinPose,
    ) -> Result<PreparedSkin> {
        let key = (view_key, obj.object_key);
        let old = committed.history.get(&key).filter(|h| {
            let output = &committed.outputs[h.slot];
            output.source == obj.mesh.uid
                && output.version == mesh.version
                && output.vertex_bytes == mesh.vertex_bytes
                && output.count == pose.0.len()
        });
        // The jobs hold both allocations alive until all views are collected.
        // World-space model transforms are applied later, outside the compute pass.
        let identity = (mesh.vertex_buffer.resource_key(), pose.0.as_ptr() as usize);
        let slot = if let Some(&slot) = self.shared.get(&identity) {
            slot
        } else {
            // If the cameras diverge after sharing a pose, only the first new
            // job may reuse its spare. Both still read the same old current.
            let reuse = self.claim_spare(committed, old, mesh.vertex_bytes, pose.0.len());
            let slot = self.add_job(device, obj.mesh.uid, mesh, pose, reuse)?;
            self.shared.insert(identity, slot);
            slot
        };
        let output = &self.next.outputs[slot];
        let mut result = mesh.clone();
        let world = output.bounds.and_then(|(min, max)| {
            result.aabb_min = min;
            result.aabb_max = max;
            // A mesh-wide union is conservative for every material range,
            // including fine culling, sort centers and refractive lenses.
            for sub in &mut result.submeshes {
                sub.aabb_min = min;
                sub.aabb_max = max;
            }
            super::compute_world_aabb(obj.model, min, max)
                .map(|(c, h)| (Vec3::from_array(c), Vec3::from_array(h)))
        });
        let previous = old.filter(|h| h.continuous(world));
        result.vertex_buffer = output.current.clone();
        result.prev_vertex_buffer = Some(
            previous
                .map(|h| &committed.outputs[h.slot].current)
                .unwrap_or(&output.current)
                .clone(),
        );
        let history = History {
            slot,
            visible: false,
            world,
        };
        ensure(
            self.next.history.insert(key, history).is_none(),
            "duplicate skinned object key within a view",
        )?;
        self.next.stats.instances += 1;
        self.next.stats.history_resets += usize::from(previous.is_none());
        Ok(PreparedSkin {
            mesh: SharedGpuMesh::new(result),
            slot,
            world,
        })
    }

    fn add_job(
        &mut self,
        device: &dyn gpu::Device,
        source: AssetUid,
        mesh: &GpuMesh,
        pose: &SkinPose,
        reuse: Option<&Deformation>,
    ) -> Result<usize> {
        let (weights, limit, weight_bytes) = mesh
            .weights
            .as_ref()
            .ok_or_else(|| Error("missing skin weights".into()))?;
        let count = pose.0.len();
        ensure(
            count > *limit && pose.0.iter().all(|m| m.is_finite()),
            "invalid skin palette",
        )?;
        let palette_bytes = count as u64 * 64;
        let (palette, current, spare) = if let Some(prev) = reuse {
            (
                prev.palette.clone(),
                prev.spare.clone(),
                prev.current.clone(),
            )
        } else {
            let usage = Usage::STORAGE | Usage::VERTEX | Usage::COPY_SRC;
            (
                device.buffer(palette_bytes, Usage::STORAGE | Usage::COPY_DST)?,
                device.buffer(mesh.vertex_bytes, usage)?,
                device.buffer(mesh.vertex_bytes, usage)?,
            )
        };
        let bounds = mesh.skin_bounds.as_ref().and_then(|b| b.posed(pose));
        let slot = self.jobs.len();
        self.jobs.push(Dispatch {
            pose: pose.clone(),
            buffers: [
                (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
                (weights.clone(), *weight_bytes),
                (palette.clone(), palette_bytes),
                (current.clone(), mesh.vertex_bytes),
            ],
        });
        self.next.outputs.push(Deformation {
            source,
            version: mesh.version,
            vertex_bytes: mesh.vertex_bytes,
            count,
            palette,
            current,
            spare,
            bounds,
        });
        self.next.stats.dispatches += 1;
        self.next.stats.vertices += mesh.vertex_bytes / MeshVertex::STRIDE as u64;
        self.next.stats.palette_bytes += palette_bytes;
        self.next.stats.gpu_bytes += palette_bytes + 2 * mesh.vertex_bytes;
        self.next.stats.dynamic_bounds += usize::from(bounds.is_some());
        Ok(slot)
    }

    pub(crate) fn mark_visible(&mut self, view_key: u64, objects: &[PbrDrawItem], visible: &[u32]) {
        for &index in visible {
            let obj = &objects[index as usize];
            if obj.skin.is_some()
                && let Some(h) = self.next.history.get_mut(&(view_key, obj.object_key))
            {
                h.visible = true;
                self.next.stats.primary_visible += 1;
            }
        }
    }
}

pub(crate) struct Outputs(Vec<RgHandle<BufferTag>>);

pub(crate) fn schedule<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    shader_index: &ShaderIndex,
    device: &dyn gpu::Device,
    frame: &mut SkinFrame,
) -> Result<Outputs> {
    if frame.jobs.is_empty() {
        return Ok(Outputs(Vec::new()));
    }
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Skinning::UploadAndSchedule");
    let skin_key = shader_index.compute_key("skinning", &[])?;
    let mut scope = graph.scope("Skinning");
    let mut outputs = Vec::with_capacity(frame.jobs.len());
    let mut bytes = Vec::new();
    for (i, job) in frame.jobs.drain(..).enumerate() {
        bytes.clear();
        for &matrix in job.pose.0.iter() {
            bytes.extend_from_slice(&super::pbr::matrix_bytes(matrix));
        }
        device.upload_buffer(&job.buffers[2].0, 0, &bytes)?;
        let groups = (job.buffers[0].1 / MeshVertex::STRIDE as u64).div_ceil(64) as u32;
        let mut handles = Vec::with_capacity(4);
        for (n, (buffer, size)) in job.buffers.into_iter().enumerate() {
            let state = if n == 3 {
                State::VERTEX_BUFFER
            } else {
                State::SHADER_READ_CS
            };
            handles.push(scope.import_buffer(format!("Skin_{i}_{n}"), buffer, size, state, state));
        }
        common::add_compute_pass(
            &mut scope,
            format!("Skinning_{i}"),
            SkinningParams {
                vertices: handles[0],
                influences: handles[1],
                palette: handles[2],
                deformed: handles[3],
            },
            [groups, 1, 1],
            move |env| env.pipelines.compute_entry(&skin_key),
        )?;
        outputs.push(handles[3]);
    }
    Ok(Outputs(outputs))
}

impl Outputs {
    pub(crate) fn bind_view<E>(&self, graph: &mut RenderGraph<'_, E>, slots: &[usize]) {
        if !slots.is_empty() {
            graph
                .blackboard_mut()
                .insert(Outputs(slots.iter().map(|&slot| self.0[slot]).collect()));
        }
    }
}

pub(crate) fn read_vertices<E>(pass: &mut PassBuilder<'_, '_, E>) {
    if let Some(outputs) = pass.blackboard().get::<Outputs>() {
        for handle in outputs.0.clone() {
            pass.read_buffer(handle, State::VERTEX_BUFFER);
        }
    }
}
