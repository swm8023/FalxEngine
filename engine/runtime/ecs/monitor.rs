//! Local editor diagnostics. Only timings are collected in the frame loop.
//! Storage metadata is read on demand without queries or changes to the world.

use super::Schedule;
use crate::{application::Application, profiler::now_ns, scene::World};
use bevy_ecs::component::StorageType;
use serde::Serialize;
use std::collections::VecDeque;

const HISTORY: usize = 120;

#[derive(Default, Serialize)]
struct FrameSample {
    id: u64,
    /// Inclusive wall times in ns. Schedule::run already includes all its systems.
    stages: Vec<u64>,
    /// Index matches Schedule::systems(). None means skipped, not zero duration.
    systems: Vec<Option<u64>>,
}

#[derive(Default)]
pub(crate) struct Capture {
    pending: Vec<(&'static str, u64)>,
    stages: Vec<&'static str>,
    frames: VecDeque<FrameSample>,
}

impl Capture {
    pub(crate) fn begin(&mut self, schedule: &Schedule) {
        self.pending.clear();
        if schedule.is_changed() {
            self.frames.clear();
        }
    }

    pub(crate) fn record(&mut self, name: &'static str, start: u64) {
        self.pending.push((name, now_ns().saturating_sub(start)));
    }

    pub(crate) fn finish(&mut self, id: u64, schedule: &Schedule) {
        // A pause or a change of execution path changes the stage indices.
        let names = self.pending.iter().map(|&(name, _)| name);
        if names.clone().ne(self.stages.iter().copied()) {
            self.frames.clear();
            self.stages.clear();
            self.stages.extend(names);
        }
        // Recycle the oldest frame's buffers once the window is full.
        let mut sample = if self.frames.len() == HISTORY {
            self.frames.pop_front().unwrap()
        } else {
            FrameSample::default()
        };
        sample.id = id;
        sample.stages.clear();
        sample.stages.extend(self.pending.iter().map(|&(_, ns)| ns));
        sample.systems.clear();
        if let Some(times) = schedule.system_timings() {
            sample
                .systems
                .extend(times.iter().map(|t| t.map(|d| d.as_nanos() as u64)));
        }
        self.frames.push_back(sample);
    }
}

#[derive(Serialize)]
struct ComponentInfo {
    id: usize,
    name: String,
    bytes: usize,
    sparse: bool,
}

#[derive(Serialize)]
struct ArchetypeInfo {
    id: usize,
    entities: u32,
    table: usize,
    components: Vec<usize>,
}

#[derive(Serialize)]
struct TableInfo {
    id: usize,
    entities: u32,
    capacity: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EcsSnapshot<'a> {
    world: u32,
    instance: u64,
    entities: u32,
    resources: usize,
    components: Vec<ComponentInfo>,
    archetypes: Vec<ArchetypeInfo>,
    tables: Vec<TableInfo>,
    system_count: usize,
    systems: Vec<String>,
    stages: &'a [&'static str],
    frames: &'a VecDeque<FrameSample>,
}

impl Application {
    /// Polling also arms a freshly loaded world, even after a same-slot reload.
    /// Passing false releases all timing buffers and stops the executor clocks.
    pub fn ecs_monitor(&mut self, enabled: bool) -> Option<EcsSnapshot<'_>> {
        let active = self
            .active_world
            .or_else(|| self.worlds.keys().next().copied());
        for (&id, world) in &mut self.worlds {
            if world.monitor.is_some() && (!enabled || Some(id) != active) {
                world.monitor = None;
                world.systems.set_timing_enabled(false);
            }
        }
        if !enabled {
            return None;
        }
        let world = self.worlds.get_mut(&active?)?;
        world.systems.set_timing_enabled(true);
        world.monitor.get_or_insert_default();
        Some(snapshot(world))
    }
}

