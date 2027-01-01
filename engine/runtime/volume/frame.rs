//! Per-World integration. The frame schedule owns the only time and publication
//! boundaries. Consumers and debuggers never touch streaming or concrete targets.
use super::{
    AffineSample, Baseline, CompiledTable, FrameInvalidation, GroupId, Slot, SlotSnapshot,
    SlotValue, Snapshot, VolumeCommands, VolumeStats, VolumeTarget, VolumeTrace,
    assets::{Assets, Slots},
    commands::Layers,
    sampling::{Base, Cache, Inputs},
};
use crate::{
    binding::{
        self, BindingSampler, BindingTarget, ExecutionContext, Graph, SlotSampleRequest,
        TargetRegistry,
    },
    ecs::{EcsWorld, Entity, Mut, Resource, WorldInstanceId},
    environment::{EnvironmentSettings, WeatherState, WeatherWeights, WorldClock},
    fileloader::volume::VolumeGeneration,
    foundation::{Error, Result, ensure},
    residency::AssetLifecycleManager,
    scene::{
        AssetStore, EntityHandle, VolumeListener, VolumeSamplePoint, World,
        streaming::volume::Index,
    },
};
use glam::Vec3;
use smallvec::SmallVec;
use std::{collections::HashMap, sync::Arc};

/// Generic consumer hook so engine subsystems (such as render parameters) can validate
/// tables, register view-scoped groups, sync custom baselines, and observe published
/// snapshots without coupling `engine/runtime/volume/` to concrete subsystems.
pub trait VolumeConsumer: Send + Sync {
    fn validate_table(&self, _table: &CompiledTable) -> Result<()> {
        Ok(())
    }

    fn view_groups(&self, _table: &CompiledTable, _out: &mut SmallVec<[GroupId; 16]>) {}

    fn sync_baselines(
        &mut self,
        _world: &World,
        _table: &CompiledTable,
        _table_changed: bool,
        _bases: &mut [Baseline],
        _diagnostics: &mut Vec<String>,
    ) -> bool {
        false
    }

    fn on_published(
        &mut self,
        _world: &mut World,
        _table: &CompiledTable,
        _results: &HashMap<(VolumeTarget, GroupId), Arc<Snapshot>>,
        _diagnostics: &mut Vec<String>,
    ) {
    }

    fn on_reset(&mut self, _world: &mut World) {}
}

#[derive(Resource, Default)]
pub struct Volumes {
    assets: Option<Assets>,
    graph: Graph,
    targets: TargetRegistry,
    consumers: Vec<Box<dyn VolumeConsumer>>,
    index: Index,
    cache: Cache,
    layers: Layers,
    revision: u64,
    hour: f64,
    weather: Option<WeatherWeights>,
    weather_variants_key: (u64, u64),
    weather_variants: Vec<bool>,
    dt: f64,
    bases: Vec<Baseline>,
    points: HashMap<VolumeTarget, VolumeSamplePoint>,
    results: HashMap<(VolumeTarget, GroupId), Arc<Snapshot>>,
    requests_scratch: Vec<(VolumeTarget, GroupId)>,
    pub stats: VolumeStats,
    pub diagnostics: Vec<String>,
    pub committed: Vec<(&'static str, Entity)>,
}

pub(crate) fn init(ecs: &mut EcsWorld, instance: WorldInstanceId) {
    let (clock, weather) = EnvironmentSettings::default().build().unwrap();
    ecs.insert_resource(clock);
    ecs.insert_resource(weather);
    ecs.insert_resource(VolumeCommands::new(instance));
    ecs.init_resource::<binding::Changes>();
    ecs.insert_resource(Volumes::default());
}

/// Called once, just after installing the root records, never on a sublevel mount.
pub(crate) fn init_root(world: &mut World) -> Result<()> {
    let mut settings = world
        .source_id_to_entity
        .values()
        .filter_map(|&e| world.ecs.get::<EnvironmentSettings>(e));
    if let Some(initial) = settings.next() {
        ensure(
            settings.next().is_none(),
            "duplicate root environment settings",
        )?;
        let (clock, weather) = initial.build()?;
        world.ecs.insert_resource(clock);
        world.ecs.insert_resource(weather);
    }
    Ok(())
}

pub(crate) fn release(ecs: &mut EcsWorld, life: &mut AssetLifecycleManager) {
    if let Some(assets) = &mut ecs.resource_mut::<Volumes>().assets {
        assets.clear(life);
    }
}

/// Initial mounts publish a zero-delta baseline before the first Play tick.
/// Map transitions attach the same registry just before retain_root_files.
pub(crate) fn install_gameplay(
    world: &mut World,
    store: &AssetStore,
    life: &mut AssetLifecycleManager,
    registry: &crate::fileloader::volume::VolumeRegistry,
) -> Result<()> {
    world.volume_commands().set_registry(registry.clone())?;
    if world.volumes().assets.is_some() {
        world.ecs.resource_mut::<Volumes>().dt = 0.;
        publish(world, store, life);
    }
    Ok(())
}

pub(crate) fn retire_gameplay(
    world: &mut World,
    store: &AssetStore,
    life: &mut AssetLifecycleManager,
    generation: u64,
    custom: bool,
) {
    if !world.volume_commands().retire(generation, custom) {
        return;
    }
    if custom {
        // Unlike a failed hot reload, module retirement must not fall back to
        // a table still containing the outgoing project's types or programs.
        release(&mut world.ecs, life);
        let (mut graph, mut targets, mut consumers) = {
            let mut v = world.ecs.resource_mut::<Volumes>();
            (
                std::mem::take(&mut v.graph),
                std::mem::take(&mut v.targets),
                std::mem::take(&mut v.consumers),
            )
        };
        graph.retire(world, &mut targets);
        for consumer in &mut consumers {
            consumer.on_reset(world);
        }
        world.ecs.insert_resource(Volumes {
            graph,
            targets,
            consumers,
            ..Default::default()
        });
    }
    world.ecs.resource_mut::<Volumes>().dt = 0.;
    publish(world, store, life);
}

impl World {
    pub fn volumes(&self) -> &Volumes {
        self.ecs.resource::<Volumes>()
    }
    pub fn volume_commands(&mut self) -> Mut<'_, VolumeCommands> {
        self.ecs.resource_mut::<VolumeCommands>()
    }

