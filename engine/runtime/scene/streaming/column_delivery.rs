//! Request tokens and directory publication for typed Level and Cell reads.
use super::{column_commit::Stage, *};
use crate::{
    application::{Application, WorldCommand},
    ecs::WorldInstanceId,
    fileloader::mount::ColumnCell,
    foundation::{Error, WorldId},
    scene::components::columns::ScenePlacement,
    scene::streaming::{CellStatus, cell_install::Directory},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Destination {
    Level(Entity),
    Cell(CellId),
}

/// Capture at request time. The lease distinguishes cancellation followed by
/// a new load of the very same file, even if its control Entity survives.
#[derive(Clone)]
pub struct ColumnRequest {
    world: WorldId,
    instance: WorldInstanceId,
    dest: Destination,
    map: AssetUid,
    directory: Option<Arc<WorldManifest>>,
    path: Vec<u32>,
    lease: AssetLease,
}

/// For a directory replacement, include all replacement files for resident
/// child Cells. An ordinary delivery carries no siblings.
pub struct DeliverColumns(pub ColumnRequest, pub ColumnCell, pub Vec<ColumnCell>);

impl WorldCommand for DeliverColumns {
    type Reply = bool;

    fn apply(self, app: &mut Application) -> bool {
        app.worlds
            .get_mut(&self.0.world)
            .is_some_and(|w| w.queue_columns(self))
    }
}

#[derive(Default, Resource)]
struct Inbox {
    levels: BTreeMap<AssetUid, (ColumnRequest, Directory)>,
    cells: HashMap<CellId, (ColumnRequest, ColumnCell)>,
}

impl ColumnRequest {
    fn current(&self, world: &World) -> bool {
        if self.world != world.id || self.instance != world.instance_id {
            return false;
        }
        let current = match self.dest {
            Destination::Level(e) => world.level_column_request(e),
            Destination::Cell(id) => world.cell_column_request(id),
        };
        current.is_some_and(|other| {
            other.map == self.map
                && other.lease == self.lease
                && other.path == self.path
                && match (&other.directory, &self.directory) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                }
        })
    }
}

impl World {
    fn column_path(&self, anchor: Entity) -> Option<Vec<u32>> {
        let path = self.instance_path(anchor)?;
        (self.resolve_instance_path(&path) == Some(anchor)).then_some(path)
    }

    /// A live Level may request either its first directory or a replacement.
    pub fn level_column_request(&self, anchor: Entity) -> Option<ColumnRequest> {
        let p = self
            .ecs
            .resource::<MountedFiles>()
            .placements
            .get(&anchor)?;
        let map = self.ecs.get::<LevelSpec>(anchor)?.scene;
        if p.scene != map || cyclic(self, anchor, map) {
            return None;
        }
        let dir = self.column_directory(map);
        if dir.is_some() != p.root.is_some() || dir.is_some_and(|d| p.revision != d.revision) {
            return None;
        }
        Some(ColumnRequest {
            world: self.id,
            instance: self.instance_id,
            map,
            dest: Destination::Level(anchor),
            path: self.column_path(anchor)?,
            lease: p.entry?,
            directory: dir.map(|d| d.manifest.clone()),
        })
    }

    pub fn cell_column_request(&self, id: CellId) -> Option<ColumnRequest> {
        let state = self.streaming_state()?;
        let cell = &state.cells[*state.cell_index.get(&id)?];
        let map = cell.manifest().world_uid;
        let dir = self.column_directory(map)?;
        if cell.status != CellStatus::Loading
            || !Arc::ptr_eq(cell.manifest(), &dir.manifest)
            || dir.cells.contains_key(&cell.desc.cell_uid)
        {
            return None;
        }
        let path = match cell.placement {
            Some(e) if self.ecs.get::<LevelSpec>(e)?.scene == map => self.column_path(e)?,
            Some(_) => return None,
            None if self.root_scene_uid() == map => vec![],
            None => return None,
        };
        Some(ColumnRequest {
            world: self.id,
            instance: self.instance_id,
            map,
            dest: Destination::Cell(id),
            lease: cell.cell_lease?,
            path,
            directory: Some(dir.manifest.clone()),
        })
    }

