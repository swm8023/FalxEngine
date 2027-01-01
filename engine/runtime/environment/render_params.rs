//! Volume consumers for modular per-view post-processing and World render parameters.
//!
//! 7 quality/pipeline settings live on `RenderQualitySettings` (`settings/render.toml`).
//! The remaining 65 atmosphere and lens controls live in 8 independent Volume groups
//! (`fog`, `exposure`, `color_grading`, `bloom`, `dof`, `lens`, `ao`, `ssr`) that fall
//! back to their own `Definition` defaults without legacy `world.post_process` bridging.
use crate::{
    ecs::{Entity, Resource},
    environment::shader_globals::{SHADER_GLOBALS_GROUP, parse_shader_global_semantic},
    fileloader::{
        material_v2::ParamValue,
        uid::{AssetUid, builtin_uids},
    },
    foundation::{Error, Result, ViewId},
    scene::{GlobalRenderParams, World, components::PostProcessStack},
    volume::{
        Baseline, CompiledTable, Definition, FieldDefinition, GroupId, LinearColor, Operation,
        Slot, SlotValue, Snapshot, TypeKey, Value, ValueKind, VolumeConsumer, VolumeTarget,
        Volumes,
    },
};
use smallvec::SmallVec;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

mod post_process;
mod view;
pub use post_process::{
    PostAoSlots, PostBloomSlots, PostColorGradingSlots, PostDofSlots, PostExposureSlots,
    PostFogSlots, PostLensSlots, PostProcessSlots, PostProcessSnapshots, PostSsrSlots,
};
pub use view::{HistoryCompatibility, PostProcessAdjustment, ViewLimits, ViewPostProcess};

pub const POST_FOG: &str = "fog";
pub const POST_EXPOSURE: &str = "exposure";
pub const POST_COLOR_GRADING: &str = "color_grading";
pub const POST_BLOOM: &str = "bloom";
pub const POST_DOF: &str = "dof";
pub const POST_LENS: &str = "lens";
pub const POST_AO: &str = "ao";
pub const POST_SSR: &str = "ssr";
pub const POST_GROUPS: [&str; 8] = [
    POST_FOG,
    POST_EXPOSURE,
    POST_COLOR_GRADING,
    POST_BLOOM,
    POST_DOF,
    POST_LENS,
    POST_AO,
    POST_SSR,
];
pub const GLOBAL_RENDER_PARAMS: &str = "global_render_params";
pub const POST_CUSTOM: &str = "custom_post";
pub const MAX_VOLUME_CUSTOM_POST_SLOTS: usize = 4;

/// Active programmable `eval_post` custom post-process entry blended from Camera
/// `falx.post_process_stack` and/or Volume `custom_post`.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomPostEntry {
    pub material: AssetUid,
    pub weight: f32,
    pub param_overrides: Vec<(String, ParamValue)>,
}

pub fn is_post_process_group(name: &str) -> bool {
    POST_GROUPS.contains(&name) || name == POST_CUSTOM
}

/// Register these definitions alongside the other native types.
pub fn definitions() -> &'static [Definition; 10] {
    static DEFINITIONS: LazyLock<[Definition; 10]> = LazyLock::new(|| {
        [
            post_process::fog_definition(),
            post_process::exposure_definition(),
            post_process::color_grading_definition(),
            post_process::bloom_definition(),
            post_process::dof_definition(),
            post_process::lens_definition(),
            post_process::ao_definition(),
            post_process::ssr_definition(),
            global_definition(),
            post_custom_definition(),
        ]
    });
    &DEFINITIONS
}

/// Pass these declarations to `CompiledTable::compile_with_groups` even
/// when there are no Profiles in the project.
pub fn required_groups() -> [(&'static str, &'static TypeKey, u32); 10] {
    let defs = definitions();
    [
        (POST_FOG, &defs[0].key, defs[0].version),
        (POST_EXPOSURE, &defs[1].key, defs[1].version),
        (POST_COLOR_GRADING, &defs[2].key, defs[2].version),
        (POST_BLOOM, &defs[3].key, defs[3].version),
        (POST_DOF, &defs[4].key, defs[4].version),
        (POST_LENS, &defs[5].key, defs[5].version),
        (POST_AO, &defs[6].key, defs[6].version),
        (POST_SSR, &defs[7].key, defs[7].version),
        (GLOBAL_RENDER_PARAMS, &defs[8].key, defs[8].version),
        (POST_CUSTOM, &defs[9].key, defs[9].version),
    ]
}