    pub fn register_volume_target<C: BindingTarget>(&mut self) {
        self.ecs
            .resource_mut::<Volumes>()
            .targets
            .register::<C>();
    }

    pub fn register_volume_consumer(&mut self, consumer: impl VolumeConsumer + 'static) {
        self.ecs
            .resource_mut::<Volumes>()
            .register_consumer(consumer);
    }

    pub fn volume_listener_point(&self, target: EntityHandle) -> Option<VolumeSamplePoint> {
        let mode = self
            .volumes()
            .targets
            .default_sample_mode(&self.ecs, target.entity);
        self.volume_listener_point_with(target, mode)
    }

    /// Prefer the published consumer point. An unrequested entity can still
    /// be inspected without scheduling a group or changing residency.
    pub fn volume_entity_point(&self, target: EntityHandle) -> Option<VolumeSamplePoint> {
        self.volumes()
            .point(VolumeTarget::Entity(target))
            .or_else(|| self.volume_listener_point(target))
    }

    /// World sampling is a location choice, not a change of override scope.
    pub fn trace_volume_entity(&self, target: EntityHandle, group: GroupId) -> Result<VolumeTrace> {
        self.trace_volume_entity_slot(target, group, None)
    }

    pub fn trace_volume_entity_slot(
        &self,
        target: EntityHandle,
        group: GroupId,
        slot: Option<usize>,
    ) -> Result<VolumeTrace> {
        let point = self
            .volume_entity_point(target)
            .ok_or_else(|| Error("inactive listener".into()))?;
        self.volumes()
            .trace_point(VolumeTarget::Entity(target), point, group, slot)
    }

    /// Use the graph's actual sample when installed. For waiting or disabled
    /// declarations only resolve already active entities, relative to the owner.
    pub fn volume_declaration_sample(
        &self,
        owner: EntityHandle,
        index: usize,
    ) -> Option<(Entity, VolumeSamplePoint)> {
        let entity = self.resolve_entity(owner)?;
        let declaration = self
            .ecs
            .get::<binding::VolumeBinding>(entity)?
            .declarations
            .get(index)?;
        let target = self.resolve_soft_entity(owner, &declaration.target)?;
        let point = self
            .volumes()
            .graph
            .declaration_point(target.entity, binding::BindingOwner { entity, index })
            .or_else(|| match &declaration.sampling {
                Some(listener) => self.volume_sample_point_for(owner, target, listener),
                None => self.volume_entity_point(target),
            })?;
        Some((target.entity, point))
    }

