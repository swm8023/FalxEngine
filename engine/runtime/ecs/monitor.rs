//! Local editor diagnostics. Only timings are collected in the frame loop.
//! Storage metadata is read on demand without queries or changes to the world.

use super::{Schedule, component::StorageType};
use crate::{
    application::Application,
    scene::{World, streaming::CellMountStats},
};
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
    mounts: Option<CellMountStats>,
}

#[derive(Default)]
pub(crate) struct Capture {
    systems: Vec<String>,
    sources: Vec<(usize, usize)>,
    parents: [usize; 3],
    frames: VecDeque<FrameSample>,
}

impl Capture {
    pub(crate) fn invalidate(&mut self) {
        self.systems.clear();
        self.sources.clear();
        self.frames.clear();
    }

    pub(crate) fn finish(
        &mut self,
        id: u64,
        outer: &Schedule,
        builtins: Option<&crate::application::WorldSchedules>,
        scene: &Schedule,
        elapsed: u64,
        mounts: Option<CellMountStats>,
    ) {
        // Flatten the two schedule boundaries once. Each displayed system
        // references exactly one executor slot; skipped parents mask old timings.
        let Some(builtins) = builtins else { return };
        let schedules = [outer, &builtins.play, &builtins.frame, scene];
        if self.systems.is_empty() {
            fn append(capture: &mut Capture, schedules: [&Schedule; 4], level: usize) {
                for (index, (_, system)) in
                    schedules[level].systems().into_iter().flatten().enumerate()
                {
                    let name = system.name().to_string();
                    let child = match level {
                        0 if name.ends_with("::play_systems") => Some(1),
                        0 if name.ends_with("::world_systems") => Some(2),
                        2 if name.ends_with("::scene_extensions") => Some(3),
                        _ => None,
                    };
                    if let Some(child) = child {
                        capture.parents[child - 1] = index;
                        append(capture, schedules, child);
                    } else {
                        capture.systems.push(name);
                        capture.sources.push((level, index));
                    }
                }
            }
            append(self, schedules, 0);
        }
        let mut sample = if self.frames.len() == HISTORY {
            self.frames.pop_front().unwrap()
        } else {
            FrameSample::default()
        };
        sample.id = id;
        sample.mounts = mounts;
        sample.stages.clear();
        sample.stages.push(elapsed);
        sample.systems.clear();
        let timings = schedules.map(|schedule| schedule.system_timings().unwrap_or_default());
        let ran = |level: usize, child: usize| {
            timings[level]
                .get(self.parents[child - 1])
                .is_some_and(Option::is_some)
        };
        let enabled = [true, ran(0, 1), ran(0, 2), ran(0, 2) && ran(2, 3)];
        sample
            .systems
            .extend(self.sources.iter().map(|&(level, index)| {
                if !enabled[level] {
                    return None;
                }
                timings[level]
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|v| v.as_nanos() as u64)
            }));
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
        system_count: capture.systems.len(),
        systems: capture.systems.clone(),
        stages: &["Schedule::run"],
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
    fn builtins_are_scheduled_and_gameplay_skips_editor_and_paused_frames() {
        use crate::gameplay::{PlayConfig, WORLD_PLAY};
        let mut app = scene();
        let check = |app: &mut Application, running: bool| {
            app.ecs_monitor(true).unwrap();
            app.frame(0.016).unwrap();
            let snap = app.ecs_monitor(true).unwrap();
            let sample = snap.frames.back().unwrap();
            let index = |name: &str| {
                snap.systems
                    .iter()
                    .position(|s| s.ends_with(name))
                    .unwrap_or_else(|| {
                        panic!("missing registered system {name} in {:?}", snap.systems)
                    })
            };
            let phases = [
                "GameUpdateSystem",
                "step_animations",
                "propagate_dirty_transforms",
                "step_domains",
                "evaluate_levels",
                "commit_levels",
                "evaluate_cells",
                "commit_cells",
                "select_lod",
                "mesh_demand",
                "material_demand",
                "commit_bindings",
                "reconcile",
                "extract_world_delta",
                "pump_evictions",
            ];
            for pair in phases.windows(2) {
                assert!(index(pair[0]) < index(pair[1]));
            }
            assert_eq!(snap.system_count, sample.systems.len());
            assert_eq!(sample.systems[index("GameUpdateSystem")].is_some(), running);
            assert!(sample.systems[index("commit_cells")].is_some());
        };
        check(&mut app, false);
        app.start_play_session(
            PlayConfig {
                world_id: WORLD_PLAY,
                ..Default::default()
            },
            None,
            &SceneAsset::default(),
            640,
            480,
        )
        .unwrap();
        assert_eq!(app.active_world, Some(WORLD_PLAY));
        check(&mut app, true);
        app.set_play_paused(true);
        check(&mut app, false);
        app.stop_play_session(Some(WorldId(1)));
        check(&mut app, false);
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
        assert_eq!(snap.stages, ["Schedule::run"]);
        assert!(snap.system_count > 4);
        assert_eq!(snap.frames.len(), 1);
        let times = &snap.frames[0].systems;
        assert_eq!(times.len(), snap.system_count);
        let index = |name: &str| snap.systems.iter().position(|s| s.ends_with(name)).unwrap();
        // The extension has its own barrier, distinct from the animation
        // and binding barriers in the surrounding world schedule.
        let barrier = (index("spawn") + 1..index("collect"))
            .find(|&i| snap.systems[i].ends_with("apply_deferred"))
            .unwrap();
        assert_eq!(times[index("skipped")], None);
        assert!(times[index("spawn")].is_some());
        assert!(times[barrier].is_some());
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
        let builtin_count = snap.system_count;
        assert!(builtin_count > 0);
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .systems
            .add_systems(|| {});
        app.frame(0.016).unwrap();
        let snap = app.ecs_monitor(true).unwrap();
        assert_eq!(snap.frames.len(), 1);
        assert_eq!(snap.frames[0].systems.len(), builtin_count + 1);
        app.load_world_in_slot(WorldId(1), &SceneAsset::default(), 640, 480)
            .unwrap();
        let snap = app.ecs_monitor(true).unwrap();
        assert_ne!(instance, snap.instance);
        assert!(snap.frames.is_empty());
    }
}