fn field(key: &str, default: Value, semantic: &str, unit: &str) -> FieldDefinition {
    let mut field = FieldDefinition::new(key, default);
    field.display_name = key.replace('_', " ");
    field.semantic = semantic.into();
    field.unit = unit.into();
    if field.kind().linear() {
        field.operations.push(Operation::Lerp);
    }
    field
}

fn global_definition() -> Definition {
    let defaults = GlobalRenderParams::default();
    let wind = field(
        "wind",
        Value::Vec4(defaults.wind),
        "wind_direction_strength",
        "",
    );
    let mut blend = field(
        "baked_lighting_blend",
        Value::Float(defaults.baked_lighting_blend),
        "blend_weight",
        "",
    );
    blend.min = Some(0.);
    blend.max = Some(1.);
    Definition {
        key: TypeKey::Native("engine.global_render_params".into()),
        version: 1,
        display_name: "Global render parameters".into(),
        fields: vec![wind, blend],
    }
}

fn custom_post_slot_prefix(index: usize) -> String {
    if index == 0 {
        String::new()
    } else {
        format!("slot{index}_")
    }
}

fn post_custom_definition() -> Definition {
    let mut fields = Vec::with_capacity(MAX_VOLUME_CUSTOM_POST_SLOTS * 6);
    for i in 0..MAX_VOLUME_CUSTOM_POST_SLOTS {
        let p = custom_post_slot_prefix(i);
        let mat = field(
            &format!("{p}material"),
            Value::Resource(builtin_uids::default_material()),
            "post_material",
            "",
        );
        let mut weight = field(&format!("{p}weight"), Value::Float(0.0), "blend_weight", "");
        weight.min = Some(0.0);
        weight.max = Some(1.0);
        let tint_override = field(
            &format!("{p}tint_override"),
            Value::Bool(false),
            "override_toggle",
            "",
        );
        let tint = field(
            &format!("{p}tint"),
            Value::Color([1.0, 1.0, 1.0]),
            "linear_color",
            "",
        );
        let intensity_override = field(
            &format!("{p}intensity_override"),
            Value::Bool(false),
            "override_toggle",
            "",
        );
        let mut intensity = field(
            &format!("{p}intensity"),
            Value::Float(1.0),
            "intensity",
            "",
        );
        intensity.min = Some(0.0);
        intensity.max = Some(4.0);
        fields.extend([
            mat,
            weight,
            tint_override,
            tint,
            intensity_override,
            intensity,
        ]);
    }
    Definition {
        key: TypeKey::Native("engine.post_custom".into()),
        version: 1,
        display_name: "Custom Post-Process".into(),
        fields,
    }
}

#[derive(Debug)]
struct CustomPostSlotRef {
    material: Slot<AssetUid>,
    weight: Slot<f32>,
    tint_override: Slot<bool>,
    tint: Slot<LinearColor>,
    intensity_override: Slot<bool>,
    intensity: Slot<f32>,
}

#[derive(Debug)]
pub struct PostCustomSlots {
    group: GroupId,
    slots: Vec<CustomPostSlotRef>,
}

impl PostCustomSlots {
    pub fn new(table: &CompiledTable) -> Result<Self> {
        let _ = defaults_for(table, POST_CUSTOM, &definitions()[9])?;
        let group = table.group_id(POST_CUSTOM)?;
        let mut slots = Vec::with_capacity(MAX_VOLUME_CUSTOM_POST_SLOTS);
        for i in 0..MAX_VOLUME_CUSTOM_POST_SLOTS {
            let p = custom_post_slot_prefix(i);
            slots.push(CustomPostSlotRef {
                material: table.slot(POST_CUSTOM, &format!("{p}material"))?,
                weight: table.slot(POST_CUSTOM, &format!("{p}weight"))?,
                tint_override: table.slot(POST_CUSTOM, &format!("{p}tint_override"))?,
                tint: table.slot(POST_CUSTOM, &format!("{p}tint"))?,
                intensity_override: table.slot(POST_CUSTOM, &format!("{p}intensity_override"))?,
                intensity: table.slot(POST_CUSTOM, &format!("{p}intensity"))?,
            });
        }
        Ok(Self { group, slots })
    }

