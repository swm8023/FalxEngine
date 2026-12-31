//! Per-World integration. The frame schedule owns the only time and publication
//! boundaries. Consumers and debuggers never touch streaming or the live poses.
use super::{
    Baseline, CompiledTable, GroupId, Slot, SlotValue, Snapshot, VolumeCommands, VolumeStats,
    VolumeTarget, VolumeTrace,
    assets::{Assets, Slots},
    commands::Layers,
    sampling::{Base, Cache, Inputs},
};
use crate::{
    binding::{self, BindingTarget, Graph},
    ecs::{EcsWorld, Entity, Mut, Resource, WorldInstanceId},
    environment::{
        EnvironmentSettings, WeatherState, WeatherWeights, WorldClock,
        render_params::{ViewLimits, ViewPostProcess},
    },
    fileloader::{ecs_asset::FalxComponent, volume::VolumeGeneration},
    foundation::{Error, Result, ViewId, ensure},
    render::PostProcessSettings,
    residency::AssetLifecycleManager,
    scene::{
        AssetStore, EntityHandle, Environment, GlobalRenderParams, Light, Pose, VolumeListener,
        VolumeSamplePoint, World, hierarchy, streaming::volume::Index,
    },
};
use glam::Vec3;
use std::{collections::HashMap, sync::Arc};

