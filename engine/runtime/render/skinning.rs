mod bounds;
pub mod dqs;
pub(crate) use bounds::SkinBounds;
pub use dqs::{DualQuat, SkinMode};

use super::{
    Frame,
    features::PipelineExecEnv,
    graph::{
        BufferTag, GpuUniform, PassBuilder, RenderGraph, ResourceStateFlags as State,
        RgBufferSlice, RgHandle, RgPassParams, SystemShaderContract,
    },
    pbr::PbrDrawItem,
    resource::{GpuMesh, GpuMorphData, SharedGpuMesh},
    scene_draw::{CullViewKind, ViewCull},
    shader::ShaderIndex,
};
use crate::{
    animation::MorphWeights,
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
const PALETTE_DQS_BYTES: u64 = 32;
const FLAG_DQS: u32 = 1;
const FLAG_MORPH: u32 = 2;

/// Component on a skinned mesh instance. The source vertices are immutable.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct SkinPose(pub Arc<[Mat4]>);

/// Per-dispatch deformation parameters bound at `@group(0) @binding(4)` (32 bytes):
/// - `core = [palette_offset_vec4f, vertex_count, influence_stride, flags]`
///   (`flags`: bit 0 = DQS, bit 1 = Morph active; `influence_stride = 0` for morph-only).
/// - `morph = [morph_weight_offset_f32, morph_target_count, 0, 0]`.
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
struct SkinDispatchParamsGpu {
    core: [u32; 4],
    morph: [u32; 4],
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
    #[rg(storage_read, name = "morph_offsets")]
    morph_offsets: RgHandle<BufferTag>,
    #[rg(storage_read, name = "morph_deltas")]
    morph_deltas: RgHandle<BufferTag>,
    #[rg(storage_read, name = "morph_weights")]
    morph_weights: RgHandle<BufferTag>,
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
    /// Pose, skin mode, and morph weights baked into `current`, populated only once
    /// deformed on GPU (or preserved stationary).
    deformed_state: Option<(Option<SkinPose>, SkinMode, Option<MorphWeights>)>,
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
    morph_weights_buffer: Option<(gfx::Buffer, u64)>,
    dummy_storage: Option<(gfx::Buffer, u64)>,
    pub(crate) stats: SkinningStats,
}

type PriorDeformState = (
    Option<SkinPose>,
    SkinMode,
    Option<MorphWeights>,
    Option<LocalBounds>,
);

struct Dispatch {
    slot: usize,
    pose: Option<SkinPose>,
    skin_mode: SkinMode,
    morph: Option<MorphWeights>,
    morph_gpu: Option<GpuMorphData>,
    vertices: (gfx::Buffer, u64),
    influences: Option<(gfx::Buffer, u64)>,
    deformed: gfx::Buffer,
    vertex_bytes: u64,
    vertex_count: u64,
    influence_stride: u32,
    palette_bytes: u64,
    needs_dispatch: bool,
    visible: bool,
    /// Preserves the swapped-out valid `Deformation` state so culled jobs un-swap cleanly
    /// without marking an un-dispatched `spare` buffer as deformed.
    prior_state: Option<PriorDeformState>,
}

/// Owned by FrameQueue. Dropping a prewarm, failed acquire, graph or submit
/// leaves every committed history entry (including missing views) intact.
#[derive(Default)]
pub(crate) struct SkinFrame {
    next: SkinCache,
    jobs: Vec<Dispatch>,
    shared: HashMap<(usize, usize, SkinMode, usize), usize>,
    claimed: HashSet<usize>,
    reserved: HashSet<usize>,
    shared_old_slots: HashMap<(AssetUid, usize, SkinMode, usize), usize>,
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
fn pose_opt_unchanged(committed: Option<&SkinPose>, current: Option<&SkinPose>) -> bool {
    match (committed, current) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(&a.0, &b.0) || a.0.as_ref() == b.0.as_ref(),
        _ => false,
    }
}

#[inline]
fn morph_opt_unchanged(committed: Option<&MorphWeights>, current: Option<&MorphWeights>) -> bool {
    match (committed, current) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(&a.0, &b.0) || a.0.as_ref() == b.0.as_ref(),
        _ => false,
    }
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
    pose: Option<&SkinPose>,
    skin_mode: SkinMode,
    morph: Option<&MorphWeights>,
) -> bool {
    let count = pose.map_or(0, |p| p.0.len());
    matches_mesh(output, source, version, vertex_bytes, count)
        && output.deformed_state.as_ref().is_some_and(|(p, mode, m)| {
            *mode == skin_mode
                && pose_opt_unchanged(p.as_ref(), pose)
                && morph_opt_unchanged(m.as_ref(), morph)
        })
}