    pub fn group_id(&self) -> GroupId {
        self.group
    }

    pub fn extract(&self, sample: &Snapshot) -> Result<Vec<CustomPostEntry>> {
        let mut out = Vec::new();
        for (i, slot) in self.slots.iter().enumerate() {
            let mat = read(sample, slot.material, "custom_post.material")?;
            let weight = read(sample, slot.weight, "custom_post.weight")?;
            if mat.is_nil()
                || mat == builtin_uids::default_material()
                || !weight.is_finite()
                || weight <= 0.0
            {
                continue;
            }
            let mut param_overrides = Vec::new();
            if read(sample, slot.tint_override, &format!("slot{i}.tint_override"))? {
                let c = read(sample, slot.tint, &format!("slot{i}.tint"))?.0;
                param_overrides.push(("tint".to_owned(), ParamValue::Vec4([c[0], c[1], c[2], 1.0])));
            }
            if read(
                sample,
                slot.intensity_override,
                &format!("slot{i}.intensity_override"),
            )? {
                let v = read(sample, slot.intensity, &format!("slot{i}.intensity"))?;
                param_overrides.push(("intensity".to_owned(), ParamValue::F32(v)));
            }
            out.push(CustomPostEntry {
                material: mat,
                weight: weight.clamp(0.0, 1.0),
                param_overrides,
            });
        }
        Ok(out)
    }
}

#[derive(Debug)]
enum ShaderGlobalSlotKind {
    F32(Slot<f32>),
    Vec2(Slot<[f32; 2]>),
    Vec3(Slot<[f32; 3]>),
    Vec4(Slot<[f32; 4]>),
    Color(Slot<LinearColor>),
}

#[derive(Debug)]
struct ShaderGlobalFieldSlot {
    key: String,
    slot_idx: usize,
    lanes: [usize; 4],
    count: usize,
    kind: ShaderGlobalSlotKind,
}

#[derive(Debug)]
pub struct ShaderGlobalSlots {
    group: GroupId,
    fields: Vec<ShaderGlobalFieldSlot>,
}

impl ShaderGlobalSlots {
    pub fn try_new(table: &CompiledTable) -> Result<Option<Self>> {
        let Ok(group) = table.group_id(SHADER_GLOBALS_GROUP) else {
            return Ok(None);
        };
        let def = table.group_definition(SHADER_GLOBALS_GROUP)?;
        let mut fields = Vec::with_capacity(def.fields.len());
        for f in &def.fields {
            let Some((slot_idx, lanes, count)) = parse_shader_global_semantic(&f.semantic) else {
                continue;
            };
            let kind = match f.kind() {
                ValueKind::Float => {
                    ShaderGlobalSlotKind::F32(table.slot(SHADER_GLOBALS_GROUP, &f.key)?)
                }
                ValueKind::Vec2 => {
                    ShaderGlobalSlotKind::Vec2(table.slot(SHADER_GLOBALS_GROUP, &f.key)?)
                }
                ValueKind::Vec3 => {
                    ShaderGlobalSlotKind::Vec3(table.slot(SHADER_GLOBALS_GROUP, &f.key)?)
                }
                ValueKind::Vec4 => {
                    ShaderGlobalSlotKind::Vec4(table.slot(SHADER_GLOBALS_GROUP, &f.key)?)
                }
                ValueKind::Color => {
                    ShaderGlobalSlotKind::Color(table.slot(SHADER_GLOBALS_GROUP, &f.key)?)
                }
                _ => continue,
            };
            fields.push(ShaderGlobalFieldSlot {
                key: f.key.clone(),
                slot_idx,
                lanes,
                count,
                kind,
            });
        }
        Ok(Some(Self { group, fields }))
    }

    pub fn group_id(&self) -> GroupId {
        self.group
    }

