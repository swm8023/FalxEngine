//! One selection per (view family, generation-bearing object, model revision).
//! Only a successfully submitted frame publishes its history.
use super::{
    SubmissionMode,
    lod::{HIDDEN, Payload},
};
use crate::{
    fileloader::{cooked::AlphaMode, uid::builtin_uids},
    foundation::{Result, ensure, math::Vec3},
    render::{
        Frame,
        graph::{BufferTag, RgHandle, RgPassParams, SystemShaderContract},
        pbr::{PbrDrawItem, PbrPass},
        resource::GpuResourceCache,
        scene_draw::ParallelRunner,
        shader::{PbrShaders, PipelineCache, ShaderIndex},
    },
    rhi::{gfx, gpu},
};
use std::{collections::HashMap, sync::Arc};

#[derive(RgPassParams)]
struct SelectLodParams {
    #[rg(storage_read, name = "payloads")]
    payloads: RgHandle<BufferTag>,
    #[rg(storage_read, name = "history")]
    history: RgHandle<BufferTag>,
    #[rg(storage_write, name = "actual")]
    actual: RgHandle<BufferTag>,
    #[rg(storage_read, name = "direct_centers")]
    direct_centers: RgHandle<BufferTag>,
}

pub(crate) const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "select_lod",
        collect_bindings: SelectLodParams::collect_schema,
        keywords: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Identity {
    pub view: u64,
    pub object: u64,
    pub model: u64,
    pub revision: u64,
}

#[derive(Clone)]
struct ViewTemplate {
    view: u64,
    original: Arc<[PbrDrawItem]>,
    spare: Option<(Arc<[PbrDrawItem]>, Arc<[usize]>)>,
    delta: Arc<[usize]>,
    offsets: Arc<[usize]>,
    resolved: Arc<[PbrDrawItem]>,
    ranges: Option<Arc<super::ranges::Ranges>>,
    versions: crate::scene::assets::BindingCursor,
}

fn versions(pass: &PbrPass) -> crate::scene::assets::BindingCursor {
    let mut v = crate::scene::assets::BindingCursor::default();
    pass.assets.binding_changes(&mut v, |_, _| {});
    v
}

#[derive(Clone)]
struct Page {
    view: usize,
    start: u32,
    count: u32,
    direct: Arc<[usize]>,
    centers: gfx::Buffer,
    buffer: gfx::Buffer,
}

#[derive(Default)]
pub(crate) struct Selection {
    pub keys: Arc<Vec<Identity>>,
    pub shadow_views: Vec<u64>,
    indices: Arc<HashMap<Identity, u32>>,
    pub gpu: Option<gfx::Buffer>,
    pub cpu: Vec<u32>,
    pub uploaded: u64,
    pub compatibility: HashMap<Identity, Option<u8>>,
    // Only populated when a previously GPU-owned ID moves to a direct
    // capture or becomes incompatible. The source is this exact submission.
    pending: Option<(Vec<Identity>, gpu::PendingRead)>,
    transferred: HashMap<Identity, u32>,
    views: Vec<ViewTemplate>,
    pages: Vec<Page>,
    signature: Option<[u8; 32]>,
}

struct Row {
    view: usize,
    direct: Option<usize>,
    payload: Arc<Payload>,
    center: Vec3,
    eye: Vec3,
    source_scale: f32,
    prev_index: u32,
    seed: u32,
}

