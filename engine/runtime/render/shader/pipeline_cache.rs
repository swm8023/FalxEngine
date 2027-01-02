//! Data-driven Canonical `PipelineCache` and O(1) Blake3-keyed RHI `gpu::ShaderModule` cache.
//!
//! All 2.0 geometry passes use the unified 3-group Storage ABI (`effective_layout_groups_v2`):
//! - `@group(0)`: Canonical per pass family (`Forward`/`Deferred`/`Shadow`/`PrePass` + `user_globals` + 4 static samplers)
//! - `@group(1)`: 100% reflection-driven per-variant material bindings (`material_heap` SSBO + active textures/samplers)
//! - `@group(2)`: Canonical per pass family (`objects` 192 B SSBO + optional `lightmap`/`planar_color`)

use super::{PbrShaders, StageProgram};
use crate::fileloader::{
    shader::{Binding, BindingKind, DepthRoles, EffectiveBinding, EntryInput, Stage},
    shader_v2::{CompiledVariant, ShaderEntry, effective_layout_groups_v2},
};
use crate::foundation::{Error, Result};
use crate::render::features::{GBUFFER_FORMATS, VERTEX_STRIDE};
use crate::render::scene_draw::{DRAW_INSTANCE_VERTEX_LAYOUT, PREV_POSITION_VERTEX_LAYOUT};
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};
use std::ops::Index;

pub type ComputePipelineGroups<'a> = (
    &'a gpu::ComputePipeline,
    &'a [gpu::BindGroupLayout],
    &'a [Vec<Binding>],
);

pub type GraphicsPipelineGroups<'a> = (
    &'a gfx::GraphicsPipeline,
    &'a [gpu::BindGroupLayout],
    &'a [Vec<Binding>],
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectGroupKind {
    None,
    Minimal,
    Deferred,
    Forward,
}

/// 3-bit Deferred ShadingModel stencil routing mode (`bits [2:0]`, `mask = 0x07`; `bits [7:3]` reserved).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StencilMode {
    #[default]
    None,
    /// BasePass writes static `ShadingModelID` (`0..=7`) into low 3 bits on depth-pass pixels.
    BasePassWrite3Bit,
    /// Deferred Lighting tests low 3 bits (`(stencil & 0x07) == (ref & 0x07)`) with zero writes.
    LightingTest3Bit,
}

impl StencilMode {
    pub fn to_gfx_stencil(self) -> Option<gfx::StencilState> {
        match self {
            Self::None => None,
            Self::BasePassWrite3Bit => {
                let face = gfx::StencilFaceState {
                    compare: gfx::DepthCompare::Always,
                    fail_op: gfx::StencilOp::Keep,
                    depth_fail_op: gfx::StencilOp::Keep,
                    pass_op: gfx::StencilOp::Replace,
                };
                Some(gfx::StencilState {
                    read_mask: 0x07,
                    write_mask: 0x07,
                    front: face,
                    back: face,
                })
            }
            Self::LightingTest3Bit => {
                let face = gfx::StencilFaceState {
                    compare: gfx::DepthCompare::Equal,
                    fail_op: gfx::StencilOp::Keep,
                    depth_fail_op: gfx::StencilOp::Keep,
                    pass_op: gfx::StencilOp::Keep,
                };
                Some(gfx::StencilState {
                    read_mask: 0x07,
                    write_mask: 0x00,
                    front: face,
                    back: face,
                })
            }
        }
    }
}

/// Complete Shader 2.0 compute pipeline cache key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComputePipelineKey {
    pub shader_idx: u16,
    pub variant_idx: u16,
}

/// Compiled compute pipeline plus reflected per-group layouts and bindings (`0..N`).
pub struct ComputePipelineEntry {
    pub raw: gpu::ComputePipeline,
    pub layouts: Vec<gpu::BindGroupLayout>,
    pub group_bindings: Vec<Vec<Binding>>,
    pub workgroup_size: [u32; 3],
}

impl ComputePipelineEntry {
    pub fn layout(&self, group: usize) -> Option<&gpu::BindGroupLayout> {
        self.layouts.get(group)
    }

    pub fn bindings(&self, group: usize) -> &[Binding] {
        self.group_bindings
            .get(group)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn group0(&self) -> Result<(&gpu::BindGroupLayout, &[Binding])> {
        let layout = self
            .layouts
            .first()
            .ok_or_else(|| Error("compute pipeline missing @group(0) layout".into()))?;
        Ok((layout, self.bindings(0)))
    }
}

/// Complete Shader 2.0 graphics pipeline cache key (supports zero-compile runtime render state swaps).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PipelineKey {
    pub shader_idx: u16,
    pub variant_idx: u16,
    pub color: Option<gfx::Format>,
    pub depth: Option<gfx::Format>,
    pub samples: u32,
    pub cull: gfx::CullMode,
    pub blend: gfx::Blend,
    pub depth_write: bool,
    pub depth_compare: gfx::DepthCompare,
    pub reuse_depth: bool,
    pub stencil: StencilMode,
}

