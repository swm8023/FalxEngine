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

#[derive(Default)]
pub(crate) struct Selection {
    pub keys: Vec<Identity>,
    indices: HashMap<Identity, u32>,
    pub gpu: Option<gfx::Buffer>,
    pub cpu: Vec<u32>,
    pub uploaded: u64,
}

struct Row {
    payload: Arc<Payload>,
    center: Vec3,
    eye: Vec3,
    source_scale: f32,
    prev_index: u32,
    seed: u32,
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
                    && !mat.has_active_transmission(&variants.capabilities)
                    && !variants.capabilities.has_wpo
                    && index.extra_pass_count(mat.shader_uid) == 0
            })
    })
}

impl Selection {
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
        Ok(bytes
            .chunks_exact(4)
            .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        previous: &Self,
        device: &dyn gpu::Device,
        mode: SubmissionMode,
        frame: &Frame,
        runner: &ParallelRunner,
        index: &mut ShaderIndex,
        pipelines: &mut PipelineCache,
        shaders: PbrShaders<'_>,
        encoder: &mut gpu::CommandEncoder,
    ) -> Result<(Self, Option<Frame>)> {
        let mut result = Self::default();
        if mode == SubmissionMode::Legacy {
            return Ok((result, None));
        }
        let mut rows = Vec::new();
        let mut bindings = Vec::new();
        for (p, pass) in frame.pbr_passes.iter().enumerate() {
            // A mirrored pass requires its own clipping and order. Keep the
            // whole family on its already committed result in this case.
            if pass.objects.iter().any(|o| o.reflection_plane.is_some()) {
                continue;
            }
            for (i, o) in pass.objects.iter().enumerate() {
                let Some(payload) = &o.source.payload else {
                    continue;
                };
                if !supported(o, pass, index, payload) {
                    continue;
                }
                let id = Identity {
                    view: pass.view_key,
                    object: o.object_key,
                    model: o.source.model,
                    revision: payload.revision,
                };
                let slot = rows.len() as u32;
                let prior = previous.indices.get(&id).copied();
                ensure(
                    result.indices.insert(id, slot).is_none(),
                    "duplicate LOD owner",
                )?;
                result.keys.push(id);
                bindings.push((p, i, slot));
                rows.push(Row {
                    payload: payload.clone(),
                    center: o.source.center.unwrap_or_else(|| o.world_center.into()),
                    eye: pass.camera.eye.into(),
                    source_scale: pass.source_scale,
                    prev_index: prior.filter(|_| previous.gpu.is_some()).unwrap_or(HIDDEN),
                    seed: prior
                        .and_then(|s| previous.cpu.get(s as usize).copied())
                        .unwrap_or(HIDDEN),
                });
            }
        }
        if rows.is_empty() {
            return Ok((result, None));
        }
        if mode == SubmissionMode::Gpu {
            result.encode(previous, &rows, device, index, pipelines, shaders, encoder)?;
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
            for (i, o) in pass.objects.iter().enumerate() {
                let Some((_, _, slot)) = input.next_if(|x| x.0 == p && x.1 == i) else {
                    objects.push(o.clone());
                    continue;
                };
                for t in &rows[slot as usize].payload.tiers {
                    if !t.ready
                        || (mode == SubmissionMode::Cpu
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
                    draw.source.selection = (mode == SubmissionMode::Gpu).then_some(slot);
                    draw.source.committed = t.level;
                    // The mesh may differ from the previously committed tier.
                    draw.bounds_valid = false;
                    objects.push(draw);
                }
            }
            pass.objects = objects.into();
            pass.ranges = None;
        }
        Ok((result, Some(resolved)))
    }

    #[allow(clippy::too_many_arguments)]
    fn encode(
        &mut self,
        previous: &Self,
        rows: &[Row],
        device: &dyn gpu::Device,
        index: &ShaderIndex,
        pipelines: &mut PipelineCache,
        shaders: PbrShaders<'_>,
        encoder: &mut gpu::CommandEncoder,
    ) -> Result<()> {
        use gpu::BufferUsage as U;
        let count = rows.len() as u32;
        let mut records = Vec::with_capacity(1 + rows.len() * 4);
        let mut tiers = Vec::new();
        records.push([count, 0, 0, 0]);
        for row in rows {
            let p = &row.payload;
            let [x, y, z] = row.center.to_array();
            records.push([x, y, z, p.distance_scale * p.distance_scale].map(f32::to_bits));
            let [x, y, z] = row.eye.to_array();
            records.push([x, y, z, row.source_scale * row.source_scale].map(f32::to_bits));
            records.push([
                1 + 4 * count + tiers.len() as u32,
                p.tiers.len() as u32,
                p.entry as u32,
                (p.max_range * p.max_range).to_bits(),
            ]);
            records.push([row.prev_index, row.seed, 0, 0]);
            for tier in &p.tiers {
                tiers.push([
                    tier.level as u32,
                    u32::from(tier.ready),
                    tier.enter_sq.to_bits(),
                    tier.exit_sq.to_bits(),
                ]);
            }
        }
        let bytes: Vec<u8> = records
            .into_iter()
            .chain(tiers)
            .flatten()
            .flat_map(u32::to_le_bytes)
            .collect();
        let limits = device.indirect_limits().unwrap();
        ensure(
            bytes.len() as u64
                <= limits
                    .storage_binding_bytes
                    .min(device.capabilities().max_buffer_size)
                && count.div_ceil(64) <= limits.workgroups_per_dimension,
            "LOD selector capacity exceeded",
        )?;
        let payloads =
            device.labeled_buffer("LOD.Payloads", bytes.len() as u64, U::STORAGE | U::COPY_DST)?;
        device.upload_buffer(&payloads, 0, &bytes)?;
        self.uploaded = bytes.len() as u64;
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
        let group = device.bind_group(
            &pipeline.layouts[0],
            &[
                gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(&payloads),
                },
                gpu::BindingEntry {
                    binding: 1,
                    resource: gpu::Binding::Buffer(history),
                },
                gpu::BindingEntry {
                    binding: 2,
                    resource: gpu::Binding::Buffer(&actual),
                },
            ],
        )?;
        {
            let mut pass = encoder.compute_pass("SelectLOD");
            pass.set_pipeline(&pipeline.raw);
            pass.set_bind_group(0, &group);
            pass.dispatch([count.div_ceil(64), 1, 1]);
        }
        #[cfg(feature = "profiler")]
        encoder.set_last_pass_profile("SelectLOD".into(), vec!["SelectLOD".into()]);
        self.gpu = Some(actual);
        Ok(())
    }
}