    /// This only queues immutable data. The exclusive systems recheck the
    /// ticket after applying cancellations and before touching any references.
    pub fn queue_columns(&mut self, delivery: DeliverColumns) -> bool {
        let DeliverColumns(request, file, siblings) = delivery;
        let entry = file.map.entry();
        if !request.current(self) || request.map != entry.manifest.world_uid {
            return false;
        }
        let dir = self.column_directory(request.map);
        match request.dest {
            Destination::Cell(id) => {
                if !siblings.is_empty()
                    || file.id.is_persistent()
                    || request.lease.uid != file.uid
                    || !dir.is_some_and(|d| Arc::ptr_eq(&d.file.entry, &file.map.entry))
                {
                    return false;
                }
                let mut inbox = self.ecs.get_resource_or_init::<Inbox>();
                if inbox.cells.contains_key(&id) {
                    return false;
                }
                inbox.cells.insert(id, (request, file));
            }
            Destination::Level(_) => {
                if !file.id.is_persistent()
                    || self
                        .column_directory(self.root_scene_uid())
                        .is_some_and(|d| {
                            d.file.entry.platform != entry.platform
                                || d.file.entry.purpose != entry.purpose
                        })
                    || (request.lease.kind == ResourceKind::WorldManifest
                        && request.lease.uid != file.map.uid)
                    || dir.is_some_and(|d| {
                        d.file.entry.revision == entry.revision
                            || d.file.entry.platform != entry.platform
                            || d.file.entry.purpose != entry.purpose
                    })
                    || dir.is_none()
                        && (!siblings.is_empty() || self.map_directory(request.map).is_some())
                {
                    return false;
                }
                let mut next = Directory::columns(file, dir.map_or(1, |d| d.revision + 1));
                for child in siblings {
                    if child.id.is_persistent()
                        || !Arc::ptr_eq(&next.file.entry, &child.map.entry)
                        || next.cells.insert(child.uid, child).is_some()
                    {
                        return false;
                    }
                }
                let mut inbox = self.ecs.get_resource_or_init::<Inbox>();
                if inbox.levels.contains_key(&request.map) {
                    return false;
                }
                inbox.levels.insert(request.map, (request, next));
            }
        }
        true
    }

    pub(in crate::scene::streaming) fn discard_stale_columns(&mut self) {
        let Some(inbox) = self.ecs.get_resource::<Inbox>() else {
            return;
        };
        let stale: Vec<_> = inbox
            .cells
            .iter()
            .filter_map(|(&id, (r, _))| (!r.current(self)).then_some(id))
            .collect();
        for id in stale {
            self.ecs.resource_mut::<Inbox>().cells.remove(&id);
        }
    }

    pub(in crate::scene::streaming) fn pending_column_cell(&self, id: CellId) -> Option<CellFile> {
        let (_, cell) = self.ecs.get_resource::<Inbox>()?.cells.get(&id)?;
        Some(CellFile::Columns(cell.clone()))
    }

    pub(in crate::scene::streaming) fn accept_column_cell(
        &mut self,
        id: CellId,
        file: &ColumnCell,
        lifecycle: &mut AssetLifecycleManager,
    ) {
        if self
            .ecs
            .get_resource_mut::<Inbox>()
            .and_then(|mut q| q.cells.remove(&id))
            .is_some()
        {
            self.cache_columns(file.clone(), lifecycle);
        }
    }
}

impl World {
    /// Allocate namespace IDs without installing controls, spatial indices or
    /// group state. Keep stable IDs for surviving Cells of a replaced Level.
    fn column_placement(
        &mut self,
        anchor: Entity,
        active: bool,
        manifest: &WorldManifest,
        revision: u64,
    ) -> Placement {
        let mut placement = Placement {
            active,
            scene: manifest.world_uid,
            revision,
            ..Default::default()
        };
        let previous = self.ecs.resource::<MountedFiles>().placements.get(&anchor);
        if let Some(previous) = previous {
            placement.root = previous.root;
            for desc in &manifest.cells {
                if let Some(&id) = previous.cells.get(&desc.cell_id) {
                    placement.cells.insert(desc.cell_id, id);
                }
            }
        }
        let root = *placement.root.get_or_insert_with(|| self.take_cell_id());
        placement.cells.insert(CellId::PERSISTENT, root);
        if !manifest.groups.is_empty() {
            placement.groups = Some(Arc::new(
                manifest
                    .groups
                    .iter()
                    .map(|g| (g.group_id, self.take_group_id()))
                    .collect(),
            ));
        }
        placement
    }

    pub(super) fn mount_cached_columns(
        &mut self,
        anchor: Entity,
        placement: &mut Placement,
        root: &ColumnCell,
        revision: u64,
        manifest: Arc<WorldManifest>,
        store: &AssetStore,
    ) -> Result<()> {
        let start = Instant::now();
        let mut next = self.column_placement(anchor, placement.active, &manifest, revision);
        let mut stage = Stage::new(
            self,
            root,
            ScenePlacement {
                cell_id: next.root.unwrap(),
                owner: Some(anchor),
                store,
                target: self
                    .views
                    .first()
                    .map_or(TargetId(1), |v| v.viewport.target),
                groups: next.groups.as_deref(),
            },
            next.active,
            true,
            None,
        )?;
        Stage::commit(self, std::slice::from_mut(&mut stage))?;
        next.entry = placement.entry.take();
        next.persistent = placement.persistent.take();
        self.install_manifest(anchor, &mut next, &manifest);
        *placement = next;
        stage.publish(self, false);
        let mut state = self.ecs.resource_mut::<WorldStreamingState>();
        state.mount_budget.charge(
            &mut state.mount_stats,
            root.rows,
            start.elapsed().as_micros() as u64,
        );
        Ok(())
    }