    /// Inspect the selected component and its installed bindings using the
    /// published spatial inputs.
    pub fn trace_volume_binding<C: BindingTarget>(
        &self,
        entity: Entity,
    ) -> Result<Vec<BindingTrace>> {
        let state = self.volumes();
        let inputs = state.inputs()?;
        let Some(bound) = self.ecs.get::<binding::Bound<C>>(entity) else {
            return Ok(Vec::new());
        };
        let base = self
            .ecs
            .get::<C>(entity)
            .ok_or_else(|| Error("missing binding target".into()))?;
        let target = VolumeTarget::Entity(self.entity_handle(entity).unwrap());
        let mut fields = Vec::new();
        bound.inspect(entity, base, |r| {
            let point = state
                .graph
                .point(entity, r.sample)
                .ok_or_else(|| Error("expired binding route".into()))?;
            let trace = inputs.trace_slot(target, point, r.baseline, Some(r.slot.index))?;
            let sample = Arc::new(trace.sample.clone());
            fields.push(BindingTrace {
                owners: r.owners.to_vec(),
                operation: r.operation,
                weight: r.weight,
                slot: r.slot,
                field: r.field.key,
                trace,
            });
            Ok(sample)
        })?;
        Ok(fields)
    }
}

#[derive(Debug)]
pub struct BindingTrace {
    pub owners: Vec<binding::BindingOwner>,
    pub operation: super::Operation,
    pub weight: f32,
    pub slot: Slot<super::Value>,
    pub field: &'static str,
    pub trace: VolumeTrace,
}

fn world_point() -> VolumeSamplePoint {
    VolumeSamplePoint {
        position: None,
        source: None,
        layer_mask: u32::MAX,
        fallback: None,
    }
}

impl Volumes {
    pub(crate) fn targets_mut(&mut self) -> &mut TargetRegistry {
        &mut self.targets
    }

    pub fn register_consumer(&mut self, consumer: impl VolumeConsumer + 'static) {
        self.consumers.push(Box::new(consumer));
    }

    fn generation(&self) -> Option<&VolumeGeneration<Slots>> {
        self.assets.as_ref()?.loader.active()
    }

    pub fn required_ready(&self) -> bool {
        self.assets
            .as_ref()
            .is_some_and(|a| a.loader.required_ready())
    }

    pub fn table(&self) -> Option<&CompiledTable> {
        self.generation().map(|g| g.table.as_ref())
    }
    pub fn hour(&self) -> f64 {
        self.hour
    }
    pub fn weather(&self) -> Option<&WeatherWeights> {
        self.weather.as_ref()
    }

    pub fn snapshot(&self, target: VolumeTarget, group: GroupId) -> Option<&Snapshot> {
        self.results.get(&(target, group)).map(Arc::as_ref)
    }

    pub fn read<T: SlotValue>(&self, target: VolumeTarget, slot: Slot<T>) -> Option<T> {
        self.snapshot(target, slot.group())?.read(slot)
    }

    pub fn point(&self, target: VolumeTarget) -> Option<VolumeSamplePoint> {
        self.points.get(&target).copied()
    }

