//! Volume consumers for per-view post-processing and World render parameters.
//!
//! Resolve the two slot sets once per table generation. Build baselines from
//! the current World settings (including edits made by gameplay), and feed them
//! to the regular evaluator. Extraction only returns copies for the renderer.
use crate::{
    ecs::{Entity, Resource},
    foundation::{Error, Result, ViewId},
    render::PostProcessSettings,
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
pub use post_process::PostProcessSlots;
pub use view::{HistoryCompatibility, PostProcessAdjustment, ViewLimits, ViewPostProcess};

pub const POST_PROCESS: &str = "post_process";
pub const GLOBAL_RENDER_PARAMS: &str = "global_render_params";

/// Register these definitions alongside the other native types.
pub fn definitions() -> &'static [Definition; 2] {
    static DEFINITIONS: LazyLock<[Definition; 2]> =
        LazyLock::new(|| [post_process::definition(), global_definition()]);
    &DEFINITIONS
}

/// Pass these declarations to `CompiledTable::compile_with_groups` even
/// when there are no Profiles in the project.
pub fn required_groups() -> [(&'static str, &'static TypeKey, u32); 2] {
    let [post, globals] = definitions();
    [
        (POST_PROCESS, &post.key, post.version),
        (GLOBAL_RENDER_PARAMS, &globals.key, globals.version),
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
            defaults: defaults_for(table, GLOBAL_RENDER_PARAMS, &definitions()[1])?,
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
    post_baseline: PostProcessSettings,
    effective_globals: Option<GlobalRenderParams>,
}

#[derive(Default)]
struct RenderParamsConsumer {
    generation: u64,
    post_slots: Option<Arc<PostProcessSlots>>,
    global_slots: Option<Arc<GlobalRenderSlots>>,
    last_post: Option<PostProcessSettings>,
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
            self.last_post = None;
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
        if let Ok(group) = table.group_id(POST_PROCESS) {
            out.push(group);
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
        let mut changed = false;
        if table_changed || self.last_post != Some(world.post_process) {
            self.last_post = Some(world.post_process);
            if let Some(slots) = &self.post_slots {
                match slots.baseline(&world.post_process) {
                    Ok(b) => bases[slots.fog.group().index()] = b,
                    Err(e) => diagnostics.push(e.0),
                }
            }
            changed = true;
        }
        if table_changed || self.last_globals != Some(world.global_params) {
            self.last_globals = Some(world.global_params);
            if let Some(slots) = &self.global_slots {
                match slots.baseline(&world.global_params) {
                    Ok(b) => bases[slots.wind.group().index()] = b,
                    Err(e) => diagnostics.push(e.0),
                }
            }
            changed = true;
        }
        changed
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
        cache.post_baseline = world.post_process;
        cache.effective_globals = effective_globals;
    }

    fn on_reset(&mut self, world: &mut World) {
        self.generation = 0;
        self.post_slots = None;
        self.global_slots = None;
        self.last_post = None;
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
    /// Renderer adapter. Supply the actual limits exactly once at extraction.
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
        volumes
            .snapshot(target, slots.fog.group())
            .map(|sample| slots.extract(&cache.post_baseline, sample, limits))
            .transpose()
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
