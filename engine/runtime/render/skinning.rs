mod bounds;
pub(crate) use bounds::SkinBounds;

use super::{
    Frame,
    features::PipelineExecEnv,
    graph::{
        BufferTag, GpuUniform, PassBuilder, RenderGraph, ResourceStateFlags as State,
        RgBufferSlice, RgHandle, RgPassParams, SystemShaderContract,
    },
    pbr::PbrDrawItem,
    resource::{GpuMesh, SharedGpuMesh},
    scene_draw::{CullViewKind, ViewCull},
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

const INFLUENCE_BYTES: u64 = 32;
const PALETTE_MATRIX_BYTES: u64 = 64;

/// Component on a skinned mesh instance. The source vertices are immutable.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct SkinPose(pub Arc<[Mat4]>);

/// Per-dispatch skinning parameters bound at `@group(0) @binding(4)` (`vec4u`):
/// `[palette_offset, vertex_count, influence_stride, flags]` (`flags = 0` for LBS).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
struct SkinDispatchParamsGpu {
    params: [u32; 4],
}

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
    #[rg(uniform_pod = SkinDispatchParamsGpu, name = "params")]
    params: gfx::Buffer,
}

pub const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "skinning",
        collect_bindings: SkinningParams::collect_schema,
        keywords: &[],
    }
}

/// Counters for the most recently submitted frame on this device. Instances
/// count (view, object) pairs. Work and bytes count distinct executed GPU jobs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct SkinningStats {
    pub instances: usize,
    pub primary_visible: usize,
    pub history_resets: usize,
    pub dispatches: usize,
    pub passes: usize,
    pub vertices: u64,
    pub palette_bytes: u64,
    /// Live palette and double-buffered vertex allocations, excluding the source mesh.
    pub gpu_bytes: u64,
    /// Jobs with a valid posed box. WPO can still disable rejection in a particular view.
    pub dynamic_bounds: usize,
}

type WorldBounds = (Vec3, Vec3);
type LocalBounds = ([f32; 3], [f32; 3]);

/// A buffer pair can serve multiple cameras. Only the spare may be
/// overwritten while the current buffer is still a velocity input.
struct Deformation {
    source: AssetUid,
    version: u64,
    vertex_bytes: u64,
    count: usize,
    current: gfx::Buffer,
    spare: gfx::Buffer,
    /// Pose baked into `current`, populated only once deformed on GPU (or preserved stationary).
    deformed_pose: Option<SkinPose>,
    bounds: Option<LocalBounds>,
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
    palette_buffer: Option<(gfx::Buffer, u64)>,
    params_buffer: Option<(gfx::Buffer, u64)>,
    pub(crate) stats: SkinningStats,
}

struct Dispatch {
    slot: usize,
    pose: SkinPose,
    vertices: (gfx::Buffer, u64),
    influences: (gfx::Buffer, u64),
    deformed: gfx::Buffer,
    vertex_bytes: u64,
    vertex_count: u64,
    influence_stride: u32,
    palette_bytes: u64,
    needs_dispatch: bool,
    visible: bool,
    /// Preserves the swapped-out valid `Deformation` state so culled jobs un-swap cleanly
    /// without marking an un-dispatched `spare` buffer as deformed.
    prior_state: Option<(SkinPose, Option<LocalBounds>)>,
}

/// Owned by FrameQueue. Dropping a prewarm, failed acquire, graph or submit
/// leaves every committed history entry (including missing views) intact.
#[derive(Default)]
pub(crate) struct SkinFrame {
    next: SkinCache,
    jobs: Vec<Dispatch>,
    shared: HashMap<(usize, usize), usize>,
    claimed: HashSet<usize>,
    reserved: HashSet<usize>,
    shared_old_slots: HashMap<(AssetUid, usize), usize>,
    spares: Option<HashMap<u64, Vec<usize>>>,
    inherited_buffers: bool,
}

pub(crate) struct PreparedSkin {
    pub mesh: SharedGpuMesh,
    pub slot: usize,
    pub world: Option<WorldBounds>,
    pub history_reset: bool,
}

