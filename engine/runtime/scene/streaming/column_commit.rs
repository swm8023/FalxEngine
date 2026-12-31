//! The last fallible step of a file commit is checking its staged rules.
//! Until then the reservation owns all new entities, descriptor references
//! and links. No consumer can run between staging and transfer to ActiveCell.
use super::*;
use crate::{
    ecs::ColumnWrite,
    fileloader::mount::ColumnCell,
    foundation::Error,
    scene::{
        components::columns::{ScenePlacement, StagedScene},
        streaming::{Lod, cell_box::ColumnMountStats, lod_cut::rules, source},
    },
};

impl ColumnMountStats {
    fn add(&mut self, scene: &StagedScene) {
        let remap = scene.remaps;
        self.references += scene.columns.reference_lookups;
        self.models += remap.models;
        self.overrides += remap.overrides;
        self.rules += remap.rules;
        self.groups += remap.groups;
        self.rule_users += remap.rule_users;
        for batch in &scene.columns.stats {
            self.batches += 1;
            self.reserved_rows += batch.reserved_rows;
            self.layouts += batch.layout_preparations;
            self.table_growth += batch.table_capacity_growth;
            for c in &batch.columns {
                match c.mode {
                    ColumnWrite::Bulk => self.bulk_writes += c.writes,
                    ColumnWrite::Owned => self.owned_writes += c.writes,
                    ColumnWrite::Required => self.required_writes += c.writes,
                    ColumnWrite::Sparse => self.sparse_writes += c.writes,
                    ColumnWrite::Marker => self.markers += 1,
                }
            }
        }
    }
}

pub(super) struct Stage {
    id: CellId,
    local_id: CellId,
    owner: Option<Entity>,
    active: bool,
    scene: StagedScene,
    filtered: bool,
    prepare_us: u64,
    structure_us: u64,
}

struct Rows {
    by_id: HashMap<u32, Entity>,
    cameras: Vec<Entity>,
    main: Option<Entity>,
}

impl Stage {
    pub(super) fn new(
        world: &mut World,
        file: &ColumnCell,
        placement: ScenePlacement<'_>,
        active: bool,
        conditional: bool,
        restore: Option<&HashSet<u32>>,
    ) -> Result<Self> {
        let start = Instant::now();
        let prepared = file.prepare()?;
        let prepare_us = start.elapsed().as_micros() as u64;
        let start = Instant::now();
        let id = placement.cell_id;
        let owner = placement.owner;
        let ids = prepared.file().source_ids();
        let skipped = if let Some(restore) = restore {
            let skip: HashSet<_> = ids.filter(|id| !restore.contains(id)).collect();
            ensure(
                file.rows - skip.len() == restore.len(),
                "original rows no longer present",
            )?;
            Some(skip)
        } else {
            world.skip_ids(owner, file.uid, ids)
        };
        let mut scene = prepared.stage_with(&mut world.ecs, placement, |_, entities, batch| {
            // LevelActivity requires StreamingActivity. The ECS contributes
            // that column once, even when another gate also requires it.
            if conditional || owner.is_some() || !active {
                batch.push(vec![LevelActivity(active); entities.len()]);
            }
            Ok(())
        })?;
        if let Some(skip) = &skipped
            && let Err(error) = Self::filter(world, &scene, id, skip, restore.is_some())
        {
            scene.unload(&mut world.ecs)?;
            return Err(error);
        }
        Ok(Self {
            id,
            local_id: file.id,
            owner,
            active,
            scene,
            filtered: skipped.is_some(),
            prepare_us,
            structure_us: start.elapsed().as_micros() as u64,
        })
    }

    // Edit-only. Keep validation and forward references over the original
    // file, then discard the masked rows while the reservation is private.
    // For undo a restored child may belong to a still-live parent.
    fn filter(
        world: &mut World,
        scene: &StagedScene,
        id: CellId,
        skip: &HashSet<u32>,
        restoring: bool,
    ) -> Result<()> {
        for &e in scene.columns.entities() {
            let source = world.ecs.get::<PersistentId>(e).unwrap().0;
            if skip.contains(&source) {
                continue;
            }
            if let Some(parent) = hierarchy::parent(&world.ecs, e)
                && let Some(parent_id) = world.ecs.get::<PersistentId>(parent).map(|v| v.0)
                && scene.columns.entity(parent_id) == Some(parent)
                && skip.contains(&parent_id)
            {
                ensure(restoring, "missing parent after filtering")?;
                let dest = world
                    .entity_for_source_id(id, parent_id)
                    .ok_or_else(|| Error("edit parent is not resident".into()))?;
                hierarchy::apply_source_order(&mut world.ecs, e, Some(dest))?;
                hierarchy::propagate_branch(&mut world.ecs, e, Some(dest));
            }
        }
        for source in skip {
            if let Some(e) = scene.columns.entity(*source) {
                let _ = world.ecs.try_despawn(e);
            }
        }
        Ok(())
    }