    // A store revision can arrive before its Cells and is not itself a
    // publication. Submit a fresh request for all live placements together.
    fn queue_cached_replacements(&mut self, decisions: &[LevelDecision], store: &AssetStore) {
        let mut seen = std::collections::HashSet::new();
        for d in decisions.iter().filter(|d| d.requested) {
            let Some(dir) = self.column_directory(d.scene) else {
                continue;
            };
            let Some(previous) = dir.store_version else {
                continue;
            };
            let Some((version, manifest)) = store.world_manifest_by_uid(dir.file.uid) else {
                continue;
            };
            if version == previous
                || seen.contains(&d.scene)
                || store.manifest_for_scene(d.scene) != Some(dir.file.uid)
            {
                continue;
            }
            let Some(request) = self.level_column_request(d.anchor) else {
                continue;
            };
            seen.insert(d.scene);
            let Ok(Some(root)) = store.map_cell(&manifest, manifest.persistent_cell) else {
                continue;
            };
            if root.map.revision == dir.file.entry.revision {
                continue;
            }
            let files = self.ecs.resource::<MountedFiles>();
            let mut children = Vec::new();
            for desc in &manifest.cells {
                if decisions
                    .iter()
                    .filter(|target| target.requested && target.scene == d.scene)
                    .any(|target| {
                        files
                            .placements
                            .get(&target.anchor)
                            .and_then(|p| p.cells.get(&desc.cell_id))
                            .is_some_and(|id| files.mounted.contains_key(id))
                    })
                    && let Ok(Some(file)) = store.map_cell(&manifest, desc.cell_uid)
                {
                    children.push(file);
                }
            }
            if self.queue_columns(DeliverColumns(request, root, children)) {
                let mut inbox = self.ecs.resource_mut::<Inbox>();
                inbox.levels.get_mut(&d.scene).unwrap().1.store_version = Some(version);
            }
        }
    }

    pub(super) fn commit_column_levels(
        &mut self,
        decisions: &[LevelDecision],
        store: &AssetStore,
        life: &mut AssetLifecycleManager,
    ) -> HashMap<Entity, Option<String>> {
        self.queue_cached_replacements(decisions, store);
        let mut blocked = HashMap::new();
        let Some(mut inbox) = self.ecs.get_resource_mut::<Inbox>() else {
            return blocked;
        };
        let pending = std::mem::take(&mut inbox.levels);
        for (map, (request, directory)) in pending {
            let Destination::Level(origin) = request.dest else {
                unreachable!()
            };
            if !request.current(self) {
                continue;
            }
            let files = self.ecs.resource::<MountedFiles>();
            let targets: Vec<_> = decisions
                .iter()
                .filter(|d| {
                    d.requested
                        && d.scene == map
                        && (d.anchor == origin
                            || files
                                .placements
                                .get(&d.anchor)
                                .is_some_and(|p| p.scene == map && p.root.is_some()))
                })
                .map(|d| (d.anchor, d.active))
                .collect();
            if !targets.iter().any(|&(e, _)| e == origin) {
                continue;
            }
            let cursors = (files.next_cell, files.next_group);
            match self.swap_columns(&targets, &directory, store, life) {
                Ok(true) => self.put_directory(directory),
                Ok(false) => {
                    // Re-read a deferred store replacement next tick. A newer
                    // slot or a change to the resident set supersedes it.
                    if directory.store_version.is_none() {
                        self.ecs
                            .resource_mut::<Inbox>()
                            .levels
                            .insert(map, (request, directory));
                    }
                    blocked.insert(origin, None);
                }
                Err(error) => {
                    // Failed attempts consume no file IDs, holds or request tickets.
                    let mut files = self.ecs.resource_mut::<MountedFiles>();
                    (files.next_cell, files.next_group) = cursors;
                    for (anchor, _) in targets {
                        blocked.insert(anchor, Some(error.to_string()));
                    }
                }
            }
        }
        blocked
    }