/// Compiled graphics pipeline plus pre-classified Canonical Layout & Sort metadata.
pub struct Pipeline {
    pub raw: gfx::GraphicsPipeline,
    pub layouts: Vec<gpu::BindGroupLayout>,
    pub group_bindings: Vec<Vec<Binding>>,
    pub shader_idx: u16,
    pub variant_idx: u16,
    pub is_geometry: bool,
    pub has_material_group: bool,
    pub object_group_kind: ObjectGroupKind,
    pub uses_instance_slot1: bool,
    pub uses_prev_vertex_slot2: bool,
    pub pipeline_layout_id: u16,
    pub shader_program_id: u16,
    /// Structured 15-bit sort ID `(pipeline_layout_id << 9) | (shader_program_id << 4) | raster_id`.
    pub pso_sort_id: u32,
}

impl Pipeline {
    pub fn layout(&self, group: usize) -> Option<&gpu::BindGroupLayout> {
        self.layouts.get(group)
    }

    pub fn bindings(&self, group: usize) -> &[Binding] {
        self.group_bindings
            .get(group)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn group0(&self) -> Result<(&gpu::BindGroupLayout, &[Binding])> {
        let layout = self
            .layouts
            .first()
            .ok_or_else(|| Error("pipeline missing @group(0) layout".into()))?;
        Ok((layout, self.bindings(0)))
    }
}

type RasterKey = (
    Option<gfx::Format>,
    Option<gfx::Format>,
    u32,
    gfx::CullMode,
    gfx::Blend,
    bool,
    gfx::DepthCompare,
    bool,
    StencilMode,
);

/// On-demand + prewarmable graphics and compute pipeline cache assigning structured
/// `pso_sort_id`s grouped by shared `PipelineLayout`, plus O(1) Blake3-keyed RHI
/// `gpu::ShaderModule` reuse.
#[derive(Default)]
pub struct PipelineCache {
    shader_modules: HashMap<([u8; 32], String, [u32; 3]), gpu::ShaderModule>,
    pipelines: HashMap<PipelineKey, Pipeline>,
    pulling: HashMap<PipelineKey, Pipeline>,
    compute_pipelines: HashMap<ComputePipelineKey, ComputePipelineEntry>,
    pending_draws: HashSet<PipelineKey>,
    background: bool,
    layout_ids: HashMap<Vec<usize>, u16>,
    next_layout_id: u16,
    program_ids: HashMap<(u16, u16, u16), u16>,
    next_program_per_layout: HashMap<u16, u16>,
    raster_ids: HashMap<(u16, u16, RasterKey), u16>,
    next_raster_per_program: HashMap<(u16, u16), u16>,
}

impl PipelineCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.shader_modules.clear();
        self.pipelines.clear();
        self.pulling.clear();
        self.compute_pipelines.clear();
        self.pending_draws.clear();
        self.background = false;
        self.layout_ids.clear();
        self.next_layout_id = 0;
        self.program_ids.clear();
        self.next_program_per_layout.clear();
        self.raster_ids.clear();
        self.next_raster_per_program.clear();
    }

    pub(crate) fn get_or_create_shader_module(
        &mut self,
        device: &dyn gpu::Device,
        label: &str,
        program: &StageProgram<'_>,
        workgroup_size: [u32; 3],
    ) -> Result<gpu::ShaderModule> {
        let key = program.module_key(workgroup_size);
        if let Some(cached) = self.shader_modules.get(&key) {
            return Ok(cached.clone());
        }
        let module = program.create_module(device, label, workgroup_size)?;
        self.shader_modules.insert(key, module.clone());
        Ok(module)
    }

    pub fn cached_shader_module_count(&self) -> usize {
        self.shader_modules.len()
    }

    pub fn compute(&self, key: &ComputePipelineKey) -> Result<&ComputePipelineEntry> {
        self.compute_pipelines.get(key).ok_or_else(|| {
            Error(format!(
                "missing compute pipeline ({}, {})",
                key.shader_idx, key.variant_idx
            ))
        })
    }

    pub fn compute_entry(
        &self,
        key: &ComputePipelineKey,
    ) -> Result<(&gpu::ComputePipeline, &gpu::BindGroupLayout, &[Binding])> {
        let entry = self.compute(key)?;
        let (layout0, bindings0) = entry.group0()?;
        Ok((&entry.raw, layout0, bindings0))
    }

    pub fn compute_groups(
        &self,
        key: &ComputePipelineKey,
    ) -> Result<ComputePipelineGroups<'_>> {
        let entry = self.compute(key)?;
        Ok((&entry.raw, &entry.layouts, &entry.group_bindings))
    }

    pub fn fullscreen_entry(
        &self,
        key: &PipelineKey,
    ) -> Result<(&gfx::GraphicsPipeline, &gpu::BindGroupLayout, &[Binding])> {
        let pipe = self.pipelines.get(key).ok_or_else(|| {
            Error(format!(
                "missing graphics pipeline ({}, {})",
                key.shader_idx, key.variant_idx
            ))
        })?;
        let (layout0, bindings0) = pipe.group0()?;
        Ok((&pipe.raw, layout0, bindings0))
    }

    pub fn graphics_groups(
        &self,
        key: &PipelineKey,
    ) -> Result<GraphicsPipelineGroups<'_>> {
        let pipe = self.pipelines.get(key).ok_or_else(|| {
            Error(format!(
                "missing graphics pipeline ({}, {})",
                key.shader_idx, key.variant_idx
            ))
        })?;
        Ok((&pipe.raw, &pipe.layouts, &pipe.group_bindings))
    }

    pub fn warm_compute_keys(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        keys: impl IntoIterator<Item = ComputePipelineKey>,
    ) -> Result<()> {
        for key in keys {
            self.get_or_build_compute(device, shaders, key)?;
        }
        Ok(())
    }

    pub fn get_or_build_compute(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: ComputePipelineKey,
    ) -> Result<&ComputePipelineEntry> {
        if !self.compute_pipelines.contains_key(&key) {
            let built = self.build_compute_pipeline(device, shaders, key)?;
            self.compute_pipelines.insert(key, built);
        }
        self.compute(&key)
    }

    fn build_compute_pipeline(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: ComputePipelineKey,
    ) -> Result<ComputePipelineEntry> {
        let shader = shaders
            .library
            .shaders
            .get(key.shader_idx as usize)
            .ok_or_else(|| Error(format!("invalid compute shader index {}", key.shader_idx)))?;
        let variant = shader
            .variants
            .get(key.variant_idx as usize)
            .ok_or_else(|| {
                Error(format!(
                    "invalid compute variant index {} on shader '{}'",
                    key.variant_idx, shader.name
                ))
            })?;
        let stage = shaders.stage(variant, Stage::Compute)?;
        let raw_wg = variant
            .stages
            .iter()
            .find(|s| s.kind == Stage::Compute)
            .map_or([1, 1, 1], |s| s.workgroup_size);
        let workgroup_size = [raw_wg[0].max(1), raw_wg[1].max(1), raw_wg[2].max(1)];
        let label = format!("{}:{}", shader.name, variant.role);
        let module = self.get_or_create_shader_module(device, &label, &stage, workgroup_size)?;
        let groups = effective_layout_groups_v2(&variant.role, &variant.bindings);
        let group_count = groups.len().max(1);
        let mut layouts = Vec::with_capacity(group_count);
        let mut group_bindings = Vec::with_capacity(group_count);
        for g_idx in 0..group_count {
            let entries: Vec<_> = groups
                .get(g_idx)
                .map(|g| g.iter().map(effective_to_gpu_layout_entry).collect())
                .unwrap_or_default();
            layouts.push(device.bind_group_layout(&entries)?);
            let mut reflected: Vec<Binding> = variant
                .bindings
                .iter()
                .filter(|b| b.group == g_idx as u32)
                .cloned()
                .collect();
            reflected.sort_unstable_by_key(|b| b.binding);
            group_bindings.push(reflected);
        }
        let raw = device.compute_pipeline(&gpu::ComputePipelineDesc {
            label: &label,
            shader: stage.as_gpu(&module),
            layout: &layouts,
            workgroup_size,
        })?;
        Ok(ComputePipelineEntry {
            raw,
            layouts,
            group_bindings,
            workgroup_size,
        })
    }

    pub fn get(&self, key: &PipelineKey) -> Option<&Pipeline> {
        self.pipelines.get(key)
    }

    pub fn contains_key(&self, key: &PipelineKey) -> bool {
        self.pipelines.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.pipelines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pipelines.is_empty()
    }

    fn variant_of<'a>(
        shaders: PbrShaders<'a>,
        key: PipelineKey,
    ) -> Result<(&'a ShaderEntry, &'a CompiledVariant)> {
        let shader = shaders
            .library
            .shaders
            .get(key.shader_idx as usize)
            .ok_or_else(|| Error(format!("invalid shader index {}", key.shader_idx)))?;
        let variant = shader
            .variants
            .get(key.variant_idx as usize)
            .ok_or_else(|| {
                Error(format!(
                    "invalid variant index {} on shader '{}'",
                    key.variant_idx, shader.name
                ))
            })?;
        Ok((shader, variant))
    }

    /// Request required system pipelines before acquiring the frame. Material
    /// pipelines are discovered later, only in surviving renderer lists.
    pub fn warm_keys(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        keys: impl IntoIterator<Item = PipelineKey>,
        empty_layout: &gpu::BindGroupLayout,
        background: bool,
    ) -> Result<bool> {
        let mut missing: Vec<_> = keys
            .into_iter()
            .filter(|key| !self.pipelines.contains_key(key))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        self.pending_draws.clear();
        self.background = background;
        let mut ready = true;
        for key in missing {
            if let Some(built) =
                self.build_pipeline(device, shaders, key, empty_layout, background,false)?
            {
                self.pipelines.insert(key, built);
            } else {
                ready = false;
            }
        }
        Ok(ready)
    }

    pub(crate) fn all_draws_ready(&self) -> bool {
        self.pending_draws.is_empty()
    }

    pub(crate) fn prepare_draw(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
    ) -> Result<Option<&Pipeline>> {
        if !self.contains_key(&key) {
            // The RHI coalesces jobs across frames. Poll once per key per frame,
            // even when multiple views or submeshes need the same pipeline.
            if self.pending_draws.contains(&key) {
                return Ok(None);
            }
            let Some(pipe) =
                self.build_pipeline(device, shaders, key, empty_layout, self.background,false)?
            else {
                self.pending_draws.insert(key);
                return Ok(None);
            };
            self.pipelines.insert(key, pipe);
        }
        Ok(self.get(&key))
    }

    pub fn get_or_create(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
    ) -> Result<&Pipeline> {
        if !self.pipelines.contains_key(&key) {
            let built = self
                .build_pipeline(device, shaders, key, empty_layout, false,false)?
                .ok_or_else(|| Error("synchronous graphics pipeline was not created".into()))?;
            self.pipelines.insert(key, built);
        }
        Ok(&self.pipelines[&key])
    }

    pub(crate) fn cluster_pipeline(&mut self,device:&dyn gpu::Device,shaders:PbrShaders<'_>,key:PipelineKey,empty:&gpu::BindGroupLayout)->Result<Option<&Pipeline>>{
        if !self.pulling.contains_key(&key){
            let (_,variant)=Self::variant_of(shaders,key)?;
            if !variant.stages.iter().any(|s|s.kind==Stage::Vertex&&s.entry==crate::fileloader::shader_v2::CLUSTER_ENTRY){
                return Ok(None)
            }
            let Some(pipe)=self.build_pipeline(device,shaders,key,empty,self.background,true)? else{return Ok(None)};
            self.pulling.insert(key,pipe);
        }
        Ok(self.pulling.get(&key))
    }

    fn build_pipeline(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
        background: bool,
        pull:bool,
    ) -> Result<Option<Pipeline>> {
        let (shader, variant) = Self::variant_of(shaders, key)?;
        let is_geometry = is_geometry_role(&variant.role)
            || variant.bindings.iter().any(|b| b.group == 2);
        validate_geometry_binding_groups_v2(shader, variant, is_geometry)?;

        let mut bindings=variant.bindings.clone();
        if pull{bindings.extend(crate::fileloader::shader_v2::cluster_bindings());}
        let mut eff_groups = effective_layout_groups_v2(&variant.role, &bindings);
        if eff_groups.is_empty() {
            eff_groups.push(Vec::new());
        }

        let mut layouts = Vec::with_capacity(eff_groups.len());
        let mut group_bindings = Vec::with_capacity(eff_groups.len());
        for (g, entries) in eff_groups.iter().enumerate() {
            if entries.is_empty() {
                layouts.push(empty_layout.clone());
                group_bindings.push(Vec::new());
            } else {
                let gpu_entries: Vec<gpu::BindingLayoutEntry> = entries
                    .iter()
                    .map(effective_to_gpu_layout_entry)
                    .collect();
                layouts.push(device.bind_group_layout(&gpu_entries)?);
                group_bindings.push(
                    entries
                        .iter()
                        .map(|e| effective_to_binding(g as u32, e))
                        .collect(),
                );
            }
        }

        let has_material_group = eff_groups.get(1).is_some_and(|g1| !g1.is_empty());
        let object_group_kind = classify_object_group_kind(&variant.role, eff_groups.get(2));
        let vs_inputs = variant
            .stages
            .iter()
            .find(|s| s.kind == Stage::Vertex)
            .map(|s| s.inputs.as_slice())
            .unwrap_or(&[]);
        let uses_instance_slot1 = is_geometry || vs_inputs.iter().any(|i| i.location == 7);
        let uses_prev_vertex_slot2 = matches!(
            variant.role.as_str(),
            "velocity_skinned_opaque" | "velocity_skinned_mask"
        ) || vs_inputs.iter().any(|i| i.location == 8);

        let vertex = shaders.stage_program(variant, Stage::Vertex,pull)?;
        let vertex_module =
            self.get_or_create_shader_module(device, &variant.pass, &vertex, [0; 3])?;
        let fragment = if variant.stages.iter().any(|s| s.kind == Stage::Fragment) {
            let program = shaders.stage(variant, Stage::Fragment)?;
            let module =
                self.get_or_create_shader_module(device, &variant.pass, &program, [0; 3])?;
            Some((program, module))
        } else {
            None
        };

        let vb_layout = if pull{Vec::new()}else if is_geometry {
            geometry_vertex_buffer_layouts(
                &variant.role,
                vs_inputs,
                uses_instance_slot1,
                uses_prev_vertex_slot2,
            )
        } else {
            Vec::new()
        };

        let colors: Vec<_> = match (variant.role.as_str(), key.color) {
            ("deferred", Some(scene_fmt)) => std::iter::once(scene_fmt)
                .chain(GBUFFER_FORMATS)
                .map(|format| gpu::ColorTarget {
                    format,
                    blend: key.blend,
                })
                .collect(),
            (_, Some(format)) => vec![gpu::ColorTarget {
                format,
                blend: key.blend,
            }],
            (_, None) => Vec::new(),
        };

        let is_shadow = matches!(
            DepthRoles::classify(&variant.role),
            Some((DepthRoles::SHADOW, _))
        );
        let depth = key.depth.map(|format| gfx::DepthState {
            format,
            write: key.depth_write,
            // Keep Equal in PipelineKey. For an invariant surface that
            // participated in the completed min-depth pass, D <= z for
            // every covered sample. Thus z <= D iff z == D. This does not
            // hold for a custom pass, depth offset or changed coverage.
            compare: if key.reuse_depth
                && key.depth_compare == gfx::DepthCompare::Equal
                && !key.depth_write
                && key.samples == 1
                && matches!(variant.role.as_str(), "deferred" | "forward_opaque")
                && !variant.capabilities.has_pdo
                && !variant.capabilities.has_wpo
                && !variant.capabilities.is_transparent
            {
                device.matched_prepass_compare()
            } else {
                key.depth_compare
            },
            bias: if is_shadow {
                gfx::DepthBias {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                }
            } else {
                gfx::DepthBias::ZERO
            },
            stencil: key.stencil.to_gfx_stencil(),
        });

        let desc = gpu::GraphicsPipelineDesc {
            label: &variant.pass,
            vertex: vertex.as_gpu(&vertex_module),
            fragment: fragment.as_ref().map(|(prog, module)| prog.as_gpu(module)),
            layout: &layouts,
            vertex_buffers: &vb_layout,
            colors: &colors,
            depth,
            topology: gfx::Topology::TriangleList,
            cull: key.cull,
            samples: key.samples.max(1),
        };

        let layout_sig: Vec<usize> = layouts
            .iter()
            .map(gpu::BindGroupLayout::resource_key)
            .collect();
        let pipeline_layout_id = *self.layout_ids.entry(layout_sig).or_insert_with(|| {
            self.next_layout_id = self.next_layout_id.saturating_add(1);
            self.next_layout_id
        });
        let shader_program_id = *self
            .program_ids
            .entry((pipeline_layout_id, key.shader_idx, key.variant_idx))
            .or_insert_with(|| {
                let next = self
                    .next_program_per_layout
                    .entry(pipeline_layout_id)
                    .or_insert(0);
                let id = *next;
                *next = next.saturating_add(1);
                id
            });
        let raster_key: RasterKey = (
            key.color,
            key.depth,
            key.samples,
            key.cull,
            key.blend,
            key.depth_write,
            key.depth_compare,
            key.reuse_depth,
            key.stencil,
        );
        let raster_id = *self
            .raster_ids
            .entry((pipeline_layout_id, shader_program_id, raster_key))
            .or_insert_with(|| {
                let next = self
                    .next_raster_per_program
                    .entry((pipeline_layout_id, shader_program_id))
                    .or_insert(0);
                let id = *next;
                *next = next.saturating_add(1);
                id
            });
        let pso_sort_id = (u32::from(pipeline_layout_id & 0x3f) << 9)
            | (u32::from(shader_program_id & 0x1f) << 4)
            | u32::from(raster_id & 0x0f);

        let raw = if background {
            let Some(raw) = device.prepare_graphics_pipeline(&desc)? else {
                return Ok(None);
            };
            raw
        } else {
            device.graphics_pipeline(&desc)?
        };

        Ok(Some(Pipeline {
            raw,
            layouts,
            group_bindings,
            shader_idx: key.shader_idx,
            variant_idx: key.variant_idx,
            is_geometry,
            has_material_group,
            object_group_kind,
            uses_instance_slot1,
            uses_prev_vertex_slot2,
            pipeline_layout_id,
            shader_program_id,
            pso_sort_id,
        }))
    }
}