    pub(super) fn commit(world: &mut World, stages: &mut [Self]) -> Result<()> {
        if let Err(error) = rules::publish_staged(
            &mut world.ecs,
            stages.iter().any(|s| s.filtered),
            stages.iter_mut().map(|s| &mut s.scene),
        ) {
            Self::rollback(world, stages);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn rollback(world: &mut World, stages: &mut [Self]) {
        for stage in stages.iter_mut().rev() {
            stage
                .scene
                .unload(&mut world.ecs)
                .expect("same staging World");
        }
    }

    fn transfer(self, world: &mut World) -> Rows {
        let start = Instant::now();
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        state.mount_stats.columns.add(&self.scene);
        state.mount_stats.prepare_us += self.prepare_us;
        let (mut entities, mut by_id) = self.scene.columns.into_parts();
        let mut cameras = self.scene.cameras;
        if self.filtered {
            entities.retain(|&e| world.ecs.contains_entity(e));
            by_id.retain(|_, e| world.ecs.contains_entity(*e));
            cameras.retain(|&e| world.ecs.contains_entity(e));
        }
        source::install_domains(world, &entities);
        world
            .ecs
            .resource_mut::<WorldStreamingState>()
            .mount_stats
            .structure_us += self.structure_us + start.elapsed().as_micros() as u64;
        Rows {
            by_id,
            cameras,
            main: self.scene.main_camera,
        }
    }

    // Ordinary loads and replacement children must derive the same activation
    // band from the newly staged columns and the installed directory.
    fn init_activation(&mut self, world: &mut World, bypass_range: bool) {
        let range = self
            .scene
            .columns
            .entities()
            .iter()
            .filter_map(|&e| world.ecs.get::<Lod>(e).map(Lod::max_range))
            .filter(|&r| r != f32::MAX)
            .fold(0., f32::max);
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let index = state.cell_index[&self.id];
        let cell = &mut state.cells[index];
        cell.set_activation_range(range, bypass_range);
        if self.active != cell.active {
            self.active = cell.active;
            for &e in self.scene.columns.entities() {
                if let Some(mut gate) = world.ecs.get_mut::<LevelActivity>(e) {
                    gate.0 = self.active;
                }
            }
        }
    }

    pub(super) fn publish(mut self, world: &mut World, bypass_range: bool) -> (usize, u64) {
        let count = self.scene.columns.entities().len();
        let elapsed = self.prepare_us + self.structure_us;
        let start = Instant::now();
        if !self.local_id.is_persistent() {
            self.init_activation(world, bypass_range);
        }
        let (id, local_id, placement, active) = (self.id, self.local_id, self.owner, self.active);
        let rows = self.transfer(world);
        if let Some(view) = world.views.first_mut() {
            view.cameras.extend(rows.cameras);
        }
        let mut files = world.ecs.resource_mut::<MountedFiles>();
        files.last_instance += 1;
        let instance = files.last_instance;
        files.insert_mounted(
            id,
            ActiveCell {
                instance,
                id,
                local_id,
                placement,
                source_id_to_entity: rows.by_id,
                active,
            },
        );
        (count, elapsed + start.elapsed().as_micros() as u64)
    }
}

impl World {
    pub(in crate::scene::streaming) fn mount_column_root(
        &mut self,
        root: &ColumnCell,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<(Vec<Entity>, Option<Entity>)> {
        let mut placement = ScenePlacement::new(CellId::PERSISTENT, store);
        placement.target = target;
        let mut stage = Stage::new(self, root, placement, true, false, None)?;
        Stage::commit(self, std::slice::from_mut(&mut stage))?;
        let rows = stage.transfer(self);
        self.source_id_to_entity = rows.by_id;
        self.ecs.resource_mut::<MountedFiles>().bump_mount_revision();
        Ok((rows.cameras, rows.main))
    }

    pub(super) fn restore_columns(
        &mut self,
        file: &ColumnCell,
        placement: ScenePlacement<'_>,
        ids: &HashSet<u32>,
    ) -> Result<HashMap<u32, Entity>> {
        let mut stage = Stage::new(self, file, placement, true, false, Some(ids))?;
        Stage::commit(self, std::slice::from_mut(&mut stage))?;
        let rows = stage.transfer(self);
        if let Some(view) = self.views.first_mut() {
            view.cameras.extend(rows.cameras);
        }
        Ok(rows.by_id)
    }

    pub(in crate::scene::streaming) fn mount_column_cell(
        &mut self,
        id: CellId,
        file: &ColumnCell,
        store: &AssetStore,
        target: TargetId,
        bypass_range: bool,
    ) -> Result<()> {
        let state = self.ecs.resource::<WorldStreamingState>();
        let index = state.cell_index[&id];
        let b = &state.cells[index];
        let owner = b.placement;
        let active = b.active;
        let files = self.ecs.resource::<MountedFiles>();
        ensure(
            !files.mounted.contains_key(&id)
                && b.local_id == file.id
                && b.desc.cell_uid == file.uid
                && self
                    .column_directory(b.manifest().world_uid)
                    .is_some_and(|dir| {
                        Arc::ptr_eq(&dir.manifest, b.manifest())
                            && Arc::ptr_eq(&dir.file.entry, &file.map.entry)
                    })
                && b.status == super::super::CellStatus::Loading
                && b.cell_lease.is_some_and(|l| l.uid == file.uid)
                && b.control.is_some_and(|e| {
                    self.ecs
                        .get::<Cell>(e)
                        .is_some_and(|c| c.id == id && c.placement == owner && c.asset == file.uid)
                })
                && owner.is_none_or(|e| {
                    files.placements.get(&e).is_some_and(|p| {
                        p.scene == file.map.entry().manifest.world_uid
                            && p.cells.get(&file.id) == Some(&id)
                    })
                }),
            "stale Cell placement",
        )?;
        let groups = owner.and_then(|e| files.placements[&e].groups.clone());
        let conditional = !b.desc.always_loaded || !b.desc.data_layers.is_empty();
        let mut stage = Stage::new(
            self,
            file,
            ScenePlacement {
                cell_id: id,
                owner,
                groups: groups.as_deref(),
                target,
                store,
            },
            active,
            conditional,
            None,
        )?;
        Stage::commit(self, std::slice::from_mut(&mut stage))?;
        stage.publish(self, bypass_range);
        Ok(())
    }
}
