//! Volume consumers for modular per-view post-processing and World render parameters.
//!
//! 7 quality/pipeline settings live on `RenderQualitySettings` (`settings/render.toml`).
//! The remaining 65 atmosphere and lens controls live in 8 independent Volume groups
//! (`fog`, `exposure`, `color_grading`, `bloom`, `dof`, `lens`, `ao`, `ssr`) that fall
//! back to their own `Definition` defaults without legacy `world.post_process` bridging.
use crate::{
    ecs::{Entity, Resource},
    foundation::{Error, Result, ViewId},
    scene::{GlobalRenderParams, World},
    volume::{
        Baseline, CompiledTable, Definition, FieldDefinition, GroupId, Operation, Slot, SlotValue,
        Snapshot, TypeKey, Value, VolumeConsumer, VolumeTarget, Volumes,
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

pub fn is_post_process_group(name: &str) -> bool {
    POST_GROUPS.contains(&name)
}

/// Register these definitions alongside the other native types.
pub fn definitions() -> &'static [Definition; 9] {
    static DEFINITIONS: LazyLock<[Definition; 9]> = LazyLock::new(|| {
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
        ]
    });
    &DEFINITIONS
}

/// Pass these declarations to `CompiledTable::compile_with_groups` even
/// when there are no Profiles in the project.
pub fn required_groups() -> [(&'static str, &'static TypeKey, u32); 9] {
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
    effective_globals: Option<GlobalRenderParams>,
}

#[derive(Default)]
struct RenderParamsConsumer {
    generation: u64,
    post_slots: Option<Arc<PostProcessSlots>>,
    global_slots: Option<Arc<GlobalRenderSlots>>,
    last_globals: Option<GlobalRenderParams>,
}

impl RenderParamsConsumer {
    fn ensure_slots(&mut self, table: &CompiledTable) -> Result<()> {
        if self.generation != table.generation()
            || self.post_slots.is_none()
            || self.global_slots.is_none()
        {
            self.post_slots = Some(Arc::new(PostProcessSlots::new(table)?));
            self.global_slots = Some(Arc::new(GlobalRenderSlots::new(table)?));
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
        Ok(())
    }

    fn view_groups(&self, table: &CompiledTable, out: &mut SmallVec<[GroupId; 16]>) {
        if let Some(slots) = &self.post_slots
            && self.generation == table.generation()
        {
            out.extend_from_slice(&slots.group_ids());
            return;
        }
        for name in POST_GROUPS {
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
        // Only global_render_params bridges world.global_params. The 8 modular
        // post-process groups always start from their Definition defaults.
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
        let effective_globals = self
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
        if world.ecs.get_resource::<RenderParamsCache>().is_none() {
            world.ecs.init_resource::<RenderParamsCache>();
        }
        let mut cache = world.ecs.resource_mut::<RenderParamsCache>();
        if cache.generation != table.generation() {
            cache.generation = table.generation();
            cache.post_slots = self.post_slots.clone();
        }
        cache.effective_globals = effective_globals;
    }

    fn on_reset(&mut self, world: &mut World) {
        self.generation = 0;
        self.post_slots = None;
        self.global_slots = None;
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

    pub fn effective_global_params(&self) -> GlobalRenderParams {
        self.ecs
            .get_resource::<RenderParamsCache>()
            .and_then(|c| c.effective_globals)
            .unwrap_or(self.global_params)
    }
}

#[cfg(test)]
mod tests;