    fn inputs(&self) -> Result<Inputs<'_>> {
        let missing = || Error("no published Volume frame".into());
        Ok(Inputs {
            generation: self.generation().ok_or_else(missing)?,
            index: &self.index,
            hour: self.hour,
            weather: self.weather.as_ref().ok_or_else(missing)?,
            layers: &self.layers,
        })
    }

    fn base(&self, group: GroupId) -> Result<&Baseline> {
        self.bases
            .get(group.index)
            .filter(|b| b.group() == group)
            .ok_or_else(|| Error("stale Volume group".into()))
    }

    /// Snapshot-only queries reuse published frame caches without changing frame counters.
    pub fn query(&self, group: GroupId, position: Vec3, mask: u32) -> Result<Arc<Snapshot>> {
        ensure(position.is_finite(), "non-finite query position")?;
        self.inputs()?
            .query_readonly(&self.cache, group, position, mask, self.base(group)?)
    }

    /// Single-slot read-only point query reusing published frame caches when possible.
    pub fn query_slot<T: SlotValue>(&self, slot: Slot<T>, position: Vec3, mask: u32) -> Result<T> {
        ensure(position.is_finite(), "non-finite query position")?;
        let sample = self.inputs()?.query_readonly_slot(
            &self.cache,
            slot.untyped(),
            position,
            mask,
            self.base(slot.group())?,
        )?;
        T::read(&sample.value)
            .ok_or_else(|| Error("incompatible queried volume field".into()))
    }

    pub fn trace_at(&self, group: GroupId, position: Vec3, mask: u32) -> Result<VolumeTrace> {
        self.trace_at_slot(group, position, mask, None)
    }

    pub fn trace_at_slot(
        &self,
        group: GroupId,
        position: Vec3,
        mask: u32,
        slot: Option<usize>,
    ) -> Result<VolumeTrace> {
        ensure(position.is_finite(), "non-finite query position")?;
        self.trace_point(
            VolumeTarget::World,
            VolumeSamplePoint {
                position: Some(position),
                layer_mask: mask,
                ..world_point()
            },
            group,
            slot,
        )
    }

    pub fn trace(&self, target: VolumeTarget, group: GroupId) -> Result<VolumeTrace> {
        self.trace_slot(target, group, None)
    }

    pub fn trace_slot(
        &self,
        target: VolumeTarget,
        group: GroupId,
        slot: Option<usize>,
    ) -> Result<VolumeTrace> {
        let point = self
            .point(target)
            .ok_or_else(|| Error("missing Volume target".into()))?;
        self.trace_point(target, point, group, slot)
    }

    fn trace_point(
        &self,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        group: GroupId,
        slot: Option<usize>,
    ) -> Result<VolumeTrace> {
        self.inputs()?
            .trace_slot(target, point, self.base(group)?, slot)
    }
}

pub(crate) fn begin(world: &mut World, dt: f32) {
    let editing = world.volume_editing();
    let ecs = &mut world.ecs;
    let dt = ecs.resource_scope::<VolumeCommands, _>(|ecs, mut commands| {
        ecs.resource_scope::<WorldClock, _>(|ecs, mut clock| {
            commands.begin(
                &mut clock,
                ecs.resource::<WeatherState>(),
                dt.into(),
                editing,
            )
        })
    });
    let mut state = ecs.resource_mut::<Volumes>();
    state.diagnostics.clear();
    state.dt = dt.unwrap_or_else(|e| {
        state.diagnostics.push(e.0);
        0.
    });
}

pub(crate) fn publish(world: &mut World, store: &AssetStore, life: &mut AssetLifecycleManager) {
    let mut state = world.ecs.remove_resource::<Volumes>().unwrap();
    let mut commands = world.ecs.remove_resource::<VolumeCommands>().unwrap();
    state.stats = VolumeStats::default();
    state.committed.clear();
    if let Err(e) = state.update(world, store, life, &mut commands) {
        state.diagnostics.push(e.0);
    }
    world.ecs.insert_resource(commands);
    world.ecs.insert_resource(state);
}