impl Index<&PipelineKey> for PipelineCache {
    type Output = Pipeline;

    fn index(&self, key: &PipelineKey) -> &Self::Output {
        &self.pipelines[key]
    }
}

const MESH_VERTEX_ATTRS_FULL: [gpu::VertexAttribute; 7] = [
    gpu::VertexAttribute {
        location: 0,
        offset: 0,
        format: gpu::VertexFormat::Float32x3,
    },
    gpu::VertexAttribute {
        location: 1,
        offset: 12,
        format: gpu::VertexFormat::Float32x3,
    },
    gpu::VertexAttribute {
        location: 2,
        offset: 24,
        format: gpu::VertexFormat::Float32x4,
    },
    gpu::VertexAttribute {
        location: 3,
        offset: 40,
        format: gpu::VertexFormat::Float32x2,
    },
    gpu::VertexAttribute {
        location: 4,
        offset: 48,
        format: gpu::VertexFormat::Float32x2,
    },
    gpu::VertexAttribute {
        location: 5,
        offset: 56,
        format: gpu::VertexFormat::Float32x4,
    },
    gpu::VertexAttribute {
        location: 6,
        offset: 72,
        format: gpu::VertexFormat::Float32x4,
    },
];

const MESH_VERTEX_ATTRS_POS: [gpu::VertexAttribute; 1] = [gpu::VertexAttribute {
    location: 0,
    offset: 0,
    format: gpu::VertexFormat::Float32x3,
}];