    pub fn apply(&self, sample: &Snapshot, custom: &mut [[f32; 4]; 8]) -> Result<()> {
        for f in &self.fields {
            let dst = &mut custom[f.slot_idx];
            match f.kind {
                ShaderGlobalSlotKind::F32(s) => {
                    let v = read(sample, s, &f.key)?;
                    if f.count >= 1 {
                        dst[f.lanes[0]] = v;
                    }
                }
                ShaderGlobalSlotKind::Vec2(s) => {
                    let v = read(sample, s, &f.key)?;
                    for i in 0..f.count.min(2) {
                        dst[f.lanes[i]] = v[i];
                    }
                }
                ShaderGlobalSlotKind::Vec3(s) => {
                    let v = read(sample, s, &f.key)?;
                    for i in 0..f.count.min(3) {
                        dst[f.lanes[i]] = v[i];
                    }
                }
                ShaderGlobalSlotKind::Vec4(s) => {
                    let v = read(sample, s, &f.key)?;
                    for i in 0..f.count.min(4) {
                        dst[f.lanes[i]] = v[i];
                    }
                }
                ShaderGlobalSlotKind::Color(s) => {
                    let v = read(sample, s, &f.key)?.0;
                    for i in 0..f.count.min(3) {
                        dst[f.lanes[i]] = v[i];
                    }
                }
            }
        }
        Ok(())
    }
}

fn defaults_for(table: &CompiledTable, name: &str, expected: &Definition) -> Result<Baseline> {
    let def = table.group_definition(name)?;
    if def.key != expected.key || def.version != expected.version {
        return Err(Error(format!(
            "incompatible render parameter group '{name}'"
        )));
    }
    table.baseline(name)
}

fn read<T: SlotValue>(sample: &Snapshot, slot: Slot<T>, key: &str) -> Result<T> {
    sample.read(slot).ok_or_else(|| {
        Error(format!(
            "stale or incompatible render parameter sample for '{key}'"
        ))
    })
}

/// The four components of wind are direction.xyz and strength. Keep the
/// authored vector intact, including the length of the direction.
#[derive(Debug)]
pub struct GlobalRenderSlots {
    defaults: Baseline,
    pub wind: Slot<[f32; 4]>,
    pub baked_lighting_blend: Slot<f32>,
}

impl GlobalRenderSlots {
    pub fn new(table: &CompiledTable) -> Result<Self> {
        Ok(Self {
            defaults: defaults_for(table, GLOBAL_RENDER_PARAMS, &definitions()[8])?,
            wind: table.slot(GLOBAL_RENDER_PARAMS, "wind")?,
            baked_lighting_blend: table.slot(GLOBAL_RENDER_PARAMS, "baked_lighting_blend")?,
        })
    }

    pub fn baseline(&self, params: &GlobalRenderParams) -> Result<Baseline> {
        let mut base = self.defaults.clone();
        base.set(self.wind, params.wind)?;
        base.set(
            self.baked_lighting_blend,
            GlobalRenderParams::bounded_lighting_blend(params.baked_lighting_blend),
        )?;
        Ok(base)
    }

    pub fn extract(
        &self,
        params: &GlobalRenderParams,
        sample: &Snapshot,
    ) -> Result<GlobalRenderParams> {
        Ok(GlobalRenderParams {
            wind: read(sample, self.wind, "wind")?,
            baked_lighting_blend: GlobalRenderParams::bounded_lighting_blend(read(
                sample,
                self.baked_lighting_blend,
                "baked_lighting_blend",
            )?),
            ..*params
        })
    }
}

#[derive(Resource, Default)]
struct RenderParamsCache {
    generation: u64,
    post_slots: Option<Arc<PostProcessSlots>>,
    global_slots: Option<Arc<GlobalRenderSlots>>,
    post_custom_slots: Option<Arc<PostCustomSlots>>,
    shader_global_slots: Option<Arc<ShaderGlobalSlots>>,
    effective_globals: Option<GlobalRenderParams>,
}

#[derive(Default)]
struct RenderParamsConsumer {
    generation: u64,
    post_slots: Option<Arc<PostProcessSlots>>,
    global_slots: Option<Arc<GlobalRenderSlots>>,
    post_custom_slots: Option<Arc<PostCustomSlots>>,
    shader_global_slots: Option<Arc<ShaderGlobalSlots>>,
    last_globals: Option<GlobalRenderParams>,
}

impl RenderParamsConsumer {
    fn ensure_slots(&mut self, table: &CompiledTable) -> Result<()> {
        if self.generation != table.generation()
            || self.post_slots.is_none()
            || self.global_slots.is_none()
            || self.post_custom_slots.is_none()
        {
            self.post_slots = Some(Arc::new(PostProcessSlots::new(table)?));
            self.global_slots = Some(Arc::new(GlobalRenderSlots::new(table)?));
            self.post_custom_slots = Some(Arc::new(PostCustomSlots::new(table)?));
            self.shader_global_slots = ShaderGlobalSlots::try_new(table)?.map(Arc::new);
            self.generation = table.generation();
            self.last_globals = None;
        }
        Ok(())
    }
}