#[inline]
fn pose_unchanged(committed: &SkinPose, current: &SkinPose) -> bool {
    Arc::ptr_eq(&committed.0, &current.0) || committed.0.as_ref() == current.0.as_ref()
}

#[inline]
fn matches_mesh(
    output: &Deformation,
    source: AssetUid,
    version: u64,
    vertex_bytes: u64,
    count: usize,
) -> bool {
    output.source == source
        && output.version == version
        && output.vertex_bytes == vertex_bytes
        && output.count == count
}

#[inline]
fn matches_stationary(
    output: &Deformation,
    source: AssetUid,
    version: u64,
    vertex_bytes: u64,
    pose: &SkinPose,
) -> bool {
    matches_mesh(output, source, version, vertex_bytes, pose.0.len())
        && output
            .deformed_pose
            .as_ref()
            .is_some_and(|prev| pose_unchanged(prev, pose))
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
                ("Passes", "", s.passes as u64),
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
    /// Pre-indexes continuing `(view_key, object_key)` slots before per-view `prepare` calls so
    /// newly spawned actors never steal a continuing/stationary actor's buffer pair, while a new
    /// view visited ahead of a continuing view sharing the same `(mesh, pose)` can reuse its slot.
    pub(crate) fn begin_frame(&mut self, committed: &SkinCache, frame: &Frame) {
        if committed.outputs.is_empty() {
            return;
        }
        for pass in &frame.pbr_passes {
            for obj in pass.objects.iter() {
                let Some(pose) = obj.skin.as_ref() else {
                    continue;
                };
                let Some(h) = committed.history.get(&(pass.view_key, obj.object_key)) else {
                    continue;
                };
                let output = &committed.outputs[h.slot];
                if output.source == obj.mesh.uid && output.count == pose.0.len() {
                    self.reserved.insert(h.slot);
                    self.shared_old_slots
                        .entry((obj.mesh.uid, pose.0.as_ptr() as usize))
                        .or_insert(h.slot);
                }
            }
        }
    }

    // A new view may be visited before the continuing view of the same actor.
    // The spare vertex buffer is fully overwritten, so its allocation depends
    // only on vertex byte size. Velocity still comes exclusively from this
    // view's matching history. Build the size index only on a miss, once per frame.
    fn claim_spare<'a>(
        &mut self,
        committed: &'a SkinCache,
        preferred_slot: Option<usize>,
        vertex_bytes: u64,
    ) -> Option<&'a Deformation> {
        if self.claimed.len() == committed.outputs.len() {
            return None;
        }
        if let Some(slot) = preferred_slot
            && self.claimed.insert(slot)
        {
            return Some(&committed.outputs[slot]);
        }
        let spares = self.spares.get_or_insert_with(|| {
            let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
            for (slot, output) in committed.outputs.iter().enumerate() {
                if !self.reserved.contains(&slot) {
                    buckets.entry(output.vertex_bytes).or_default().push(slot);
                }
            }
            buckets
        });
        let slots = spares.get_mut(&vertex_bytes)?;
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
        if !self.inherited_buffers {
            self.next.palette_buffer = committed.palette_buffer.clone();
            self.next.params_buffer = committed.params_buffer.clone();
            self.inherited_buffers = true;
        }
        let key = (view_key, obj.object_key);
        let old = committed.history.get(&key).filter(|h| {
            matches_mesh(
                &committed.outputs[h.slot],
                obj.mesh.uid,
                mesh.version,
                mesh.vertex_bytes,
                pose.0.len(),
            )
        });
        // The jobs hold both allocations alive until all views are collected.
        // World-space model transforms are applied later, outside the compute pass.
        let pose_ptr = pose.0.as_ptr() as usize;
        let identity = (mesh.vertex_buffer.resource_key(), pose_ptr);
        let slot = if let Some(&slot) = self.shared.get(&identity) {
            slot
        } else {
            let preferred_slot = old.map(|h| h.slot).or_else(|| {
                self.shared_old_slots
                    .get(&(obj.mesh.uid, pose_ptr))
                    .copied()
                    .filter(|&s| {
                        matches_mesh(
                            &committed.outputs[s],
                            obj.mesh.uid,
                            mesh.version,
                            mesh.vertex_bytes,
                            pose.0.len(),
                        )
                    })
            });
            let stationary = preferred_slot
                .filter(|&s| {
                    matches_stationary(
                        &committed.outputs[s],
                        obj.mesh.uid,
                        mesh.version,
                        mesh.vertex_bytes,
                        pose,
                    )
                })
                .filter(|&s| self.claimed.insert(s))
                .map(|s| &committed.outputs[s]);
            let slot = if let Some(prev) = stationary {
                self.add_stationary_job(obj.mesh.uid, mesh, pose, prev)?
            } else {
                // If the cameras diverge after sharing a pose, only the first new
                // job may reuse its spare. Both still read the same old current.
                let reuse = self.claim_spare(committed, preferred_slot, mesh.vertex_bytes);
                self.add_dirty_job(device, obj.mesh.uid, mesh, pose, reuse)?
            };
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
        let history_reset = previous.is_none();
        self.next.stats.instances += 1;
        self.next.stats.history_resets += usize::from(history_reset);
        Ok(PreparedSkin {
            mesh: SharedGpuMesh::new(result),
            slot,
            world,
            history_reset,
        })
    }

    fn add_stationary_job(
        &mut self,
        source: AssetUid,
        mesh: &GpuMesh,
        pose: &SkinPose,
        prev: &Deformation,
    ) -> Result<usize> {
        let (weights, limit, weight_bytes) = mesh
            .weights
            .as_ref()
            .ok_or_else(|| Error("missing skin weights".into()))?;
        let count = pose.0.len();
        let fast_same = prev
            .deformed_pose
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(&p.0, &pose.0));
        ensure(
            count > *limit && (fast_same || pose.0.iter().all(|m| m.is_finite())),
            "invalid skin palette",
        )?;
        let vertex_count = mesh.vertex_bytes / MeshVertex::STRIDE as u64;
        let slot = self.jobs.len();
        let bounds = prev.bounds;
        let committed_pose = prev.deformed_pose.clone().unwrap_or_else(|| pose.clone());
        self.jobs.push(Dispatch {
            slot,
            pose: committed_pose.clone(),
            vertices: (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
            influences: (weights.clone(), *weight_bytes),
            deformed: prev.current.clone(),
            vertex_bytes: mesh.vertex_bytes,
            vertex_count,
            influence_stride: 0,
            palette_bytes: count as u64 * PALETTE_MATRIX_BYTES,
            needs_dispatch: false,
            visible: false,
            prior_state: None,
        });
        self.next.outputs.push(Deformation {
            source,
            version: mesh.version,
            vertex_bytes: mesh.vertex_bytes,
            count,
            current: prev.current.clone(),
            spare: prev.spare.clone(),
            deformed_pose: Some(committed_pose),
            bounds,
        });
        self.next.stats.gpu_bytes += 2 * mesh.vertex_bytes;
        self.next.stats.dynamic_bounds += usize::from(bounds.is_some());
        Ok(slot)
    }

    fn add_dirty_job(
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
        let vertex_count = mesh.vertex_bytes / MeshVertex::STRIDE as u64;
        let influence_stride = (*weight_bytes / INFLUENCE_BYTES)
            .checked_div(vertex_count)
            .unwrap_or(0);
        let influence_stride = u32::try_from(influence_stride)
            .map_err(|_| Error("skin influence stride exceeds u32::MAX".into()))?;
        ensure(
            u32::try_from(vertex_count).is_ok(),
            "skin vertex count exceeds u32::MAX",
        )?;
        let palette_bytes = (count as u64)
            .checked_mul(PALETTE_MATRIX_BYTES)
            .ok_or_else(|| Error("skin palette byte size overflow".into()))?;
        let (current, spare, prior_state) = if let Some(prev) = reuse {
            let prior = if matches_mesh(prev, source, mesh.version, mesh.vertex_bytes, count) {
                prev.deformed_pose
                    .as_ref()
                    .map(|p| (p.clone(), prev.bounds))
            } else {
                None
            };
            (prev.spare.clone(), prev.current.clone(), prior)
        } else {
            let usage = Usage::STORAGE | Usage::VERTEX | Usage::COPY_SRC;
            (
                device.buffer(mesh.vertex_bytes, usage)?,
                device.buffer(mesh.vertex_bytes, usage)?,
                None,
            )
        };
        let bounds = mesh.skin_bounds.as_ref().and_then(|b| b.posed(pose));
        let slot = self.jobs.len();
        self.jobs.push(Dispatch {
            slot,
            pose: pose.clone(),
            vertices: (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
            influences: (weights.clone(), *weight_bytes),
            deformed: current.clone(),
            vertex_bytes: mesh.vertex_bytes,
            vertex_count,
            influence_stride,
            palette_bytes,
            needs_dispatch: true,
            visible: false,
            prior_state,
        });
        self.next.outputs.push(Deformation {
            source,
            version: mesh.version,
            vertex_bytes: mesh.vertex_bytes,
            count,
            current,
            spare,
            deformed_pose: None,
            bounds,
        });
        self.next.stats.gpu_bytes += 2 * mesh.vertex_bytes;
        self.next.stats.dynamic_bounds += usize::from(bounds.is_some());
        Ok(slot)
    }

    fn mark_slot_visible(&mut self, slot: usize) {
        if let Some(job) = self.jobs.get_mut(slot)
            && !job.visible
        {
            job.visible = true;
            if job.needs_dispatch {
                self.next.stats.dispatches += 1;
                self.next.stats.vertices += job.vertex_count;
                self.next.stats.palette_bytes += job.palette_bytes;
            }
        }
    }

    pub(crate) fn mark_visible(&mut self, view_key: u64, objects: &[PbrDrawItem], visible: &[u32]) {
        for &index in visible {
            let obj = &objects[index as usize];
            if obj.skin.is_some()
                && let Some(h) = self.next.history.get_mut(&(view_key, obj.object_key))
            {
                let slot = h.slot;
                if !h.visible {
                    h.visible = true;
                    self.next.stats.primary_visible += 1;
                }
                self.mark_slot_visible(slot);
            }
        }
    }

    /// Marks every skinned actor visible in ANY primary, dirty shadow, or planar capture frustum
    /// for GPU deformation, while tracking `primary_visible` & velocity history strictly on the
    /// primary view. Returns deduplicated job slots consumed by this view.
    pub(crate) fn mark_view_visible(
        &mut self,
        view_key: u64,
        objects: &[PbrDrawItem],
        cull: &ViewCull,
    ) -> Vec<usize> {
        let mut slots = Vec::new();
        for vres in cull.views() {
            let is_primary = vres.kind == CullViewKind::Primary;
            if is_primary {
                self.mark_visible(view_key, objects, &vres.visible_objects);
            }
            for &index in &vres.visible_objects {
                let obj = &objects[index as usize];
                if obj.skin.is_some()
                    && let Some(h) = self.next.history.get(&(view_key, obj.object_key))
                {
                    let slot = h.slot;
                    if !is_primary {
                        self.mark_slot_visible(slot);
                    }
                    slots.push(slot);
                }
            }
        }
        slots.sort_unstable();
        slots.dedup();
        slots
    }
}