fn geometry_vertex_buffer_layouts(
    role: &str,
    vs_inputs: &[EntryInput],
    uses_instance_slot1: bool,
    uses_prev_vertex_slot2: bool,
) -> Vec<gpu::VertexBufferLayout<'static>> {
    let needs_extra_mesh_attrs = vs_inputs.iter().any(|i| (1..=6).contains(&i.location));
    let pos_only = !needs_extra_mesh_attrs
        && (matches!(DepthRoles::classify(role), Some((_, false)))
            || role == "velocity_skinned_opaque");
    let mut vb_layout = Vec::with_capacity(3);
    vb_layout.push(gpu::VertexBufferLayout {
        stride: VERTEX_STRIDE,
        step_mode: gpu::VertexStepMode::Vertex,
        attributes: if pos_only {
            &MESH_VERTEX_ATTRS_POS
        } else {
            &MESH_VERTEX_ATTRS_FULL
        },
    });
    if uses_instance_slot1 {
        vb_layout.push(DRAW_INSTANCE_VERTEX_LAYOUT);
    }
    if uses_prev_vertex_slot2 {
        vb_layout.push(PREV_POSITION_VERTEX_LAYOUT);
    }
    vb_layout
}

fn is_geometry_role(role: &str) -> bool {
    matches!(
        role,
        "forward_opaque"
            | "forward_transparent"
            | "deferred"
            | "shadow_depth"
            | "shadow_mask"
            | "shadow_opaque"
            | "pre_depth_opaque"
            | "pre_depth_mask"
            | "pre_depth_planar_opaque"
            | "pre_depth_planar_mask"
            | "velocity_opaque"
            | "velocity_skinned_opaque"
            | "velocity_skinned_mask"
            | "velocity_mask"
    ) || role.starts_with("extra_")
}