impl VolumeConsumer for RenderParamsConsumer {
    fn validate_table(&self, table: &CompiledTable) -> Result<()> {
        PostProcessSlots::new(table)?;
        GlobalRenderSlots::new(table)?;
        PostCustomSlots::new(table)?;
        let _ = ShaderGlobalSlots::try_new(table)?;
        Ok(())
    }

    fn view_groups(&self, table: &CompiledTable, out: &mut SmallVec<[GroupId; 16]>) {
        if let Some(slots) = &self.post_slots
            && self.generation == table.generation()
        {
            out.extend_from_slice(&slots.group_ids());
            if let Some(global) = &self.global_slots {
                out.push(global.wind.group());
            }
            if let Some(custom) = &self.post_custom_slots {
                out.push(custom.group_id());
            }
            if let Some(sg) = &self.shader_global_slots {
                out.push(sg.group_id());
            }
            return;
        }
        for name in POST_GROUPS
            .iter()
            .copied()
            .chain([GLOBAL_RENDER_PARAMS, POST_CUSTOM, SHADER_GLOBALS_GROUP])
        {
            if let Ok(group) = table.group_id(name) {
                out.push(group);
            }
        }
    }

    fn sync_baselines(
        &mut self,
        world: &World,
        table: &CompiledTable,
        table_changed: bool,
        bases: &mut [Baseline],
        diagnostics: &mut Vec<String>,
    ) -> bool {
        if let Err(e) = self.ensure_slots(table) {
            diagnostics.push(e.0);
            return false;
        }
        // Only global_render_params bridges world.global_params. The modular
        // post-process groups, custom_post, and shader_globals start from their Definition defaults.
        if table_changed || self.last_globals != Some(world.global_params) {
            self.last_globals = Some(world.global_params);
            if let Some(slots) = &self.global_slots {
                match slots.baseline(&world.global_params) {
                    Ok(b) => bases[slots.wind.group().index()] = b,
                    Err(e) => diagnostics.push(e.0),
                }
            }
            return true;
        }
        false
    }

    fn on_published(
        &mut self,
        world: &mut World,
        table: &CompiledTable,
        results: &HashMap<(VolumeTarget, GroupId), Arc<Snapshot>>,
        diagnostics: &mut Vec<String>,
    ) {
        let mut effective_globals = self
            .global_slots
            .as_ref()
            .and_then(|slots| {
                results
                    .get(&(VolumeTarget::World, slots.wind.group()))
                    .map(|sample| slots.extract(&world.global_params, sample))
            })
            .transpose()
            .unwrap_or_else(|e| {
                diagnostics.push(e.0);
                None
            });
        if let Some(sg_slots) = &self.shader_global_slots
            && let Some(sample) = results.get(&(VolumeTarget::World, sg_slots.group_id()))
        {
            let mut params = effective_globals.unwrap_or(world.global_params);
            if let Err(e) = sg_slots.apply(sample, &mut params.custom) {
                diagnostics.push(e.0);
            } else {
                effective_globals = Some(params);
            }
        }
        if world.ecs.get_resource::<RenderParamsCache>().is_none() {
            world.ecs.init_resource::<RenderParamsCache>();
        }
        let mut cache = world.ecs.resource_mut::<RenderParamsCache>();
        if cache.generation != table.generation() {
            cache.generation = table.generation();
            cache.post_slots = self.post_slots.clone();
            cache.global_slots = self.global_slots.clone();
            cache.post_custom_slots = self.post_custom_slots.clone();
            cache.shader_global_slots = self.shader_global_slots.clone();
        }
        cache.effective_globals = effective_globals;
    }

    fn on_reset(&mut self, world: &mut World) {
        self.generation = 0;
        self.post_slots = None;
        self.global_slots = None;
        self.post_custom_slots = None;
        self.shader_global_slots = None;
        self.last_globals = None;
        if let Some(mut cache) = world.ecs.get_resource_mut::<RenderParamsCache>() {
            *cache = RenderParamsCache::default();
        }
    }
}

pub(crate) fn register_consumers(volumes: &mut Volumes) {
    volumes.register_consumer(RenderParamsConsumer::default());
}