impl Volumes {
    fn update(
        &mut self,
        world: &mut World,
        store: &AssetStore,
        life: &mut AssetLifecycleManager,
        commands: &mut VolumeCommands,
    ) -> Result<()> {
        let assets = self.assets.get_or_insert_with(|| Assets::new(store));
        let mut weather = world.ecs.resource::<WeatherState>().clone();
        assets.sync(
            world,
            life,
            commands,
            &weather,
            &self.graph,
            &self.consumers,
            &mut self.diagnostics,
        );
        if assets.loader.required_ready()
            && let Some((target, seconds)) = commands.pending.take()
        {
            weather.transition(target.iter(), seconds)?;
        }
        weather.advance(self.dt)?;
        let Some(g) = assets.loader.active() else {
            return Ok(());
        };
        let hour = world.ecs.resource::<WorldClock>().hour();
        let weather_changed = self.weather.as_ref() != Some(weather.weights());
        let changed = commands.publish(world, &g.table, &mut self.layers, &mut self.diagnostics)
            || self.revision != g.revision.get();
        let animated = (hour != self.hour).then_some(g.programs.animated.as_slice());
        self.revision = g.revision.get();
        self.hour = hour;
        self.weather = Some(weather.weights().clone());
        world.ecs.insert_resource(weather);
        let weather = self.weather.as_ref().unwrap();
        let table_bases_changed = self.bases.is_empty()
            || self.bases[0].group().generation() != g.table.generation();
        if table_bases_changed {
            self.bases.clone_from(&g.programs.defaults);
        }
        let mut consumer_bases_changed = false;
        for consumer in &mut self.consumers {
            if consumer.sync_baselines(
                world,
                &g.table,
                table_bases_changed,
                &mut self.bases,
                &mut self.diagnostics,
            ) {
                consumer_bases_changed = true;
            }
        }
        let bases_changed = table_bases_changed || consumer_bases_changed;

        self.graph
            .reconcile(world, &g.table, &mut self.targets, &mut self.stats);

        let spatial_changed = self.index.refresh(world, &mut self.diagnostics);
        let variant_key = (g.table.data_revision(), self.index.revision());
        if self.weather_variants_key != variant_key {
            self.weather_variants = g
                .table
                .group_weather_variants(self.index.sources_with_variants());
            self.weather_variants_key = variant_key;
        }
        let full_invalidate = changed || bases_changed;
        self.cache.begin(
            full_invalidate,
            weather_changed,
            spatial_changed,
            animated,
            Some(self.weather_variants.as_slice()),
        );
        let inputs = Inputs {
            generation: g,
            index: &self.index,
            hour,
            weather,
            layers: &self.layers,
        };
        self.graph.prepare(
            world,
            &g.table,
            &mut self.targets,
            &self.index,
            &mut self.stats,
            &mut self.diagnostics,
        );
        self.points.clear();
        self.results.clear();
        self.points.insert(VolumeTarget::World, world_point());
        self.requests_scratch.clear();
        self.requests_scratch
            .extend_from_slice(&self.layers.requests);
        for base in &self.bases {
            self.requests_scratch
                .push((VolumeTarget::World, base.group()));
        }
        let mut view_groups = SmallVec::<[GroupId; 16]>::new();
        for consumer in &self.consumers {
            consumer.view_groups(&g.table, &mut view_groups);
        }
        if !view_groups.is_empty() {
            for (view_id, h) in world.volume_view_targets() {
                for &group in &view_groups {
                    self.requests_scratch
                        .push((VolumeTarget::View(view_id, h), group));
                }
            }
        }
        for i in 0..self.requests_scratch.len() {
            let (target, group) = self.requests_scratch[i];
            if self.results.contains_key(&(target, group)) {
                continue;
            }
            let point = match target {
                VolumeTarget::World => Some(world_point()),
                VolumeTarget::Entity(h) => {
                    let mode = self.targets.default_sample_mode(&world.ecs, h.entity);
                    world.volume_listener_point_with(h, mode)
                }
                // A view defaults to its eye, independently of any other
                // components attached to the camera.
                VolumeTarget::View(_, h) => world.volume_sample_point(
                    h,
                    world
                        .ecs
                        .get::<VolumeListener>(h.entity)
                        .unwrap_or(&VolumeListener::default()),
                ),
            };
            let Some(point) = point else { continue };
            self.points.insert(target, point);
            match inputs.sample(
                &mut self.cache,
                &mut self.stats,
                target,
                point,
                Base::Consumer(group),
                &self.bases[group.index],
            ) {
                Ok(value) => {
                    self.results.insert((target, group), value);
                }
                Err(e) => self.diagnostics.push(format!("{target:?}: {e}")),
            }
        }
        for consumer in &mut self.consumers {
            consumer.on_published(world, &g.table, &self.results, &mut self.diagnostics);
        }

        let invalidation = FrameInvalidation {
            full: full_invalidate,
            weather_changed,
            hour_changed: animated.is_some(),
            spatial_globals: spatial_changed.0,
            spatial_locals: spatial_changed.1,
            animated: g.programs.animated.as_slice(),
            weather_variants: self.weather_variants.as_slice(),
        };
        let ctx = ExecutionContext {
            invalidation: &invalidation,
            points_changed: self.graph.points_changed(),
        };
        let mut sampler = FrameSampler {
            instance: world.instance_id,
            graph: &self.graph,
            inputs: &inputs,
            cache: &mut self.cache,
            stats: &mut self.stats,
        };
        let diagnostics = &mut self.diagnostics;
        let committed = &mut self.committed;
        let mut total_writes = 0usize;
        let mut total_removals = 0usize;
        self.targets
            .execute_all(&mut world.ecs, &ctx, &mut sampler, |key, execution| {
                total_writes += execution.writes;
                total_removals += execution.removed;
                committed.extend(execution.committed.into_iter().map(|e| (key, e)));
                diagnostics.extend(
                    execution
                        .errors
                        .into_iter()
                        .map(|(e, error)| format!("{e:?}: {error}")),
                );
            });
        self.stats.writes += total_writes;
        self.stats.removals += total_removals;
        self.stats.track_samples = self.cache.track_samples();
        Ok(())
    }
}