#[derive(Resource, Default)]
pub struct Volumes {
    assets: Option<Assets>,
    graph: Graph,
    index: Index,
    pose_index: Index,
    cache: Cache,
    pose_cache: Cache,
    layers: Layers,
    revision: u64,
    hour: f64,
    weather: Option<WeatherWeights>,
    weather_variants_key: (u64, u64),
    weather_variants: Vec<bool>,
    dt: f64,
    post: PostProcessSettings,
    globals: GlobalRenderParams,
    effective_globals: Option<GlobalRenderParams>,
    bases: Vec<Baseline>,
    points: HashMap<VolumeTarget, VolumeSamplePoint>,
    results: HashMap<(VolumeTarget, GroupId), Arc<Snapshot>>,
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
    ecs.init_resource::<Volumes>();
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
        let mut graph = std::mem::take(&mut world.ecs.resource_mut::<Volumes>().graph);
        graph.retire(world);
        world.ecs.insert_resource(Volumes {
            graph,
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

    /// Renderer adapter. Supply the actual limits exactly once at extraction.
    pub fn volume_post_process(
        &self,
        view: ViewId,
        camera: Entity,
        limits: ViewLimits,
    ) -> Result<Option<ViewPostProcess>> {
        let volumes = self.volumes();
        let Some(g) = volumes.generation() else {
            return Ok(None);
        };
        let Some(h) = self.entity_handle(camera) else {
            return Ok(None);
        };
        let target = VolumeTarget::View(view, h);
        volumes
            .snapshot(target, g.programs.post.fog.group())
            .map(|sample| g.programs.post.extract(&volumes.post, sample, limits))
            .transpose()
    }

    pub fn effective_global_params(&self) -> GlobalRenderParams {
        self.volumes()
            .effective_globals
            .unwrap_or(self.global_params)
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
        let point = self
            .volume_entity_point(target)
            .ok_or_else(|| Error("inactive listener".into()))?;
        self.volumes()
            .trace_point(VolumeTarget::Entity(target), point, group)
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

    /// Inspect the selected component and its installed bindings. Reuse the
    /// published spatial inputs, including the pre-rotation snapshot for poses.
    pub fn trace_volume_binding<C: BindingTarget>(
        &self,
        entity: Entity,
    ) -> Result<Vec<BindingTrace>> {
        let state = self.volumes();
        let mut inputs = state.inputs()?;
        let pose = C::KEY == Pose::KEY;
        if pose {
            inputs.index = &state.pose_index;
        }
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
                .point(entity, r.sample, pose)
                .ok_or_else(|| Error("expired binding route".into()))?;
            let trace = inputs.trace(target, point, r.baseline)?;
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

    /// Snapshot-only queries use private scratch. They do not even change frame counters.
    pub fn query(&self, group: GroupId, position: Vec3, mask: u32) -> Result<Arc<Snapshot>> {
        ensure(position.is_finite(), "non-finite query position")?;
        self.inputs()?.sample(
            &mut Cache::default(),
            &mut VolumeStats::default(),
            VolumeTarget::World,
            VolumeSamplePoint {
                position: Some(position),
                layer_mask: mask,
                ..world_point()
            },
            Base::Consumer(group),
            self.base(group)?,
        )
    }

    pub fn trace_at(&self, group: GroupId, position: Vec3, mask: u32) -> Result<VolumeTrace> {
        ensure(position.is_finite(), "non-finite query position")?;
        self.trace_point(
            VolumeTarget::World,
            VolumeSamplePoint {
                position: Some(position),
                layer_mask: mask,
                ..world_point()
            },
            group,
        )
    }

    pub fn trace(&self, target: VolumeTarget, group: GroupId) -> Result<VolumeTrace> {
        let point = self
            .point(target)
            .ok_or_else(|| Error("missing Volume target".into()))?;
        self.trace_point(target, point, group)
    }

    fn trace_point(
        &self,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        group: GroupId,
    ) -> Result<VolumeTrace> {
        self.inputs()?.trace(target, point, self.base(group)?)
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
        let bases_changed = self.bases.is_empty()
            || self.bases[0].group().generation() != g.table.generation()
            || self.post != world.post_process
            || self.globals != world.global_params;
        if bases_changed {
            self.bases.clone_from(&g.programs.defaults);
            self.post = world.post_process;
            self.globals = world.global_params;
            match g.programs.post.baseline(&self.post) {
                Ok(b) => self.bases[g.programs.post.fog.group().index] = b,
                Err(e) => self.diagnostics.push(e.0),
            }
            match g.programs.global.baseline(&self.globals) {
                Ok(b) => self.bases[g.programs.global.wind.group().index] = b,
                Err(e) => self.diagnostics.push(e.0),
            }
        }
        self.graph.reconcile(world, &g.table, &mut self.stats);
        let pose_samples = if self.graph.has_pose_targets() {
            let roots = hierarchy::pose_roots(&mut world.ecs);
            let poses = hierarchy::pose_matrices(&world.ecs, &roots, false);
            let pose_changed = self
                .pose_index
                .refresh(world, &poses, &mut self.diagnostics);
            // Transfer the one World track cache across the spatial barrier.
            self.pose_cache.tracks = std::mem::take(&mut self.cache.tracks);
            self.pose_cache.begin(
                changed,
                weather_changed,
                pose_changed,
                animated,
                None,
            );
            self.graph.prepare(
                world,
                &g.table,
                &self.pose_index,
                Some(&poses),
                &mut self.stats,
                &mut self.diagnostics,
            );
            let inputs = Inputs {
                generation: g,
                index: &self.pose_index,
                hour,
                weather,
                layers: &self.layers,
            };
            run_batch::<Pose>(
                world,
                &self.graph,
                &inputs,
                &mut self.pose_cache,
                &mut self.stats,
                &mut self.diagnostics,
                &mut self.committed,
                |_, _| Ok(false),
            );
            hierarchy::publish_poses(&mut world.ecs, roots);
            let pose_samples = self.pose_cache.track_samples();
            self.cache.tracks = std::mem::take(&mut self.pose_cache.tracks);
            pose_samples
        } else {
            self.pose_index = Index::default();
            self.pose_cache = Cache::default();
            0
        };

        let spatial_changed = self
            .index
            .refresh(world, &HashMap::new(), &mut self.diagnostics);
        let variant_key = (g.table.data_revision(), self.index.revision());
        if self.weather_variants_key != variant_key {
            self.weather_variants = g
                .table
                .group_weather_variants(self.index.sources_with_variants());
            self.weather_variants_key = variant_key;
        }
        self.cache.begin(
            changed || bases_changed,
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
            &self.index,
            None,
            &mut self.stats,
            &mut self.diagnostics,
        );
        self.points.clear();
        self.results.clear();
        self.points.insert(VolumeTarget::World, world_point());
        let mut requests = self.layers.requests.clone();
        for base in &self.bases {
            requests.push((VolumeTarget::World, base.group()));
        }
        for v in &world.views {
            for &camera in &v.cameras {
                if let Some(h) = world.entity_handle(camera) {
                    requests.push((VolumeTarget::View(v.id, h), g.programs.post.fog.group()));
                }
            }
        }
        for (target, group) in requests {
            if self.results.contains_key(&(target, group)) {
                continue;
            }
            let point = match target {
                VolumeTarget::World => Some(world_point()),
                VolumeTarget::Entity(h) => world.volume_listener_point(h),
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
        self.effective_globals = self
            .results
            .get(&(VolumeTarget::World, g.programs.global.wind.group()))
            .map(|sample| g.programs.global.extract(&self.globals, sample))
            .transpose()?;
        run_batch::<Light>(
            world,
            &self.graph,
            &inputs,
            &mut self.cache,
            &mut self.stats,
            &mut self.diagnostics,
            &mut self.committed,
            |entity, light| {
                let Some(factor) = inputs.layers.light_scales.get(&entity) else {
                    return Ok(false);
                };
                light.0.intensity *= factor;
                Ok(true)
            },
        );
        run_batch::<Environment>(
            world,
            &self.graph,
            &inputs,
            &mut self.cache,
            &mut self.stats,
            &mut self.diagnostics,
            &mut self.committed,
            |_, _| Ok(false),
        );
        self.stats.track_samples = self.cache.track_samples() + pose_samples;
        Ok(())
    }
}

fn run_batch<C: BindingTarget>(
    world: &mut World,
    graph: &Graph,
    inputs: &Inputs<'_>,
    cache: &mut Cache,
    stats: &mut VolumeStats,
    errors: &mut Vec<String>,
    committed: &mut Vec<(&'static str, Entity)>,
    modulate: impl FnMut(Entity, &mut C) -> Result<bool>,
) {
    let instance = world.instance_id;
    let execution = binding::execute::<C>(
        &mut world.ecs,
        |request| {
            let point = graph
                .point(request.target, request.sample, C::KEY == Pose::KEY)
                .ok_or_else(|| Error("expired binding route".into()))?;
            let target = VolumeTarget::Entity(crate::scene::EntityHandle {
                instance,
                entity: request.target,
            });
            inputs.sample(
                cache,
                stats,
                target,
                point,
                Base::binding(request.slot, &request.initial),
                request.baseline,
            )
        },
        modulate,
    );
    stats.writes += execution.writes;
    stats.removals += execution.removed;
    committed.extend(execution.committed.into_iter().map(|e| (C::KEY, e)));
    errors.extend(
        execution
            .errors
            .into_iter()
            .map(|(e, error)| format!("{e:?}: {error}")),
    );
}