fn classify_object_group_kind(
    role: &str,
    g2: Option<&Vec<EffectiveBinding>>,
) -> ObjectGroupKind {
    let Some(g2) = g2 else {
        return ObjectGroupKind::None;
    };
    if g2.is_empty() {
        return ObjectGroupKind::None;
    }
    if role == "deferred" {
        return ObjectGroupKind::Deferred;
    }
    if g2.iter().any(|b| b.name == "planar_color") {
        ObjectGroupKind::Forward
    } else if g2.iter().any(|b| b.name == "lightmap") {
        ObjectGroupKind::Deferred
    } else {
        ObjectGroupKind::Minimal
    }
}

fn validate_geometry_binding_groups_v2(
    shader: &ShaderEntry,
    variant: &CompiledVariant,
    is_geometry: bool,
) -> Result<()> {
    if !is_geometry || variant.bindings.is_empty() {
        return Ok(());
    }
    const FORBIDDEN_GROUP0: &[&str] = &[
        "object",
        "objects",
        "instance",
        "material",
        "materials",
        "material_heap",
        "surface",
        "mask",
        "base_color_texture",
        "normal_texture",
        "mr_texture",
        "occlusion_texture",
        "emissive_texture",
        "detail_texture",
        "base_color_sampler",
        "lightmap",
        "planar_color",
        "albedo",
    ];
    for b in &variant.bindings {
        if b.group == 0 && FORBIDDEN_GROUP0.contains(&b.name.as_str()) {
            return Err(Error(format!(
                "shader '{}' pass '{}' places '{}' in @group(0); \
                 Shader 2.0 enforces the 3-group ABI (@group(0) Pass, @group(1) Material, @group(2) Object)",
                shader.path, variant.pass, b.name
            )));
        }
    }
    let has_group2_object = variant.bindings.iter().any(|b| {
        b.group == 2 && b.binding == 0 && matches!(b.kind, BindingKind::Storage { read_only: true })
    });
    if !has_group2_object {
        return Err(Error(format!(
            "geometry shader '{}' pass '{}' (role '{}') is missing @group(2) @binding(0) Object storage buffer",
            shader.path, variant.pass, variant.role
        )));
    }
    Ok(())
}