impl World {
    /// Renderer adapter. Assembles `RenderQualitySettings` + all 8 modular post-process
    /// Volume groups and applies `ViewLimits` exactly once at extraction.
    pub fn volume_post_process(
        &self,
        view: ViewId,
        camera: Entity,
        limits: ViewLimits,
    ) -> Result<Option<ViewPostProcess>> {
        let volumes = self.volumes();
        let Some(cache) = self.ecs.get_resource::<RenderParamsCache>() else {
            return Ok(None);
        };
        let Some(slots) = cache.post_slots.as_ref() else {
            return Ok(None);
        };
        let Some(h) = self.entity_handle(camera) else {
            return Ok(None);
        };
        let target = VolumeTarget::View(view, h);
        let Some(snapshots) =
            PostProcessSnapshots::from_lookup(slots, |group| volumes.snapshot(target, group))
        else {
            return Ok(None);
        };
        slots
            .extract(&self.post_process, snapshots, limits)
            .map(Some)
    }

    /// Evaluates `global_render_params` and optional project `shader_globals` per-view via
    /// `VolumeTarget::View` (falling back to `VolumeTarget::World` / `self.global_params`).
    pub fn volume_global_params(&self, view: ViewId, camera: Entity) -> Result<GlobalRenderParams> {
        let mut params = self.effective_global_params();
        let Some(cache) = self.ecs.get_resource::<RenderParamsCache>() else {
            return Ok(params);
        };
        let Some(h) = self.entity_handle(camera) else {
            return Ok(params);
        };
        let volumes = self.volumes();
        let target = VolumeTarget::View(view, h);
        if let Some(slots) = cache.global_slots.as_ref()
            && let Some(sample) = volumes.snapshot(target, slots.wind.group())
        {
            params = slots.extract(&params, sample)?;
        }
        if let Some(sg_slots) = cache.shader_global_slots.as_ref()
            && let Some(sample) = volumes
                .snapshot(target, sg_slots.group_id())
                .or_else(|| volumes.snapshot(VolumeTarget::World, sg_slots.group_id()))
        {
            sg_slots.apply(sample, &mut params.custom)?;
        }
        Ok(params)
    }

    /// Collects and blends active custom `eval_post` entries for `camera` from both its
    /// `falx.post_process_stack` component and `VolumeTarget::View` `custom_post` Volume group.
    pub fn volume_custom_post(&self, view: ViewId, camera: Entity) -> Result<Vec<CustomPostEntry>> {
        let mut out: Vec<CustomPostEntry> = Vec::new();
        if let Some(stack) = self.ecs.get::<PostProcessStack>(camera) {
            for entry in &stack.entries {
                if !entry.enabled || entry.material.is_nil() || !entry.weight.is_finite() || entry.weight <= 0.0 {
                    continue;
                }
                let weight = entry.weight.clamp(0.0, 1.0);
                if let Some(existing) = out.iter_mut().find(|e| e.material == entry.material) {
                    existing.weight = existing.weight.max(weight);
                } else {
                    out.push(CustomPostEntry {
                        material: entry.material,
                        weight,
                        param_overrides: Vec::new(),
                    });
                }
            }
        }
        if let Some(cache) = self.ecs.get_resource::<RenderParamsCache>()
            && let Some(slots) = cache.post_custom_slots.as_ref()
            && let Some(h) = self.entity_handle(camera)
            && let Some(sample) = self.volumes().snapshot(VolumeTarget::View(view, h), slots.group_id())
        {
            for vol_entry in slots.extract(sample)? {
                if let Some(existing) = out.iter_mut().find(|e| e.material == vol_entry.material) {
                    existing.weight = existing.weight.max(vol_entry.weight);
                    for (k, v) in vol_entry.param_overrides {
                        if let Some(pair) = existing.param_overrides.iter_mut().find(|(ek, _)| *ek == k) {
                            pair.1 = v;
                        } else {
                            existing.param_overrides.push((k, v));
                        }
                    }
                } else {
                    out.push(vol_entry);
                }
            }
        }
        Ok(out)
    }

    pub fn effective_global_params(&self) -> GlobalRenderParams {
        self.ecs
            .get_resource::<RenderParamsCache>()
            .and_then(|c| c.effective_globals)
            .unwrap_or(self.global_params)
    }
}

#[cfg(test)]
mod tests;