struct FrameSampler<'a> {
    instance: WorldInstanceId,
    graph: &'a Graph,
    inputs: &'a Inputs<'a>,
    cache: &'a mut Cache,
    stats: &'a mut VolumeStats,
}

impl BindingSampler for FrameSampler<'_> {
    fn sample_slot(
        &mut self,
        req: SlotSampleRequest<'_>,
        base: &super::Value,
    ) -> Result<SlotSnapshot> {
        let point = self
            .graph
            .point(req.target, req.sample)
            .ok_or_else(|| Error("expired binding route".into()))?;
        let target = VolumeTarget::Entity(EntityHandle {
            instance: self.instance,
            entity: req.target,
        });
        self.inputs
            .sample_slot(self.cache, self.stats, target, point, req.slot, base)
    }

    fn sample_affine(&mut self, req: SlotSampleRequest<'_>) -> Result<AffineSample> {
        let point = self
            .graph
            .point(req.target, req.sample)
            .ok_or_else(|| Error("expired binding route".into()))?;
        let target = VolumeTarget::Entity(EntityHandle {
            instance: self.instance,
            entity: req.target,
        });
        self.inputs
            .sample_affine(self.cache, self.stats, target, point, req.slot)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    fn with_parallel(
        &mut self,
        run: &mut dyn FnMut(&dyn crate::binding::ParallelBindingAccess),
    ) -> bool {
        use super::sampling::WorkerCache;
        use crate::foundation::tasks::Parallel;

        #[derive(Default)]
        struct WorkerState {
            cache: WorkerCache,
            stats: VolumeStats,
        }

        struct WorkerSamplerGuard<'a, G: std::ops::DerefMut<Target = WorkerState>> {
            instance: WorldInstanceId,
            graph: &'a Graph,
            inputs: &'a Inputs<'a>,
            shared_cache: &'a Cache,
            state: G,
        }

        impl<G: std::ops::DerefMut<Target = WorkerState>> BindingSampler for WorkerSamplerGuard<'_, G> {
            fn sample_slot(
                &mut self,
                req: SlotSampleRequest<'_>,
                base: &super::Value,
            ) -> Result<SlotSnapshot> {
                let point = self
                    .graph
                    .point(req.target, req.sample)
                    .ok_or_else(|| Error("expired binding route".into()))?;
                let target = VolumeTarget::Entity(EntityHandle {
                    instance: self.instance,
                    entity: req.target,
                });
                let state = &mut *self.state;
                self.inputs.sample_slot_worker(
                    self.shared_cache,
                    &mut state.cache,
                    &mut state.stats,
                    target,
                    point,
                    req.slot,
                    base,
                )
            }

            fn sample_affine(&mut self, req: SlotSampleRequest<'_>) -> Result<AffineSample> {
                let point = self
                    .graph
                    .point(req.target, req.sample)
                    .ok_or_else(|| Error("expired binding route".into()))?;
                let target = VolumeTarget::Entity(EntityHandle {
                    instance: self.instance,
                    entity: req.target,
                });
                let state = &mut *self.state;
                self.inputs.sample_affine_worker(
                    self.shared_cache,
                    &mut state.cache,
                    &mut state.stats,
                    target,
                    point,
                    req.slot,
                )
            }
        }

        struct Access<'a> {
            instance: WorldInstanceId,
            graph: &'a Graph,
            inputs: &'a Inputs<'a>,
            shared_cache: &'a Cache,
            workers: Parallel<WorkerState>,
        }

        impl crate::binding::ParallelBindingAccess for Access<'_> {
            fn borrow_worker(&self) -> Box<dyn BindingSampler + '_> {
                Box::new(WorkerSamplerGuard {
                    instance: self.instance,
                    graph: self.graph,
                    inputs: self.inputs,
                    shared_cache: self.shared_cache,
                    state: self.workers.borrow_local_mut(),
                })
            }
        }

        let mut workers = {
            let access = Access {
                instance: self.instance,
                graph: self.graph,
                inputs: self.inputs,
                shared_cache: &*self.cache,
                workers: Parallel::default(),
            };
            run(&access);
            access.workers
        };
        for state in workers.iter_mut() {
            self.stats.merge_from(&state.stats);
            self.cache.merge_worker(&mut state.cache);
        }
        true
    }
}