    /// An entry replacement is one visibility boundary for every live
    /// placement. Never expose new Cell 0 alongside old resident children.
    fn swap_columns(
        &mut self,
        targets: &[(Entity, bool)],
        dir: &Directory,
        store: &AssetStore,
        life: &mut AssetLifecycleManager,
    ) -> Result<bool> {
        let manifest = &dir.manifest;
        let state = self.ecs.resource::<WorldStreamingState>();
        let budget = state.mount_budget;
        let files = self.ecs.resource::<MountedFiles>();
        let mut plans = vec![];
        let mut rows = 0;
        for &(anchor, active) in targets {
            let old = &files.placements[&anchor];
            ensure(
                self.ecs
                    .get::<LevelSpec>(anchor)
                    .is_some_and(|l| l.scene == manifest.world_uid)
                    && self.column_path(anchor).is_some()
                    && !cyclic(self, anchor, manifest.world_uid),
                "stale Level path",
            )?;
            let mut children = Vec::new();
            for desc in &manifest.cells {
                if let Some(&id) = old.cells.get(&desc.cell_id)
                    && files.mounted.contains_key(&id)
                {
                    let Some(child) = dir.cells.get(&desc.cell_uid) else {
                        return Err(Error(format!(
                            "missing resident replacement Cell {}",
                            desc.cell_uid
                        )));
                    };
                    rows += child.rows;
                    let pins = state.cells[state.cell_index[&id]].manual_pin_count;
                    // Activation hysteresis belongs to the old file. Distance-gated
                    // children start closed until evaluate_cells checks the new
                    // bounds, current sources and holds later in this same tick.
                    children.push((id, child, active && desc.always_loaded, pins));
                }
            }
            let root = &dir.cells[&manifest.persistent_cell];
            rows += root.rows;
            plans.push((anchor, active, root, children));
        }
        if !budget.admits(state.mount_stats, rows) {
            self.ecs
                .resource_mut::<WorldStreamingState>()
                .mount_stats
                .deferred_cells += plans
                .iter()
                .map(|(_, _, _, children)| children.len() + 1)
                .sum::<usize>();
            return Ok(false);
        }
        let target = self
            .views
            .first()
            .map_or(TargetId(1), |v| v.viewport.target);
        let mut stages = Vec::new();
        let mut replacements = Vec::new();
        let start = Instant::now();
        for (anchor, active, root, children) in plans {
            let next = self.column_placement(anchor, active, manifest, dir.revision);
            let root = (next.root.unwrap(), root, active, 0);
            for (id, cell, enabled, _) in std::iter::once(root).chain(children.iter().copied()) {
                let placement = ScenePlacement {
                    cell_id: id,
                    owner: Some(anchor),
                    store,
                    target,
                    groups: next.groups.as_deref(),
                };
                match Stage::new(self, cell, placement, enabled, true, None) {
                    Ok(stage) => stages.push(stage),
                    Err(error) => {
                        Stage::rollback(self, &mut stages);
                        return Err(error);
                    }
                }
            }
            replacements.push((anchor, next, children));
        }
        Stage::commit(self, &mut stages)?;
        // From this point all operations are ownership transfers. Take the
        // replacement holds before releasing old holds on shared UIDs.
        dir.ready(life);
        for (anchor, mut next, children) in replacements {
            let acquire = |life: &mut AssetLifecycleManager, uid, kind| {
                life.acquire_cpu_lease(uid, kind, PRIORITY_CRITICAL, false)
            };
            next.entry = Some(acquire(life, dir.file.uid, ResourceKind::WorldManifest));
            next.persistent = Some(acquire(life, manifest.persistent_cell, ResourceKind::Cell));
            let leases: Vec<_> = children
                .into_iter()
                .map(|(id, child, active, pins)| {
                    (
                        id,
                        active,
                        pins,
                        acquire(life, child.uid, ResourceKind::Cell),
                    )
                })
                .collect();
            self.forget_placement(anchor, Some(life));
            self.install_manifest(anchor, &mut next, manifest);
            for (id, active, pins, lease) in leases {
                self.ecs
                    .resource_mut::<WorldStreamingState>()
                    .adopt_resident(id, active, pins, lease);
            }
            self.ecs
                .resource_mut::<MountedFiles>()
                .placements
                .insert(anchor, next);
        }
        // Admit the entire swap together, but measure overruns per file.
        // Include the shared directory and lease work once in the frame time.
        let before = self
            .ecs
            .resource::<WorldStreamingState>()
            .mount_stats
            .elapsed_us;
        let single = stages.len() == 1;
        for stage in stages {
            let (count, elapsed) = stage.publish(self, false);
            let elapsed = if single {
                start.elapsed().as_micros() as u64
            } else {
                elapsed
            };
            let mut state = self.ecs.resource_mut::<WorldStreamingState>();
            budget.charge(&mut state.mount_stats, count, elapsed);
        }
        self.ecs
            .resource_mut::<WorldStreamingState>()
            .mount_stats
            .elapsed_us = before.saturating_add(start.elapsed().as_micros() as u64);
        Ok(true)
    }
}