fn snapshot(world: &World) -> EcsSnapshot<'_> {
    let ecs = &world.ecs;
    let capture = world.monitor.as_ref().unwrap();
    EcsSnapshot {
        world: world.id.0,
        instance: world.instance_id.0,
        entities: ecs.entity_count(),
        resources: ecs.iter_resources().count(),
        components: ecs
            .components()
            .iter_registered()
            .map(|(id, info)| ComponentInfo {
                id: id.index(),
                name: info.name().to_string(),
                bytes: info.layout().size(),
                sparse: info.storage_type() == StorageType::SparseSet,
            })
            .collect(),
        archetypes: ecs
            .archetypes()
            .iter()
            .map(|a| ArchetypeInfo {
                id: a.id().index(),
                entities: a.len(),
                table: a.table_id().as_usize(),
                components: a.iter_components().map(|id| id.index()).collect(),
            })
            .collect(),
        // Sparse sets can distinguish two archetypes sharing the same dense table.
        tables: ecs
            .storages()
            .tables
            .iter()
            .enumerate()
            .map(|(id, t)| TableInfo {
                id,
                entities: t.entity_count(),
                capacity: t.capacity(),
            })
            .collect(),
        system_count: world.systems.systems_len(),
        systems: world
            .systems
            .systems()
            .into_iter()
            .flatten()
            .map(|(_, system)| system.name().to_string())
            .collect(),
        stages: &capture.stages,
        frames: &capture.frames,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{Commands, Component, IntoScheduleConfigs, Query, ResMut, Resource, With};
    use crate::fileloader::cooked::SceneAsset;
    use crate::foundation::WorldId;

    #[derive(Component)]
    struct Dense(u32);
    #[derive(Component)]
    #[component(storage = "SparseSet")]
    struct Tag;

    fn scene() -> Application {
        let mut app = Application::default();
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        app
    }

    #[test]
    fn counts_shared_tables_once_and_preserves_ticks_and_empty_storage() {
        let mut app = scene();
        let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
        let one = ecs.spawn(Dense(1)).id();
        let two = ecs.spawn((Dense(2), Tag)).id();
        let tick = ecs.read_change_tick();
        let count = ecs.entity_count();
        let snap = app.ecs_monitor(true).unwrap();
        assert_eq!(count, snap.entities);
        assert_eq!(count, snap.tables.iter().map(|t| t.entities).sum::<u32>());
        assert_eq!(
            count,
            snap.archetypes.iter().map(|a| a.entities).sum::<u32>()
        );
        let dense = snap
            .components
            .iter()
            .find(|c| c.name.ends_with("::Dense"))
            .unwrap();
        assert!(!dense.sparse);
        assert_eq!(dense.bytes, 4);
        assert!(
            snap.components
                .iter()
                .any(|c| c.sparse && c.name.ends_with("::Tag"))
        );
        let groups: Vec<_> = snap
            .archetypes
            .iter()
            .filter(|a| a.components.contains(&dense.id))
            .collect();
        assert_eq!(groups.len(), 2);
        let table = groups[0].table;
        assert_eq!(table, groups[1].table);
        assert_eq!(snap.tables[table].entities, 2);
        let capacity = snap.tables[table].capacity;
        assert!(capacity >= 2);
        let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
        assert_eq!(ecs.read_change_tick(), tick);
        ecs.despawn(one);
        ecs.despawn(two);
        let snap = app.ecs_monitor(true).unwrap();
        assert_eq!(snap.tables[table].entities, 0);
        assert_eq!(snap.tables[table].capacity, capacity);
    }

    #[derive(Resource, Default)]
    struct Results(Vec<u32>);

    fn spawn(mut commands: Commands) {
        commands.spawn((Dense(42), Tag));
    }
    fn skipped() {
        panic!("condition was bypassed");
    }
    fn collect(query: Query<&Dense, With<Tag>>, mut results: ResMut<Results>) {
        results.0.extend(query.iter().map(|row| row.0));
    }

    #[test]
    fn observes_true_schedule_order_skips_and_deferred_flush_without_rerunning() {
        let mut app = scene();
        let w = app.worlds.get_mut(&WorldId(1)).unwrap();
        w.ecs.init_resource::<Results>();
        w.systems
            .add_systems((spawn, skipped.run_if(|| false), collect).chain());
        assert!(w.systems.system_timings().is_none());
        assert!(app.ecs_monitor(true).unwrap().frames.is_empty());
        app.frame(0.016).unwrap();
        let snap = app.ecs_monitor(true).unwrap();
        assert_eq!(
            snap.stages,
            [
                "step_animations",
                "Schedule::run",
                "propagate_transforms",
                "extract_world_delta"
            ]
        );
        assert_eq!(snap.system_count, 4);
        assert_eq!(snap.frames.len(), 1);
        let times = &snap.frames[0].systems;
        assert_eq!(times.len(), snap.system_count);
        let index = |name: &str| snap.systems.iter().position(|s| s.ends_with(name)).unwrap();
        assert!(index("spawn") < index("apply_deferred"));
        assert!(index("apply_deferred") < index("collect"));
        assert_eq!(times[index("skipped")], None);
        assert_eq!(times.iter().flatten().count(), 3);
        assert!(times[index("collect")].unwrap() > 0);
        assert_eq!(app.worlds[&WorldId(1)].ecs.resource::<Results>().0, [42]);
        assert!(app.ecs_monitor(false).is_none());
        app.frame(0.016).unwrap();
        let world = &app.worlds[&WorldId(1)];
        assert!(world.monitor.is_none());
        assert!(world.systems.system_timings().is_none());
        assert_eq!(world.ecs.resource::<Results>().0, [42, 42, 42]);
    }

    #[test]
    fn bounds_history_and_restarts_on_rebuild_and_world_replacement() {
        let mut app = scene();
        let instance = app.ecs_monitor(true).unwrap().instance;
        for _ in 0..HISTORY + 3 {
            app.frame(0.016).unwrap();
        }
        let snap = app.ecs_monitor(true).unwrap();
        assert_eq!(snap.frames.len(), HISTORY);
        assert_eq!(snap.frames.front().unwrap().id, 3);
        assert_eq!(snap.system_count, 0);
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .systems
            .add_systems(|| {});
        app.frame(0.016).unwrap();
        let snap = app.ecs_monitor(true).unwrap();
        assert_eq!(snap.frames.len(), 1);
        assert_eq!(snap.frames[0].systems.len(), 1);
        app.load_world_in_slot(WorldId(1), &SceneAsset::default(), 640, 480)
            .unwrap();
        let snap = app.ecs_monitor(true).unwrap();
        assert_ne!(instance, snap.instance);
        assert!(snap.frames.is_empty());
    }
}