pub(crate) fn effective_to_gpu_layout_entry(e: &EffectiveBinding) -> gpu::BindingLayoutEntry {
    let mut visibility = gpu::ShaderStages::empty();
    if e.vertex {
        visibility |= gpu::ShaderStages::VERTEX;
    }
    if e.fragment {
        visibility |= gpu::ShaderStages::FRAGMENT;
    }
    if e.compute {
        visibility |= gpu::ShaderStages::COMPUTE;
    }
    if visibility.is_empty() {
        visibility = gpu::ShaderStages::FRAGMENT;
    }
    let kind = match e.kind {
        BindingKind::Uniform => gpu::BindingKind::Uniform,
        BindingKind::Storage { read_only } => gpu::BindingKind::Storage { read_only },
        BindingKind::Texture2D => gpu::BindingKind::Texture2D,
        BindingKind::Texture2DArray => gpu::BindingKind::Texture2DArray,
        BindingKind::Texture3D => gpu::BindingKind::Texture3D,
        BindingKind::TextureCube => gpu::BindingKind::TextureCube,
        BindingKind::DepthTexture2D => gpu::BindingKind::DepthTexture2D,
        BindingKind::Sampler => gpu::BindingKind::Sampler,
        BindingKind::ComparisonSampler => gpu::BindingKind::ComparisonSampler,
    };
    gpu::BindingLayoutEntry {
        binding: e.binding,
        visibility,
        kind,
        has_dynamic_offset: e.has_dynamic_offset,
    }
}