fn morph_only_local_bounds(
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
    envelopes: &[[f32; 3]],
    weights: &[f32],
) -> Option<LocalBounds> {
    let mut pad = Vec3::ZERO;
    for (&env, &w) in envelopes.iter().zip(weights.iter()) {
        if !w.is_finite() {
            return None;
        }
        if w != 0.0 {
            pad += Vec3::from_array(env).abs() * w.abs();
        }
    }
    if !pad.is_finite() {
        return None;
    }
    let min = Vec3::from_array(aabb_min) - pad;
    let max = Vec3::from_array(aabb_max) + pad;
    (min.is_finite() && max.is_finite()).then(|| (min.to_array(), max.to_array()))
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
                if obj.skin.is_none() && obj.morph.is_none() {
                    continue;
                }
                let Some(h) = committed.history.get(&(pass.view_key, obj.object_key)) else {
                    continue;
                };
                let count = obj.skin.as_ref().map_or(0, |p| p.0.len());
                let pose_ptr = obj.skin.as_ref().map_or(0, |p| p.0.as_ptr() as usize);
                let morph_ptr = obj.morph.as_ref().map_or(0, |m| m.0.as_ptr() as usize);
                let output = &committed.outputs[h.slot];
                if output.source == obj.mesh.uid && output.count == count {
                    self.reserved.insert(h.slot);
                    self.shared_old_slots
                        .entry((obj.mesh.uid, pose_ptr, obj.skin_mode, morph_ptr))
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        device: &dyn gpu::Device,
        committed: &SkinCache,
        view_key: u64,
        obj: &PbrDrawItem,
        mesh: &GpuMesh,
        pose: Option<&SkinPose>,
        morph: Option<&MorphWeights>,
    ) -> Result<PreparedSkin> {
        if !self.inherited_buffers {
            self.next.palette_buffer = committed.palette_buffer.clone();
            self.next.params_buffer = committed.params_buffer.clone();
            self.next.morph_weights_buffer = committed.morph_weights_buffer.clone();
            self.next.dummy_storage = committed.dummy_storage.clone();
            self.inherited_buffers = true;
        }
        let count = pose.map_or(0, |p| p.0.len());
        let skin_mode = if pose.is_some() {
            obj.skin_mode
        } else {
            SkinMode::Linear
        };
        let key = (view_key, obj.object_key);
        let old = committed.history.get(&key).filter(|h| {
            matches_mesh(
                &committed.outputs[h.slot],
                obj.mesh.uid,
                mesh.version,
                mesh.vertex_bytes,
                count,
            )
        });
        // The jobs hold both allocations alive until all views are collected.
        // World-space model transforms are applied later, outside the compute pass.
        let pose_ptr = pose.map_or(0, |p| p.0.as_ptr() as usize);
        let morph_ptr = morph.map_or(0, |m| m.0.as_ptr() as usize);
        let identity = (mesh.vertex_buffer.resource_key(), pose_ptr, skin_mode, morph_ptr);
        let slot = if let Some(&slot) = self.shared.get(&identity) {
            slot
        } else {
            let preferred_slot = old.map(|h| h.slot).or_else(|| {
                self.shared_old_slots
                    .get(&(obj.mesh.uid, pose_ptr, skin_mode, morph_ptr))
                    .copied()
                    .filter(|&s| {
                        matches_mesh(
                            &committed.outputs[s],
                            obj.mesh.uid,
                            mesh.version,
                            mesh.vertex_bytes,
                            count,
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
                        skin_mode,
                        morph,
                    )
                })
                .filter(|&s| self.claimed.insert(s))
                .map(|s| &committed.outputs[s]);
            let slot = if let Some(prev) = stationary {
                self.add_stationary_job(obj.mesh.uid, mesh, pose, skin_mode, morph, prev)?
            } else {
                // If the cameras diverge after sharing a pose, only the first new
                // job may reuse its spare. Both still read the same old current.
                let reuse = self.claim_spare(committed, preferred_slot, mesh.vertex_bytes);
                self.add_dirty_job(device, obj.mesh.uid, mesh, pose, skin_mode, morph, reuse)?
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
        pose: Option<&SkinPose>,
        skin_mode: SkinMode,
        morph: Option<&MorphWeights>,
        prev: &Deformation,
    ) -> Result<usize> {
        let count = pose.map_or(0, |p| p.0.len());
        let influences = if let Some(p) = pose {
            let (weights, limit, weight_bytes) = mesh
                .weights
                .as_ref()
                .ok_or_else(|| Error("missing skin weights".into()))?;
            let fast_same = prev
                .deformed_state
                .as_ref()
                .and_then(|(prev_pose, _, _)| prev_pose.as_ref())
                .is_some_and(|prev_p| Arc::ptr_eq(&prev_p.0, &p.0));
            ensure(
                count > *limit && (fast_same || p.0.iter().all(|m| m.is_finite())),
                "invalid skin palette",
            )?;
            Some((weights.clone(), *weight_bytes))
        } else {
            None
        };
        let vertex_count = mesh.vertex_bytes / MeshVertex::STRIDE as u64;
        let slot = self.jobs.len();
        let bounds = prev.bounds;
        let committed_state = prev
            .deformed_state
            .clone()
            .unwrap_or_else(|| (pose.cloned(), skin_mode, morph.cloned()));
        let palette_unit = if skin_mode == SkinMode::DualQuaternion {
            PALETTE_DQS_BYTES
        } else {
            PALETTE_MATRIX_BYTES
        };
        self.jobs.push(Dispatch {
            slot,
            pose: committed_state.0.clone(),
            skin_mode: committed_state.1,
            morph: committed_state.2.clone(),
            morph_gpu: mesh.morph.clone(),
            vertices: (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
            influences,
            deformed: prev.current.clone(),
            vertex_bytes: mesh.vertex_bytes,
            vertex_count,
            influence_stride: 0,
            palette_bytes: count as u64 * palette_unit,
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
            deformed_state: Some(committed_state),
            bounds,
        });
        self.next.stats.gpu_bytes += 2 * mesh.vertex_bytes;
        self.next.stats.dynamic_bounds += usize::from(bounds.is_some());
        Ok(slot)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_dirty_job(
        &mut self,
        device: &dyn gpu::Device,
        source: AssetUid,
        mesh: &GpuMesh,
        pose: Option<&SkinPose>,
        skin_mode: SkinMode,
        morph: Option<&MorphWeights>,
        reuse: Option<&Deformation>,
    ) -> Result<usize> {
        let vertex_count = mesh.vertex_bytes / MeshVertex::STRIDE as u64;
        ensure(
            u32::try_from(vertex_count).is_ok(),
            "skin vertex count exceeds u32::MAX",
        )?;
        let count = pose.map_or(0, |p| p.0.len());
        let (influences, influence_stride, palette_bytes) = if let Some(p) = pose {
            let (weights, limit, weight_bytes) = mesh
                .weights
                .as_ref()
                .ok_or_else(|| Error("missing skin weights".into()))?;
            ensure(
                count > *limit && p.0.iter().all(|m| m.is_finite()),
                "invalid skin palette",
            )?;
            let stride = (*weight_bytes / INFLUENCE_BYTES)
                .checked_div(vertex_count)
                .unwrap_or(0);
            let stride = u32::try_from(stride)
                .map_err(|_| Error("skin influence stride exceeds u32::MAX".into()))?;
            let unit = if skin_mode == SkinMode::DualQuaternion && dqs::can_use_dqs(&p.0) {
                PALETTE_DQS_BYTES
            } else {
                PALETTE_MATRIX_BYTES
            };
            let pbytes = (count as u64)
                .checked_mul(unit)
                .ok_or_else(|| Error("skin palette byte size overflow".into()))?;
            (Some((weights.clone(), *weight_bytes)), stride, pbytes)
        } else {
            (None, 0, 0)
        };
        let (current, spare, prior_state) = if let Some(prev) = reuse {
            let prior = if matches_mesh(prev, source, mesh.version, mesh.vertex_bytes, count) {
                prev.deformed_state
                    .as_ref()
                    .map(|(p, mode, m)| (p.clone(), *mode, m.clone(), prev.bounds))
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
        let morph_slice = morph.map(MorphWeights::as_slice);
        let bounds = if let Some(p) = pose {
            mesh.skin_bounds
                .as_ref()
                .and_then(|b| b.posed_with_morphs(p, morph_slice))
        } else if let (Some(m_gpu), Some(w)) = (mesh.morph.as_ref(), morph_slice) {
            morph_only_local_bounds(mesh.aabb_min, mesh.aabb_max, &m_gpu.envelopes, w)
        } else {
            Some((mesh.aabb_min, mesh.aabb_max))
        };
        let slot = self.jobs.len();
        self.jobs.push(Dispatch {
            slot,
            pose: pose.cloned(),
            skin_mode,
            morph: morph.cloned(),
            morph_gpu: mesh.morph.clone(),
            vertices: (mesh.vertex_buffer.clone(), mesh.vertex_bytes),
            influences,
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
            deformed_state: None,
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
            if (obj.skin.is_some() || obj.morph.is_some())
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

    /// Marks every skinned or morphed actor visible in ANY primary, dirty shadow, or planar capture
    /// frustum for GPU deformation, while tracking `primary_visible` & velocity history strictly on
    /// the primary view. Returns deduplicated job slots consumed by this view.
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
                if (obj.skin.is_some() || obj.morph.is_some())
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
            if let Some((prior_pose, prior_mode, prior_morph, prior_bounds)) = job.prior_state {
                std::mem::swap(&mut out.current, &mut out.spare);
                out.deformed_state = Some((prior_pose, prior_mode, prior_morph));
                out.bounds = prior_bounds;
            } else {
                out.deformed_state = None;
            }
        }
    }

    let update_live_gpu_bytes = |next: &mut SkinCache| {
        let palette_cap = next.palette_buffer.as_ref().map_or(0, |(_, cap)| *cap);
        let morph_cap = next
            .morph_weights_buffer
            .as_ref()
            .map_or(0, |(_, cap)| *cap);
        let vertex_pool: u64 = next.outputs.iter().map(|o| 2 * o.vertex_bytes).sum();
        next.stats.gpu_bytes = palette_cap + morph_cap + vertex_pool;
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

    let mut total_vertices: u64 = 0;
    for job in &visible_dirty {
        total_vertices = total_vertices
            .checked_add(job.vertex_count)
            .ok_or_else(|| Error("skin vertex count overflow".into()))?;
    }
    let params_stride = u64::from(
        device
            .capabilities()
            .min_uniform_buffer_offset_alignment
            .max(32),
    );
    let total_params_bytes = (visible_dirty.len() as u64)
        .checked_mul(params_stride)
        .ok_or_else(|| Error("skin dispatch params byte size overflow".into()))?;
    let params_len_usize = usize::try_from(total_params_bytes)
        .map_err(|_| Error("skin params buffer exceeds addressable memory".into()))?;
    let params_stride_usize = usize::try_from(params_stride)
        .map_err(|_| Error("skin params stride exceeds addressable memory".into()))?;

    let mut palette_bytes: Vec<u8> = Vec::new();
    let mut morph_weights_bytes: Vec<u8> = Vec::new();
    let mut params_bytes = vec![0u8; params_len_usize];
    let mut palette_vec4_cursor: u64 = 0;
    let mut morph_weight_cursor: u64 = 0;
    let mut job_offsets = Vec::with_capacity(visible_dirty.len());
    for (idx, job) in visible_dirty.iter().enumerate() {
        let palette_offset = u32::try_from(palette_vec4_cursor)
            .map_err(|_| Error("skin palette offset exceeds u32::MAX".into()))?;
        let vertex_count = u32::try_from(job.vertex_count)
            .map_err(|_| Error("skin vertex count exceeds u32::MAX".into()))?;
        let mut flags = 0u32;
        if let Some(pose) = &job.pose {
            let dqs_packed = (job.skin_mode == SkinMode::DualQuaternion)
                .then(|| dqs::pack_dqs_palette(&pose.0))
                .flatten();
            if let Some(dqs) = dqs_packed {
                flags |= FLAG_DQS;
                palette_bytes.reserve(dqs.len() * PALETTE_DQS_BYTES as usize);
                for dq in dqs {
                    palette_bytes.extend_from_slice(&dq.to_bytes());
                }
                palette_vec4_cursor += (pose.0.len() as u64) * 2;
            } else {
                palette_bytes.reserve(pose.0.len() * PALETTE_MATRIX_BYTES as usize);
                for &matrix in pose.0.iter() {
                    palette_bytes.extend_from_slice(&super::pbr::matrix_bytes(matrix));
                }
                palette_vec4_cursor += (pose.0.len() as u64) * 4;
            }
        }
        let (morph_weight_offset, morph_target_count) =
            if let (Some(morph_gpu), Some(weights)) = (&job.morph_gpu, &job.morph)
                && morph_gpu.target_count > 0
                && weights.has_nonzero()
            {
                let count = (morph_gpu.target_count as usize).min(weights.as_slice().len());
                let offset = u32::try_from(morph_weight_cursor)
                    .map_err(|_| Error("morph weight offset exceeds u32::MAX".into()))?;
                flags |= FLAG_MORPH;
                morph_weights_bytes.reserve(count * 4);
                for &w in &weights.as_slice()[..count] {
                    morph_weights_bytes.extend_from_slice(&w.to_le_bytes());
                }
                morph_weight_cursor += count as u64;
                (offset, count as u32)
            } else {
                (0u32, 0u32)
            };
        let dispatch_params = SkinDispatchParamsGpu {
            core: [palette_offset, vertex_count, job.influence_stride, flags],
            morph: [morph_weight_offset, morph_target_count, 0, 0],
        };
        let byte_off = idx * params_stride_usize;
        let pod = dispatch_params.as_bytes();
        params_bytes[byte_off..byte_off + pod.len()].copy_from_slice(pod);
        job_offsets.push((idx as u64) * params_stride);
    }

    let total_palette_bytes = palette_bytes.len() as u64;
    let (dummy_buf, dummy_cap) = if let Some(d) = &frame.next.dummy_storage {
        d.clone()
    } else {
        let buf = device.labeled_buffer("SkinningDummy", 64, Usage::STORAGE | Usage::COPY_DST)?;
        device.upload_buffer(&buf, 0, &[0u8; 64])?;
        frame.next.dummy_storage = Some((buf.clone(), 64));
        (buf, 64)
    };

    let (palette_buf, palette_cap) = if total_palette_bytes > 0 {
        let (buf, cap) = ensure_shared_buffer(
            device,
            &mut frame.next.palette_buffer,
            "SkinningPalette",
            total_palette_bytes,
            Usage::STORAGE | Usage::COPY_DST,
        )?;
        device.upload_buffer(&buf, 0, &palette_bytes)?;
        (buf, cap)
    } else {
        (dummy_buf.clone(), dummy_cap)
    };

    let (morph_weights_buf, morph_weights_cap) = if !morph_weights_bytes.is_empty() {
        let (buf, cap) = ensure_shared_buffer(
            device,
            &mut frame.next.morph_weights_buffer,
            "SkinningMorphWeights",
            morph_weights_bytes.len() as u64,
            Usage::STORAGE | Usage::COPY_DST,
        )?;
        device.upload_buffer(&buf, 0, &morph_weights_bytes)?;
        (buf, cap)
    } else {
        (dummy_buf.clone(), dummy_cap)
    };

    let (params_buf, params_cap) = ensure_shared_buffer(
        device,
        &mut frame.next.params_buffer,
        "SkinningParams",
        total_params_bytes,
        Usage::UNIFORM | Usage::COPY_DST,
    )?;
    device.upload_buffer(&params_buf, 0, &params_bytes)?;

    let mut scope = graph.scope("Skinning");
    let mut source_handles: HashMap<usize, RgHandle<BufferTag>> = HashMap::new();
    let mut unique_sources: Vec<RgHandle<BufferTag>> = Vec::new();
    macro_rules! import_ro {
        ($label:expr, $buf:expr, $size:expr) => {{
            let buf = $buf;
            let key = buf.resource_key();
            *source_handles.entry(key).or_insert_with(|| {
                let handle = scope.import_buffer(
                    $label,
                    buf,
                    $size,
                    State::SHADER_READ_CS,
                    State::SHADER_READ_CS,
                );
                unique_sources.push(handle);
                handle
            })
        }};
    }
    let palette_handle = import_ro!("SkinPalette", palette_buf, palette_cap);
    let morph_weights_handle = import_ro!(
        "SkinMorphWeights",
        morph_weights_buf,
        morph_weights_cap
    );
    let params_handle = scope.import_buffer(
        "SkinParams",
        params_buf,
        params_cap,
        State::UNIFORM_BUFFER,
        State::UNIFORM_BUFFER,
    );

    let mut outputs = vec![None; job_count];
    struct PreparedDispatch {
        vertices: RgHandle<BufferTag>,
        influences: RgHandle<BufferTag>,
        morph_offsets: RgHandle<BufferTag>,
        morph_deltas: RgHandle<BufferTag>,
        deformed: RgHandle<BufferTag>,
        params_offset: u64,
        groups: u32,
    }
    let mut prepared = Vec::with_capacity(visible_dirty.len());
    for (job, params_offset) in visible_dirty.into_iter().zip(job_offsets) {
        frame.next.outputs[job.slot].deformed_state = Some((job.pose, job.skin_mode, job.morph));
        let vertices = import_ro!(
            format!("SkinVertices_{}", job.slot),
            job.vertices.0,
            job.vertices.1
        );
        let (inf_buf, inf_bytes) = job
            .influences
            .unwrap_or_else(|| (dummy_buf.clone(), dummy_cap));
        let influences = import_ro!(format!("SkinInfluences_{}", job.slot), inf_buf, inf_bytes);
        let (mo_buf, mo_bytes, md_buf, md_bytes) = match job.morph_gpu {
            Some(m) => (m.offsets, m.offsets_bytes, m.deltas, m.deltas_bytes),
            None => (dummy_buf.clone(), dummy_cap, dummy_buf.clone(), dummy_cap),
        };
        let morph_offsets = import_ro!(
            format!("SkinMorphOffsets_{}", job.slot),
            mo_buf,
            mo_bytes
        );
        let morph_deltas = import_ro!(
            format!("SkinMorphDeltas_{}", job.slot),
            md_buf,
            md_bytes
        );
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
            morph_offsets,
            morph_deltas,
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
    let params_read = pass.read_buffer(params_handle, State::UNIFORM_BUFFER);
    let mut read_tokens = HashMap::with_capacity(unique_sources.len());
    for handle in unique_sources {
        read_tokens.insert(handle, pass.read_buffer(handle, State::SHADER_READ_CS));
    }
    let palette_read = read_tokens[&palette_handle];
    let morph_weights_read = read_tokens[&morph_weights_handle];
    struct ExecDispatch {
        vertices: super::graph::RgRead<BufferTag>,
        influences: super::graph::RgRead<BufferTag>,
        morph_offsets: super::graph::RgRead<BufferTag>,
        morph_deltas: super::graph::RgRead<BufferTag>,
        deformed: super::graph::RgWrite<BufferTag>,
        params_offset: u64,
        groups: u32,
    }
    let mut exec_jobs = Vec::with_capacity(prepared.len());
    for job in prepared {
        let vertices = read_tokens[&job.vertices];
        let influences = read_tokens[&job.influences];
        let morph_offsets = read_tokens[&job.morph_offsets];
        let morph_deltas = read_tokens[&job.morph_deltas];
        let deformed = pass.write_buffer(job.deformed, State::STORAGE_WRITE_CS);
        exec_jobs.push(ExecDispatch {
            vertices,
            influences,
            morph_offsets,
            morph_deltas,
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
                    let morph_offsets = res.buffer_read(job.morph_offsets)?;
                    let morph_deltas = res.buffer_read(job.morph_deltas)?;
                    let morph_weights = res.buffer_read(morph_weights_read)?;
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
                    binder.bind_buffer_slice("morph_offsets", morph_offsets);
                    binder.bind_buffer_slice("morph_deltas", morph_deltas);
                    binder.bind_buffer_slice("morph_weights", morph_weights);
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