/// Captures use ordered direct lists and cannot consume the primary view's
/// per-tier GPU predicate. Resolve a single LOD before any view sees an item,
/// including lenses introduced by a newly resident material override.
fn needs_direct_captures(pass: &PbrPass, index: &mut ShaderIndex) -> bool {
    if pass.objects.iter().any(|o| o.reflection_plane.is_some()) {
        return true;
    }
    if !pass.objects.iter().any(|o| o.source.payload.is_some()) {
        return false;
    }
    let mut checked = std::collections::HashSet::new();
    let mut lens = |material: Option<crate::fileloader::uid::AssetUid>| {
        let id = material.unwrap_or_else(builtin_uids::default_material);
        checked.insert(id)
            && GpuResourceCache::resolve_material_asset(&pass.assets, id).is_ok_and(
                |(_, _, mat)| {
                    let variants = index.material_variants(&mat);
                    mat.has_active_transmission(&variants.capabilities)
                        && mat.optical_lens(&variants.capabilities).is_some()
                },
            )
    };
    pass.objects.iter().any(|o| {
        if let Some(p) = &o.source.payload {
            return p.tiers.iter().filter(|tier| tier.ready).any(|tier| {
                pass.assets
                    .get_mesh_by_uid(tier.geometry)
                    .is_some_and(|(_, mesh)| {
                        mesh.submeshes.iter().enumerate().any(|(i, sub)| {
                            lens(
                                tier.materials
                                    .get(i)
                                    .copied()
                                    .flatten()
                                    .or(sub.default_material),
                            )
                        })
                    })
            });
        }
        pass.assets.get_mesh(o.mesh).is_some_and(|(_, mesh)| {
            mesh.submeshes.iter().enumerate().any(|(i, sub)| {
                lens(
                    o.materials
                        .get(i)
                        .and_then(|m| m.map(|h| h.uid))
                        .or(sub.default_material),
                )
            })
        })
    })
}

fn supported(o: &PbrDrawItem, pass: &PbrPass, index: &mut ShaderIndex, payload: &Payload) -> bool {
    if o.skin.is_some() || o.morph.is_some() || o.reflection_plane.is_some() {
        return false;
    }
    payload.tiers.iter().filter(|t| t.ready).all(|tier| {
        let Some((_, geometry)) = pass.assets.get_mesh_by_uid(tier.geometry) else {
            return false;
        };
        geometry
            .binding
            .as_ref()
            .is_none_or(|b| b.weights.is_empty())
            && geometry.morph_targets.is_none()
            && geometry.submeshes.iter().enumerate().all(|(i, sub)| {
                let id = tier
                    .materials
                    .get(i)
                    .copied()
                    .flatten()
                    .or(sub.default_material)
                    .unwrap_or_else(builtin_uids::default_material);
                let Ok((resolved, _, mat)) =
                    GpuResourceCache::resolve_material_asset(&pass.assets, id)
                else {
                    return false;
                };
                let variants = index.material_variants(&mat);
                resolved == id
                    && matches!(mat.alpha_mode(), AlphaMode::Opaque | AlphaMode::Mask)
                    && mat.render_state.depth_write
                    && matches!(
                        mat.render_state.depth_test,
                        crate::fileloader::material_v2::DepthCompareOp::Less
                            | crate::fileloader::material_v2::DepthCompareOp::LessEqual
                    )
                    && !mat.has_active_transmission(&variants.capabilities)
                    && !variants.capabilities.has_wpo
                    && index.extra_pass_count(mat.shader_uid) == 0
            })
    })
}

impl ViewTemplate {
    fn update_poses(&mut self, pass: &PbrPass, moved: &[usize]) {
        self.original = pass.objects.clone();
        self.delta = Arc::default();
        if self.offsets.is_empty() {
            self.delta = Arc::from(moved);
            self.resolved = pass.objects.clone();
            self.ranges = pass.ranges.clone();
            return;
        }
        if moved.is_empty() {
            return;
        }
        // Direct objects have no static range bounds to invalidate. Keep
        // the tier handles, per-view slots, palette and section membership.
        self.delta = moved
            .iter()
            .flat_map(|&i| self.offsets[i]..self.offsets[i + 1])
            .collect::<Vec<_>>()
            .into();
        // Recycle only an unreferenced CPU snapshot. Apply the union with its
        // previous changes so the published snapshot is never patched in place.
        let mut indices = moved.to_vec();
        let mut next = if let Some((mut spare, old)) = self.spare.take()
            && Arc::get_mut(&mut spare).is_some()
        {
            indices.extend_from_slice(&old);
            indices.sort_unstable();
            indices.dedup();
            spare
        } else {
            self.resolved.iter().cloned().collect::<Vec<_>>().into()
        };
        let draws = Arc::get_mut(&mut next).unwrap();
        for i in indices {
            let current = &pass.objects[i];
            for draw in &mut draws[self.offsets[i]..self.offsets[i + 1]] {
                if current.source.payload.is_none() {
                    *draw = current.clone();
                    continue;
                }
                draw.source.center = current.source.center;
                draw.model = current.model;
                draw.normal_to_world = current.normal_to_world;
                draw.bounds_valid = false;
                if let Some((_, mesh)) = pass.assets.get_mesh(draw.mesh) {
                    let (center, extent) =
                        crate::render::view::world_bounds(draw.model, mesh.aabb_min, mesh.aabb_max);
                    draw.world_center = center.to_array();
                    draw.world_extent = extent.to_array();
                    draw.bounds_valid = true;
                }
            }
        }
        self.spare = Some((
            std::mem::replace(&mut self.resolved, next),
            Arc::from(moved),
        ));
    }
}