fn effective_to_binding(group: u32, e: &EffectiveBinding) -> Binding {
    let mut stages = Vec::with_capacity(3);
    if e.vertex {
        stages.push(Stage::Vertex);
    }
    if e.fragment {
        stages.push(Stage::Fragment);
    }
    if e.compute {
        stages.push(Stage::Compute);
    }
    Binding {
        group,
        binding: e.binding,
        name: e.name.clone(),
        kind: e.kind,
        stages,
        minimum_size: None,
        fields: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::material_v2::MaterialRenderState;
    use crate::fileloader::shader_v2::{CompiledStageRef, ShaderLibraryV2, StageBlob};
    use crate::fileloader::uid::AssetUid;
    use std::collections::BTreeMap;

    #[test]
    fn pipeline_cache_reuses_shader_modules_o1_by_blake3_hash() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let device = FakeDevice::default_wgpu_like();
        let empty_layout = device.bind_group_layout(&[]).unwrap();

        let mut lib = ShaderLibraryV2::default();
        // Same WGSL source interned twice shares identical Blake3 hash & blob_index.
        let vs_blob = lib.intern_blob(StageBlob::from_wgsl("@vertex fn vs_main() {}".into()));
        let fs_blob_a = lib.intern_blob(StageBlob::from_wgsl("@fragment fn fs_a() {}".into()));
        let fs_blob_b = lib.intern_blob(StageBlob::from_wgsl("@fragment fn fs_b() {}".into()));

        let mk_var = |pass: &str, fs_blob: u32, fs_entry: &str| CompiledVariant {
            pass: pass.into(),
            role: "forward_opaque".into(),
            variant_key_hash: 0,
            values: BTreeMap::new(),
            bindings: Vec::new(),
            stages: vec![
                CompiledStageRef {
                    kind: Stage::Vertex,
                    entry: "vs_main".into(),
                    blob_index: vs_blob,
                    constants: Vec::new(),
                    inputs: Vec::new(),
                    workgroup_size: [0; 3],
                },
                CompiledStageRef {
                    kind: Stage::Fragment,
                    entry: fs_entry.into(),
                    blob_index: fs_blob,
                    constants: Vec::new(),
                    inputs: Vec::new(),
                    workgroup_size: [0; 3],
                },
            ],
            capabilities: Default::default(),
            default_render_state: MaterialRenderState::default(),
        };

        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/shaders/mod_cache"),
            path: "assets/shaders/mod_cache.shader.toml".into(),
            name: "ModCache".into(),
            variants: vec![
                mk_var("fwd_a", fs_blob_a, "fs_a"),
                mk_var("fwd_b", fs_blob_b, "fs_b"),
            ],
            ..Default::default()
        });

        let shaders = PbrShaders::web(&lib);
        let mut cache = PipelineCache::new();
        let key_a = PipelineKey {
            shader_idx: 0,
            variant_idx: 0,
            color: Some(gfx::Format::Rgba8),
            depth: Some(gfx::Format::Depth32Float),
            samples: 1,
            cull: gfx::CullMode::Back,
            blend: gfx::Blend::Replace,
            depth_write: true,
            depth_compare: gfx::DepthCompare::LessEqual,
            reuse_depth: false,
            stencil: StencilMode::None,
        };
        let key_a_cull_none = PipelineKey {
            cull: gfx::CullMode::None,
            ..key_a
        };
        let key_b = PipelineKey {
            variant_idx: 1,
            ..key_a
        };

        // First pipeline creates 2 ShaderModules (vs + fs_a).
        cache
            .get_or_create(&device, shaders, key_a, &empty_layout)
            .unwrap();
        assert_eq!(device.created_shader_module_count(), 2);
        assert_eq!(cache.cached_shader_module_count(), 2);

        // Raster state change (different cull) reuses BOTH ShaderModules -> 0 new modules!
        cache
            .get_or_create(&device, shaders, key_a_cull_none, &empty_layout)
            .unwrap();
        assert_eq!(device.created_shader_module_count(), 2);
        assert_eq!(cache.cached_shader_module_count(), 2);

        // Variant B shares vs_blob (same Blake3 hash) and adds fs_b -> only 1 new module!
        cache
            .get_or_create(&device, shaders, key_b, &empty_layout)
            .unwrap();
        assert_eq!(device.created_shader_module_count(), 3);
        assert_eq!(cache.cached_shader_module_count(), 3);

        // Clearing PipelineCache invalidates the module cache cleanly (hot-reload).
        cache.clear();
        assert_eq!(cache.cached_shader_module_count(), 0);
    }

    #[test]
    fn synthesized_velocity_skinned_binds_slot2_and_full_mesh_layout() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let mk_input = |location: u32| EntryInput {
            location,
            ty: "vec3<f32>".into(),
        };
        let synth_inputs: Vec<EntryInput> = (0..=8).map(mk_input).collect();
        let synth_layouts =
            geometry_vertex_buffer_layouts("velocity_skinned_opaque", &synth_inputs, true, true);
        assert_eq!(synth_layouts.len(), 3);
        assert_eq!(synth_layouts[0].stride, VERTEX_STRIDE);
        assert_eq!(synth_layouts[0].step_mode, gpu::VertexStepMode::Vertex);
        let slot0_locs: Vec<u32> = synth_layouts[0]
            .attributes
            .iter()
            .map(|a| a.location)
            .collect();
        assert_eq!(slot0_locs, [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(synth_layouts[1].stride, DRAW_INSTANCE_VERTEX_LAYOUT.stride);
        assert_eq!(synth_layouts[1].step_mode, gpu::VertexStepMode::Instance);
        assert_eq!(
            synth_layouts[1].attributes,
            DRAW_INSTANCE_VERTEX_LAYOUT.attributes
        );
        assert_eq!(synth_layouts[2].stride, PREV_POSITION_VERTEX_LAYOUT.stride);
        assert_eq!(synth_layouts[2].step_mode, gpu::VertexStepMode::Vertex);
        assert_eq!(
            synth_layouts[2].attributes,
            PREV_POSITION_VERTEX_LAYOUT.attributes
        );

        let sys_inputs = [mk_input(0), mk_input(7), mk_input(8)];
        let sys_layouts =
            geometry_vertex_buffer_layouts("velocity_skinned_opaque", &sys_inputs, true, true);
        assert_eq!(sys_layouts.len(), 3);
        assert_eq!(sys_layouts[0].attributes, MESH_VERTEX_ATTRS_POS.as_slice());
        assert_eq!(
            sys_layouts[2].attributes,
            PREV_POSITION_VERTEX_LAYOUT.attributes
        );

        let device = FakeDevice::default_wgpu_like();
        let empty_layout = device.bind_group_layout(&[]).unwrap();
        let mut lib = ShaderLibraryV2::default();
        let vs_blob = lib.intern_blob(StageBlob::from_wgsl("@vertex fn vs() {}".into()));
        let fs_blob = lib.intern_blob(StageBlob::from_wgsl("@fragment fn fs() {}".into()));
        let mk_b = |group, binding, name: &str, kind, stages| Binding {
            group,
            binding,
            name: name.into(),
            kind,
            stages,
            minimum_size: None,
            fields: Vec::new(),
        };
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/shaders/skinned_cutout_wpo"),
            path: "assets/shaders/skinned_cutout_wpo.shader.toml".into(),
            name: "SkinnedCutoutWpo".into(),
            variants: vec![CompiledVariant {
                pass: "velocity_skinned".into(),
                role: "velocity_skinned_opaque".into(),
                variant_key_hash: 0,
                values: BTreeMap::new(),
                bindings: vec![
                    mk_b(
                        0,
                        0,
                        "geometry",
                        BindingKind::Uniform,
                        vec![Stage::Vertex, Stage::Fragment],
                    ),
                    mk_b(
                        1,
                        0,
                        "material_heap",
                        BindingKind::Storage { read_only: true },
                        vec![Stage::Vertex, Stage::Fragment],
                    ),
                    mk_b(
                        1,
                        1,
                        "albedo_map",
                        BindingKind::Texture2D,
                        vec![Stage::Fragment],
                    ),
                    mk_b(
                        2,
                        0,
                        "objects",
                        BindingKind::Storage { read_only: true },
                        vec![Stage::Vertex, Stage::Fragment],
                    ),
                ],
                stages: vec![
                    CompiledStageRef {
                        kind: Stage::Vertex,
                        entry: "falx_velocity_skinned_vs".into(),
                        blob_index: vs_blob,
                        constants: Vec::new(),
                        inputs: synth_inputs,
                        workgroup_size: [1, 1, 1],
                    },
                    CompiledStageRef {
                        kind: Stage::Fragment,
                        entry: "falx_velocity_fs".into(),
                        blob_index: fs_blob,
                        constants: Vec::new(),
                        inputs: Vec::new(),
                        workgroup_size: [1, 1, 1],
                    },
                ],
                capabilities: Default::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        });

        let shaders = PbrShaders::web(&lib);
        let mut cache = PipelineCache::new();
        let key = PipelineKey {
            shader_idx: 0,
            variant_idx: 0,
            color: Some(gfx::Format::Rgba16Float),
            depth: Some(gfx::Format::Depth32Float),
            samples: 1,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: true,
            depth_compare: gfx::DepthCompare::LessEqual,
            reuse_depth: false,
            stencil: StencilMode::None,
        };
        let pipe = cache
            .get_or_create(&device, shaders, key, &empty_layout)
            .unwrap();
        assert!(pipe.is_geometry);
        assert!(pipe.has_material_group);
        assert_eq!(pipe.object_group_kind, ObjectGroupKind::Minimal);
        assert!(pipe.uses_instance_slot1);
        assert!(pipe.uses_prev_vertex_slot2);
    }
}