#[derive(Default)]
pub(crate) struct Outputs {
    handles: Vec<Option<RgHandle<BufferTag>>>,
}

struct ViewOutputs(Vec<RgHandle<BufferTag>>);

fn ensure_shared_buffer(
    device: &dyn gpu::Device,
    slot: &mut Option<(gfx::Buffer, u64)>,
    label: &str,
    needed_bytes: u64,
    usage: Usage,
) -> Result<(gfx::Buffer, u64)> {
    let max_bytes = device.capabilities().max_buffer_size;
    ensure(
        needed_bytes <= max_bytes,
        &format!("{label} exceeds device max_buffer_size"),
    )?;
    if let Some((buf, cap)) = slot.as_ref()
        && *cap >= needed_bytes
    {
        return Ok((buf.clone(), *cap));
    }
    let old_cap = slot.as_ref().map_or(0, |(_, cap)| *cap);
    let next_cap = if old_cap == 0 {
        needed_bytes
    } else {
        old_cap.saturating_mul(2).clamp(needed_bytes, max_bytes)
    };
    let buf = device.labeled_buffer(label, next_cap, usage)?;
    *slot = Some((buf.clone(), next_cap));
    Ok((buf, next_cap))
}

pub(crate) fn schedule<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    shader_index: &ShaderIndex,
    device: &dyn gpu::Device,
    frame: &mut SkinFrame,
) -> Result<Outputs> {
    let job_count = frame.next.outputs.len();
    let mut visible_dirty = Vec::new();
    for job in frame.jobs.drain(..) {
        if job.visible && job.needs_dispatch {
            visible_dirty.push(job);
        } else if !job.visible && job.needs_dispatch {
            // Un-swap culled dirty jobs so the untouched prior buffer remains authoritative
            // and an un-dispatched spare is never treated as a valid deformed pose.
            let out = &mut frame.next.outputs[job.slot];
            if let Some((prior_pose, prior_bounds)) = job.prior_state {
                std::mem::swap(&mut out.current, &mut out.spare);
                out.deformed_pose = Some(prior_pose);
                out.bounds = prior_bounds;
            } else {
                out.deformed_pose = None;
            }
        }
    }

    let update_live_gpu_bytes = |next: &mut SkinCache| {
        let palette_cap = next.palette_buffer.as_ref().map_or(0, |(_, cap)| *cap);
        let vertex_pool: u64 = next.outputs.iter().map(|o| 2 * o.vertex_bytes).sum();
        next.stats.gpu_bytes = palette_cap + vertex_pool;
    };

    if visible_dirty.is_empty() {
        frame.next.stats.dispatches = 0;
        frame.next.stats.passes = 0;
        frame.next.stats.vertices = 0;
        frame.next.stats.palette_bytes = 0;
        update_live_gpu_bytes(&mut frame.next);
        return Ok(Outputs::default());
    }

    crate::profile_scope!(crate::profiler::MODULE_CPU, "Skinning::UploadAndSchedule");
    let skin_key = shader_index.compute_key("skinning", &[])?;

    let mut total_matrices: u64 = 0;
    let mut total_vertices: u64 = 0;
    for job in &visible_dirty {
        total_matrices = total_matrices
            .checked_add(job.pose.0.len() as u64)
            .ok_or_else(|| Error("skin palette matrix count overflow".into()))?;
        total_vertices = total_vertices
            .checked_add(job.vertex_count)
            .ok_or_else(|| Error("skin vertex count overflow".into()))?;
    }
    let total_palette_bytes = total_matrices
        .checked_mul(PALETTE_MATRIX_BYTES)
        .ok_or_else(|| Error("skin palette byte size overflow".into()))?;
    let params_stride = u64::from(
        device
            .capabilities()
            .min_uniform_buffer_offset_alignment
            .max(16),
    );
    let total_params_bytes = (visible_dirty.len() as u64)
        .checked_mul(params_stride)
        .ok_or_else(|| Error("skin dispatch params byte size overflow".into()))?;

    let palette_cap_usize = usize::try_from(total_palette_bytes)
        .map_err(|_| Error("skin palette buffer exceeds addressable memory".into()))?;
    let params_len_usize = usize::try_from(total_params_bytes)
        .map_err(|_| Error("skin params buffer exceeds addressable memory".into()))?;
    let params_stride_usize = usize::try_from(params_stride)
        .map_err(|_| Error("skin params stride exceeds addressable memory".into()))?;

    let mut palette_bytes = Vec::with_capacity(palette_cap_usize);
    let mut params_bytes = vec![0u8; params_len_usize];
    let mut palette_cursor: u64 = 0;
    let mut job_offsets = Vec::with_capacity(visible_dirty.len());
    for (idx, job) in visible_dirty.iter().enumerate() {
        let palette_offset = u32::try_from(palette_cursor)
            .map_err(|_| Error("skin palette offset exceeds u32::MAX".into()))?;
        let vertex_count = u32::try_from(job.vertex_count)
            .map_err(|_| Error("skin vertex count exceeds u32::MAX".into()))?;
        for &matrix in job.pose.0.iter() {
            palette_bytes.extend_from_slice(&super::pbr::matrix_bytes(matrix));
        }
        let dispatch_params = SkinDispatchParamsGpu {
            params: [palette_offset, vertex_count, job.influence_stride, 0],
        };
        let byte_off = idx * params_stride_usize;
        let pod = dispatch_params.as_bytes();
        params_bytes[byte_off..byte_off + pod.len()].copy_from_slice(pod);
        job_offsets.push((idx as u64) * params_stride);
        palette_cursor += job.pose.0.len() as u64;
    }

    let (palette_buf, palette_cap) = ensure_shared_buffer(
        device,
        &mut frame.next.palette_buffer,
        "SkinningPalette",
        total_palette_bytes,
        Usage::STORAGE | Usage::COPY_DST,
    )?;
    device.upload_buffer(&palette_buf, 0, &palette_bytes)?;

    let (params_buf, params_cap) = ensure_shared_buffer(
        device,
        &mut frame.next.params_buffer,
        "SkinningParams",
        total_params_bytes,
        Usage::UNIFORM | Usage::COPY_DST,
    )?;
    device.upload_buffer(&params_buf, 0, &params_bytes)?;

    let mut scope = graph.scope("Skinning");
    let palette_handle = scope.import_buffer(
        "SkinPalette",
        palette_buf,
        palette_cap,
        State::SHADER_READ_CS,
        State::SHADER_READ_CS,
    );
    let params_handle = scope.import_buffer(
        "SkinParams",
        params_buf,
        params_cap,
        State::UNIFORM_BUFFER,
        State::UNIFORM_BUFFER,
    );

    let mut source_handles: HashMap<usize, RgHandle<BufferTag>> = HashMap::new();
    let mut unique_sources: Vec<RgHandle<BufferTag>> = Vec::new();
    let mut outputs = vec![None; job_count];
    struct PreparedDispatch {
        vertices: RgHandle<BufferTag>,
        influences: RgHandle<BufferTag>,
        deformed: RgHandle<BufferTag>,
        params_offset: u64,
        groups: u32,
    }
    let mut prepared = Vec::with_capacity(visible_dirty.len());
    for (job, params_offset) in visible_dirty.into_iter().zip(job_offsets) {
        frame.next.outputs[job.slot].deformed_pose = Some(job.pose);
        let vkey = job.vertices.0.resource_key();
        let vertices = *source_handles.entry(vkey).or_insert_with(|| {
            let handle = scope.import_buffer(
                format!("SkinVertices_{}", job.slot),
                job.vertices.0,
                job.vertices.1,
                State::SHADER_READ_CS,
                State::SHADER_READ_CS,
            );
            unique_sources.push(handle);
            handle
        });
        let ikey = job.influences.0.resource_key();
        let influences = *source_handles.entry(ikey).or_insert_with(|| {
            let handle = scope.import_buffer(
                format!("SkinInfluences_{}", job.slot),
                job.influences.0,
                job.influences.1,
                State::SHADER_READ_CS,
                State::SHADER_READ_CS,
            );
            unique_sources.push(handle);
            handle
        });
        let deformed = scope.import_buffer(
            format!("SkinDeformed_{}", job.slot),
            job.deformed,
            job.vertex_bytes,
            State::VERTEX_BUFFER,
            State::VERTEX_BUFFER,
        );
        outputs[job.slot] = Some(deformed);
        let groups = u32::try_from(job.vertex_count.div_ceil(64))
            .map_err(|_| Error("skin workgroup count exceeds u32::MAX".into()))?;
        prepared.push(PreparedDispatch {
            vertices,
            influences,
            deformed,
            params_offset,
            groups,
        });
    }

    frame.next.stats.dispatches = prepared.len();
    frame.next.stats.passes = 1;
    frame.next.stats.vertices = total_vertices;
    frame.next.stats.palette_bytes = total_palette_bytes;
    update_live_gpu_bytes(&mut frame.next);

    let mut pass = scope.add_compute_pass("Skinning");
    let palette_read = pass.read_buffer(palette_handle, State::SHADER_READ_CS);
    let params_read = pass.read_buffer(params_handle, State::UNIFORM_BUFFER);
    let mut read_tokens = HashMap::with_capacity(unique_sources.len());
    for handle in unique_sources {
        read_tokens.insert(handle, pass.read_buffer(handle, State::SHADER_READ_CS));
    }
    struct ExecDispatch {
        vertices: super::graph::RgRead<BufferTag>,
        influences: super::graph::RgRead<BufferTag>,
        deformed: super::graph::RgWrite<BufferTag>,
        params_offset: u64,
        groups: u32,
    }
    let mut exec_jobs = Vec::with_capacity(prepared.len());
    for job in prepared {
        let vertices = read_tokens[&job.vertices];
        let influences = read_tokens[&job.influences];
        let deformed = pass.write_buffer(job.deformed, State::STORAGE_WRITE_CS);
        exec_jobs.push(ExecDispatch {
            vertices,
            influences,
            deformed,
            params_offset: job.params_offset,
            groups: job.groups,
        });
    }

    pass.execute(move |ctx| {
        let mut bind_groups = Vec::with_capacity(exec_jobs.len());
        for job in &exec_jobs {
            let bindings = ctx.build_named_bind_group(
                |env| {
                    let (_, layout, reflection) = env.pipelines.compute_entry(&skin_key)?;
                    Ok((layout, reflection))
                },
                |res, _env, binder| {
                    let vertices = res.buffer_read(job.vertices)?;
                    let influences = res.buffer_read(job.influences)?;
                    let palette = res.buffer_read(palette_read)?;
                    let deformed = res.buffer_write(job.deformed)?;
                    let params_base = res.buffer_read(params_read)?;
                    let params_slice = RgBufferSlice {
                        buffer: params_base.buffer.clone(),
                        offset: params_base.offset + job.params_offset,
                        size: params_stride,
                    };
                    binder.bind_buffer_slice("vertices", vertices);
                    binder.bind_buffer_slice("influences", influences);
                    binder.bind_buffer_slice("palette", palette);
                    binder.bind_buffer_slice("deformed", deformed);
                    binder.bind_buffer_slice("params", &params_slice);
                    Ok(())
                },
            )?;
            bind_groups.push(bindings);
        }
        let (cs, env) = ctx.split_compute_and_env()?;
        let (pipeline, _, _) = env.pipelines.compute_entry(&skin_key)?;
        cs.set_pipeline(pipeline);
        for (bindings, job) in bind_groups.iter().zip(&exec_jobs) {
            if job.groups > 0 {
                cs.set_bind_group(0, bindings);
                cs.dispatch([job.groups, 1, 1]);
            }
        }
        Ok(())
    });

    Ok(Outputs { handles: outputs })
}

impl Outputs {
    pub(crate) fn bind_view<E>(&self, graph: &mut RenderGraph<'_, E>, slots: &[usize]) {
        let handles: Vec<_> = slots
            .iter()
            .filter_map(|&slot| self.handles.get(slot).copied().flatten())
            .collect();
        if !handles.is_empty() {
            graph.blackboard_mut().insert(ViewOutputs(handles));
        }
    }
}

pub(crate) fn read_vertices<E>(pass: &mut PassBuilder<'_, '_, E>) {
    if let Some(outputs) = pass.blackboard().get::<ViewOutputs>() {
        for handle in outputs.0.clone() {
            pass.read_buffer(handle, State::VERTEX_BUFFER);
        }
    }
}