fn direct_centers(
    device: &dyn gpu::Device,
    pass: &PbrPass,
    indices: &[usize],
    uploaded: &mut u64,
) -> Result<gfx::Buffer> {
    use gpu::BufferUsage as U;
    if indices.is_empty() {
        return device.buffer(16, U::STORAGE);
    }
    let mut data = Vec::with_capacity(indices.len() * 16);
    for &index in indices {
        let item = &pass.objects[index];
        let position = item
            .source
            .center
            .unwrap_or_else(|| item.world_center.into());
        data.extend(
            position
                .extend(0.)
                .to_array()
                .into_iter()
                .flat_map(f32::to_le_bytes),
        );
    }
    // Allocate on changes, so an abandoned frame never mutates the last
    // committed snapshot. Outstanding bind groups retain the old allocation.
    let buffer = device.labeled_buffer(
        "LOD.DirectCenters",
        data.len() as u64,
        U::STORAGE | U::COPY_DST,
    )?;
    device.upload_buffer(&buffer, 0, &data)?;
    *uploaded += data.len() as u64;
    Ok(buffer)
}

fn decoded_level(bytes: &[u8]) -> u32 {
    let packed = u32::from_le_bytes(bytes.try_into().unwrap());
    if packed == HIDDEN {
        HIDDEN
    } else {
        packed & !256
    }
}

impl Selection {
    pub fn share_pose_edits(&self, previous: &Self, cache: &mut GpuResourceCache) {
        for (current, prior) in self.views.iter().zip(&previous.views) {
            if !current.delta.is_empty()
                && current.view == prior.view
                && let Some(t) = cache.rigid_templates.get_mut(&current.view)
            {
                t.validated = Some((
                    Arc::downgrade(&prior.resolved),
                    Arc::downgrade(&current.resolved),
                    current.delta.clone(),
                ));
            }
        }
    }

    fn poll_transfer(&mut self, device: &dyn gpu::Device) -> Result<bool> {
        let Some((keys, request)) = &self.pending else {
            return Ok(true);
        };
        let Some(bytes) = request.poll(device.queue())? else {
            return Ok(false);
        };
        ensure(
            bytes.len() == keys.len() * 4,
            "truncated compatibility handoff",
        )?;
        for (&id, row) in keys.iter().zip(bytes.chunks_exact(4)) {
            self.transferred.insert(id, decoded_level(row));
        }
        self.pending = None;
        Ok(true)
    }

    fn transfer(
        &mut self,
        device: &dyn gpu::Device,
        mut slots: Vec<(u32, Identity)>,
    ) -> Result<()> {
        let src = self.gpu.as_ref().unwrap();
        let size = slots.len() as u64 * 4;
        let target = device.buffer(
            size,
            gpu::BufferUsage::MAP_READ | gpu::BufferUsage::COPY_DST,
        )?;
        let mut cmd = device.encoder();
        slots.sort_unstable_by_key(|x| x.0);
        let mut first = 0;
        while first < slots.len() {
            let mut end = first + 1;
            while end < slots.len() && slots[end].0 == slots[end - 1].0 + 1 {
                end += 1;
            }
            cmd.copy_buffer(
                src,
                4 * u64::from(slots[first].0),
                &target,
                4 * first as u64,
                4 * (end - first) as u64,
            );
            first = end;
        }
        let ticket = device.queue().submit(vec![cmd.finish()])?;
        let read = device.begin_read_buffer(&target, size, ticket)?;
        self.pending = Some((slots.into_iter().map(|x| x.1).collect(), read));
        Ok(())
    }

    fn prior_cpu(&self, id: &Identity) -> Option<u32> {
        if let Some(level) = self.compatibility.get(id) {
            return Some(level.map_or(HIDDEN, u32::from));
        }
        self.indices
            .get(id)
            .and_then(|&i| self.cpu.get(i as usize))
            .or_else(|| self.transferred.get(id))
            .copied()
    }

    pub async fn read(&self, device: &dyn gpu::Device) -> Result<Vec<u32>> {
        let Some(src) = &self.gpu else {
            return Ok(self.cpu.clone());
        };
        let n = self.keys.len() as u64 * 4;
        let stage = device.buffer(n, gpu::BufferUsage::MAP_READ | gpu::BufferUsage::COPY_DST)?;
        let mut encoder = device.encoder();
        encoder.copy_buffer(src, 0, &stage, 0, n);
        let submission = device.queue().submit(vec![encoder.finish()])?;
        let bytes = device.read_buffer(&stage, 0..n, submission).await?;
        ensure(bytes.len() as u64 == n, "incomplete LOD handoff")?;
        Ok(bytes.chunks_exact(4).map(decoded_level).collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        previous: &mut Self,
        device: &dyn gpu::Device,
        mode: SubmissionMode,
        frame: &Frame,
        runner: &ParallelRunner,
        index: &mut ShaderIndex,
        pipelines: &mut PipelineCache,
        shaders: PbrShaders<'_>,
        encoder: &mut gpu::CommandEncoder,
    ) -> Result<Option<(Self, Option<Frame>)>> {
        if !previous.poll_transfer(device)? {
            return Ok(None);
        }
        let mut result = Self::default();
        if mode == SubmissionMode::Legacy {
            return Ok(Some((result, None)));
        }
        result.signature = index.signature();
        let mut poses = Vec::new();
        let stable = mode == SubmissionMode::Gpu
            && previous.compatibility.is_empty()
            && previous.signature == result.signature
            && (previous.keys.is_empty() || previous.gpu.is_some())
            && previous.views.len() == frame.pbr_passes.len()
            && previous.views.iter().zip(&frame.pbr_passes).all(|(v, p)| {
                if v.view != p.view_key || versions(p) != v.versions {
                    return false;
                }
                if Arc::ptr_eq(&v.original, &p.objects) {
                    poses.push(Vec::new());
                } else if let Some(delta) =
                    crate::render::pbr::direct_pose_changes(&v.original, &p.objects)
                {
                    poses.push(delta);
                } else {
                    return false;
                }
                true
            });
        if stable {
            // Keep tier records, material bindings, geometry references and
            // the stable slot mapping even when a direct member moves.
            result.views.clone_from(&previous.views);
            for old in &mut previous.views {
                old.spare = None;
            }
            for ((view, p), moved) in result.views.iter_mut().zip(&frame.pbr_passes).zip(&poses) {
                view.update_poses(p, moved);
            }
            result.shadow_views.clone_from(&previous.shadow_views);
            if previous.keys.is_empty() {
                return Ok(Some((result, None)));
            }
            result.keys = previous.keys.clone();
            result.indices = previous.indices.clone();
            result.pages.clone_from(&previous.pages);
            for page in &mut result.pages {
                let moved = &poses[page.view];
                if !moved.is_empty() && page.direct.iter().any(|i| moved.binary_search(i).is_ok()) {
                    page.centers = direct_centers(
                        device,
                        &frame.pbr_passes[page.view],
                        &page.direct,
                        &mut result.uploaded,
                    )?;
                }
            }
            let mut resolved = frame.clone();
            for (pass, v) in resolved.pbr_passes.iter_mut().zip(&result.views) {
                pass.objects = v.resolved.clone();
                pass.ranges = v.ranges.clone();
            }
            result.encode(
                previous, frame, true, device, index, pipelines, shaders, encoder,
            )?;
            return Ok(Some((result, Some(resolved))));
        }
        result.views = frame
            .pbr_passes
            .iter()
            .map(|p| ViewTemplate {
                view: p.view_key,
                original: p.objects.clone(),
                spare: None,
                delta: Arc::default(),
                offsets: Arc::default(),
                resolved: p.objects.clone(),
                ranges: p.ranges.clone(),
                versions: versions(p),
            })
            .collect();
        let mut rows = Vec::new();
        let mut bindings = Vec::new();
        let mut transfer = Vec::new();
        // Split off incompatible payloads *before* any dispatch. The history
        // and actual buffers are indexed across all views, unlike input pages.
        let output_limit = if mode == SubmissionMode::Gpu {
            device
                .indirect_limits()
                .unwrap()
                .storage_binding_bytes
                .min(device.capabilities().max_buffer_size)
        } else {
            u64::MAX
        };
        for (p, pass) in frame.pbr_passes.iter().enumerate() {
            let direct = needs_direct_captures(pass, index);
            if pass
                .objects
                .iter()
                .any(|o| o.cast_shadow && o.source.payload.is_some())
            {
                result.shadow_views.push(pass.view_key);
            }
            for (i, o) in pass.objects.iter().enumerate() {
                let Some(payload) = &o.source.payload else {
                    continue;
                };
                let id = Identity {
                    view: pass.view_key,
                    object: o.object_key,
                    model: o.source.model,
                    revision: payload.revision,
                };
                if direct
                    || !supported(o, pass, index, payload)
                    || (rows.len() as u64 + 1) * 4 > output_limit
                    || (5 + payload.tiers.len() as u64) * 16 > output_limit
                {
                    // Keep all sections of an incompatible model in one CPU
                    // decision before any pass filtering, including shadows.
                    let center = o.source.center.unwrap_or_else(|| o.world_center.into());
                    let prior = previous.prior_cpu(&id);
                    if prior.is_none()
                        && previous.gpu.is_some()
                        && let Some(&slot) = previous.indices.get(&id)
                    {
                        transfer.push((slot, id));
                        continue;
                    }
                    let prior = prior.and_then(|x| u8::try_from(x).ok());
                    let level = payload.select(
                        center.distance_squared(pass.camera.eye.into()),
                        pass.source_scale,
                        prior,
                    );
                    result.compatibility.insert(id, level);
                    bindings.push((p, i, HIDDEN, level));
                    continue;
                }
                let slot = rows.len() as u32;
                let prior = previous.indices.get(&id).copied();
                ensure(
                    Arc::make_mut(&mut result.indices)
                        .insert(id, slot)
                        .is_none(),
                    "duplicate LOD owner",
                )?;
                Arc::make_mut(&mut result.keys).push(id);
                bindings.push((p, i, slot, None));
                rows.push(Row {
                    view: p,
                    direct: o.source.cell.is_none().then_some(i),
                    payload: payload.clone(),
                    center: o.source.center.unwrap_or_else(|| o.world_center.into()),
                    eye: pass.camera.eye.into(),
                    source_scale: pass.source_scale,
                    prev_index: prior.filter(|_| previous.gpu.is_some()).unwrap_or(HIDDEN),
                    seed: previous.prior_cpu(&id).unwrap_or(HIDDEN),
                });
            }
        }
        if !transfer.is_empty() {
            previous.transfer(device, transfer)?;
            // No new selection, shadow update or draw may overtake the copy.
            return Ok(None);
        }
        if bindings.is_empty() {
            return Ok(Some((result, None)));
        }
        if mode == SubmissionMode::Gpu {
            if !rows.is_empty() {
                result.build_pages(&rows, device, frame)?;
                result.encode(
                    previous, frame, false, device, index, pipelines, shaders, encoder,
                )?;
            }
        } else {
            ensure(
                previous.gpu.is_none(),
                "GPU LOD history has not been handed off",
            )?;
            result.cpu = runner.map_indexed(&rows, 256, |_, row| {
                row.payload
                    .select(
                        row.center.distance_squared(row.eye),
                        row.source_scale,
                        u8::try_from(row.seed).ok(),
                    )
                    .map_or(HIDDEN, u32::from)
            });
        }

        let mut resolved = frame.clone();
        let mut input = bindings.into_iter().peekable();
        for (p, pass) in resolved.pbr_passes.iter_mut().enumerate() {
            if input.peek().is_none_or(|x| x.0 != p) {
                continue;
            }
            let mut objects = Vec::with_capacity(pass.objects.len());
            let mut offsets = Vec::with_capacity(pass.objects.len() + 1);
            for (i, o) in pass.objects.iter().enumerate() {
                offsets.push(objects.len());
                let Some((_, _, slot, compat)) = input.next_if(|x| x.0 == p && x.1 == i) else {
                    objects.push(o.clone());
                    continue;
                };
                for t in &o.source.payload.as_ref().unwrap().tiers {
                    if !t.ready
                        || (slot == HIDDEN && compat != Some(t.level))
                        || (slot != HIDDEN
                            && mode == SubmissionMode::Cpu
                            && result.cpu[slot as usize] != t.level as u32)
                    {
                        continue;
                    }
                    let mut draw = o.clone();
                    draw.mesh = pass.assets.mesh_handle(t.geometry);
                    draw.materials = t
                        .materials
                        .iter()
                        .map(|x| x.map(|u| pass.assets.material_handle(u)))
                        .collect();
                    draw.source.selection =
                        (slot != HIDDEN && mode == SubmissionMode::Gpu).then_some(slot);
                    draw.source.committed = t.level;
                    draw.bounds_valid = false;
                    if slot != HIDDEN
                        && let Some((_, mesh)) = pass.assets.get_mesh_by_uid(t.geometry)
                    {
                        let (center, extent) = crate::render::view::world_bounds(
                            draw.model,
                            mesh.aabb_min,
                            mesh.aabb_max,
                        );
                        draw.world_center = center.to_array();
                        draw.world_extent = extent.to_array();
                        draw.bounds_valid = true;
                    }
                    objects.push(draw);
                }
            }
            offsets.push(objects.len());
            result.views[p].offsets = offsets.into();
            pass.objects = objects.into();
            let mut ranges = super::ranges::Ranges::default();
            for (i, o) in pass.objects.iter().enumerate() {
                ranges.add(
                    i as u32,
                    &o.source,
                    o.world_center.into(),
                    o.world_extent.into(),
                    o.bounds_valid,
                );
            }
            pass.ranges = Some(Arc::new(ranges));
            result.views[p].resolved = pass.objects.clone();
            result.views[p].ranges = pass.ranges.clone();
        }
        Ok(Some((result, Some(resolved))))
    }

    /// Split inputs on view, dispatch and storage-binding limits. Each page
    /// writes to disjoint global slots, so different pages can share a batch.
    fn build_pages(&mut self, rows: &[Row], device: &dyn gpu::Device, frame: &Frame) -> Result<()> {
        use gpu::BufferUsage as U;
        let limits = device.indirect_limits().unwrap();
        let max_bytes = limits
            .storage_binding_bytes
            .min(device.capabilities().max_buffer_size);
        ensure(
            rows.len() as u64 * 4 <= max_bytes,
            "LOD outputs exceed a single binding",
        )?;
        let max_words = (max_bytes / 16) as usize;
        let mut start = 0;
        while start < rows.len() {
            let view = rows[start].view;
            let mut n = 0;
            let mut bytes = 2usize;
            for row in rows[start..]
                .iter()
                .take(limits.workgroups_per_dimension as usize * 64)
            {
                if row.view != view || bytes + 3 + row.payload.tiers.len() > max_words {
                    break;
                }
                bytes += 3 + row.payload.tiers.len();
                n += 1;
            }
            ensure(n > 0, "a single LOD payload exceeds the binding limit")?;
            let mut records = Vec::<[u32; 4]>::with_capacity(bytes);
            let mut offset = 2 + n * 3;
            let group = &rows[start..start + n];
            let mut direct = Vec::new();
            for row in group {
                let p = &row.payload;
                let [x, y, z] = row.center.to_array();
                records.push([x, y, z, p.distance_scale * p.distance_scale].map(f32::to_bits));
                records.push([
                    offset as u32,
                    p.tiers.len() as u32,
                    u32::from(p.entry),
                    (p.max_range * p.max_range).to_bits(),
                ]);
                let center_slot = row.direct.map_or(0, |i| {
                    direct.push(i);
                    direct.len() as u32
                });
                records.push([row.prev_index, row.seed, center_slot, 0]);
                offset += p.tiers.len();
            }
            for t in group.iter().flat_map(|row| &row.payload.tiers) {
                records.push([
                    u32::from(t.level),
                    u32::from(t.ready),
                    t.enter_sq.to_bits(),
                    t.exit_sq.to_bits(),
                ]);
            }
            let data = records
                .into_iter()
                .flatten()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            let buffer = device.labeled_buffer(
                "LOD.Payloads",
                (bytes * 16) as u64,
                U::STORAGE | U::COPY_DST,
            )?;
            device.upload_buffer(&buffer, 32, &data)?;
            self.uploaded += data.len() as u64;
            self.pages.push(Page {
                view,
                start: start as u32,
                count: n as u32,
                centers: direct_centers(
                    device,
                    &frame.pbr_passes[view],
                    &direct,
                    &mut self.uploaded,
                )?,
                direct: direct.into(),
                buffer,
            });
            start += n;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode(
        &mut self,
        previous: &Self,
        frame: &Frame,
        stable: bool,
        device: &dyn gpu::Device,
        index: &ShaderIndex,
        pipelines: &mut PipelineCache,
        shaders: PbrShaders<'_>,
        encoder: &mut gpu::CommandEncoder,
    ) -> Result<()> {
        use gpu::BufferUsage as U;
        let count = self.keys.len();
        let actual =
            device.labeled_buffer("LOD.Actual", count as u64 * 4, U::STORAGE | U::COPY_SRC)?;
        let seed;
        let history = if let Some(prev) = &previous.gpu {
            prev
        } else {
            seed = device.buffer(4, U::STORAGE)?;
            &seed
        };
        let pipeline = pipelines.get_or_build_compute(
            device,
            shaders,
            index.compute_key("select_lod", &[])?,
        )?;
        for page in &self.pages {
            let p = &frame.pbr_passes[page.view];
            let [x, y, z] = p.camera.eye;
            let header = [page.count, page.start, u32::from(stable), 0]
                .into_iter()
                .chain([x, y, z, p.source_scale * p.source_scale].map(f32::to_bits))
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            device.upload_buffer(&page.buffer, 0, &header)?;
            self.uploaded += 32;
            let group = device.bind_group(
                &pipeline.layouts[0],
                &[
                    gpu::BindingEntry {
                        binding: 0,
                        resource: gpu::Binding::Buffer(&page.buffer),
                    },
                    gpu::BindingEntry {
                        binding: 1,
                        resource: gpu::Binding::Buffer(history),
                    },
                    gpu::BindingEntry {
                        binding: 2,
                        resource: gpu::Binding::Buffer(&actual),
                    },
                    gpu::BindingEntry {
                        binding: 3,
                        resource: gpu::Binding::Buffer(&page.centers),
                    },
                ],
            )?;
            {
                let mut pass = encoder.compute_pass("SelectLOD");
                pass.set_pipeline(&pipeline.raw);
                pass.set_bind_group(0, &group);
                pass.dispatch([page.count.div_ceil(64), 1, 1]);
            }
            #[cfg(feature = "profiler")]
            encoder.set_last_pass_profile("SelectLOD".into(), vec!["SelectLOD".into()]);
        }
        self.gpu = Some(actual);
        Ok(())
    }
}
