//! Structural editor ownership. The index stores identities and origins only.
//! A live detached branch keeps its ECS components, descriptor and leases.
use super::*;
use crate::scene::components::Hierarchy;
use crate::scene::streaming::{
    HlodMember, LodLeases,
    edit_residency::{EditAddress, ResidenceAction, ResidenceEdit},
    lod_cut::{FixedBounds, FixedPlacement},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResidenceReceipt {
    pub edit: ResidenceEdit,
    pub entity: Option<Entity>,
    pub origin: Option<AssetUid>,
    pub resident: Option<CellId>,
    pub pending_change: Option<u64>,
    pub error: Option<String>,
}

#[derive(Component)]
struct DetachedRow(EditAddress, Option<u32>);

struct Branch {
    change: u64,
    origin: AssetUid,
    parent: Option<Vec<u32>>,
    rows: Vec<(u32, Entity)>,
    deleted: bool,
    redirected: HashSet<u32>,
    groups: Vec<u32>,
}
#[derive(Default)]
pub(super) struct Edits {
    branches: HashMap<EditAddress, Branch>,
    live: HashMap<Vec<u32>, Entity>,
    // Per source placement and persistent ID. None suppresses all versions.
    // A confirmed cross-Cell move permits only the new file.
    suppressed: HashMap<EditAddress, HashMap<u32, Option<AssetUid>>>,
    groups: HashMap<EditAddress, HashMap<u32, u32>>,
    receipts: Vec<ResidenceReceipt>,
}

fn scope(address: &EditAddress) -> EditAddress {
    let mut key = address.clone();
    key.path.pop();
    key
}

impl World {
    /// Root map entities for editor picking, focus and selection. A detached
    /// branch moves out of its file index until it returns to its destination.
    /// Nested placements require a full instance path and may reuse the same ID.
    pub fn iter_edit_instances(&self) -> impl Iterator<Item = (u32, Entity)> + '_ {
        let files = self.ecs.resource::<MountedFiles>();
        let mounted = files
            .mounted
            .values()
            .filter(|cell| cell.placement.is_none() && !cell.id.is_persistent())
            .flat_map(|cell| cell.source_id_to_entity.iter());
        let detached = files
            .edits
            .live
            .iter()
            .filter_map(|(path, entity)| match path.as_slice() {
                [id] => Some((id, entity)),
                _ => None,
            });
        self.source_id_to_entity
            .iter()
            .chain(mounted)
            .chain(detached)
            .filter_map(|(&id, &entity)| self.ecs.contains_entity(entity).then_some((id, entity)))
    }

    pub(super) fn has_detached(&self) -> bool {
        !self.ecs.resource::<MountedFiles>().edits.live.is_empty()
    }
    /// A linked gameplay child normally follows its parent. A separately owned
    /// file or pending edit below that child must survive the cascade, too.
    /// Every departing row is scanned once, descending only through unowned nodes.
    pub(in crate::scene) fn protect_survivors(
        &mut self,
        leaving: &[Entity],
        owns: impl Fn(&Self, Entity) -> bool,
    ) {
        let mut stack = Vec::new();
        let mut keep = Vec::new();
        for &e in leaving {
            stack.extend_from_slice(hierarchy::children(&self.ecs, e));
            while let Some(child) = stack.pop() {
                if owns(self, child) {
                    continue;
                }
                if self.ecs.get::<CellMembership>(child).is_some()
                    || self.detached_path(child).is_some()
                    || self.ecs.get::<Hierarchy>(child).is_some()
                {
                    keep.push(child);
                } else {
                    stack.extend_from_slice(hierarchy::children(&self.ecs, child));
                }
            }
        }
        for child in keep {
            if self.ecs.get::<Pose>(child).is_some() {
                match hierarchy::rebase(self, child, None) {
                    Ok(()) => continue,
                    Err(error) => {
                        log::warn!("unloading parent of {child:?}, retaining local Pose: {error}")
                    }
                }
            }
            // The owner is going away even when no world-preserving Pose exists.
            // Keep the live branch and its untouched local edits in that case.
            hierarchy::reparent(&mut self.ecs, child, None, None).expect("surviving child is live");
        }
    }
    /// Drain results after the frame. Success with no resident Cell can mean
    /// a committed deletion or a transfer to an unloaded destination.
    pub fn take_residence_receipts(&mut self) -> Vec<ResidenceReceipt> {
        std::mem::take(&mut self.ecs.resource_mut::<MountedFiles>().edits.receipts)
    }
    pub fn pending_residence_change(&self, address: &EditAddress) -> Option<u64> {
        self.ecs
            .resource::<MountedFiles>()
            .edits
            .branches
            .get(address)
            .map(|b| b.change)
    }
    pub(in crate::scene) fn detached_path(&self, e: Entity) -> Option<&[u32]> {
        Some(&self.ecs.get::<DetachedRow>(e)?.0.path)
    }
    pub(super) fn detached_at(&self, path: &[u32]) -> Option<Entity> {
        self.ecs
            .resource::<MountedFiles>()
            .edits
            .live
            .get(path)
            .copied()
            .filter(|&e| self.ecs.contains_entity(e))
    }
    fn edit_scope(&self, owner: Option<Entity>) -> Option<EditAddress> {
        match owner {
            Some(e) => Some(EditAddress {
                map: self.ecs.get::<LevelSpec>(e)?.scene,
                path: self.instance_path(e)?,
            }),
            None => Some(EditAddress {
                map: self.root_scene_uid(),
                path: vec![],
            }),
        }
    }
    pub(super) fn skip_records(
        &self,
        owner: Option<Entity>,
        uid: AssetUid,
        records: &[crate::fileloader::ecs_asset::Record],
    ) -> Option<HashSet<u32>> {
        self.skip_ids(owner, uid, records.iter().map(|row| row.id))
    }

    pub(super) fn skip_ids(
        &self,
        owner: Option<Entity>,
        uid: AssetUid,
        ids: impl Iterator<Item = u32>,
    ) -> Option<HashSet<u32>> {
        let edits = &self.ecs.resource::<MountedFiles>().edits;
        if edits.suppressed.is_empty() {
            return None;
        }
        let rows = edits.suppressed.get(&self.edit_scope(owner)?)?;
        let excluded: HashSet<u32> = ids
            .filter(|id| rows.get(id).is_some_and(|&allowed| allowed != Some(uid)))
            .collect();
        (!excluded.is_empty()).then_some(excluded)
    }
    pub(super) fn file_uid(&self, id: CellId, owner: Option<Entity>) -> AssetUid {
        if let Some(state) = self.streaming_state() {
            if let Some(&i) = state.cell_index.get(&id) {
                return state.cells[i].desc.cell_uid;
            }
            if id.is_persistent() && !state.manifest.persistent_cell.is_nil() {
                return state.manifest.persistent_cell;
            }
        }
        if let Some(anchor) = owner {
            if let Some(p) = self.ecs.resource::<MountedFiles>().placements.get(&anchor) {
                return p.persistent.map_or(p.scene, |lease| lease.uid);
            }
            return self
                .ecs
                .get::<LevelSpec>(anchor)
                .map_or(AssetUid::NIL, |l| l.scene);
        }
        self.root_scene_uid()
    }
    fn destination(
        &self,
        key: &EditAddress,
        uid: AssetUid,
    ) -> Option<(CellId, Option<Entity>, bool)> {
        let owner = if key.path.is_empty() {
            None
        } else {
            Some(self.resolve_instance_path(&key.path)?)
        };
        if self.edit_scope(owner).as_ref() != Some(key) {
            return None;
        }
        if owner.is_none() && uid == self.file_uid(CellId::PERSISTENT, None) {
            return Some((CellId::PERSISTENT, None, true));
        }
        self.mounted_cells()
            .find(|c| c.placement == owner && self.file_uid(c.id, owner) == uid)
            .map(|c| (c.id, owner, c.active))
    }
    fn mapped_group(&self, owner: Option<Entity>, g: u32) -> Option<u32> {
        match owner {
            None => Some(g),
            Some(e) => self
                .ecs
                .resource::<MountedFiles>()
                .placements
                .get(&e)?
                .groups
                .as_ref()?
                .get(&g)
                .copied(),
        }
    }
    fn take_branch(&mut self, edit: &ResidenceEdit) -> Result<Branch> {
        let root = self
            .resolve_instance_path(&edit.address.path)
            .ok_or_else(|| crate::foundation::Error("missing edit target".into()))?;
        let Some(&CellMembership(id)) = self.ecs.get::<CellMembership>(root) else {
            // A newly created editor row has never belonged to a file. The
            // tombstone on undo discards it instead of inventing a Cell 0 row.
            let path = &edit.address.path;
            let source = *path.last().unwrap();
            ensure(
                path.len() == 1
                    && edit.address.map == self.root_scene_uid()
                    && self.source_id_to_entity.get(&source) == Some(&root)
                    && self
                        .ecs
                        .get::<PersistentId>(root)
                        .is_some_and(|id| id.0 == source),
                "target has no file",
            )?;
            self.source_id_to_entity.remove(&source);
            self.ecs
                .entity_mut(root)
                .insert(DetachedRow(edit.address.clone(), None));
            self.ecs
                .resource_mut::<MountedFiles>()
                .edits
                .live
                .insert(path.clone(), root);
            return Ok(Branch {
                origin: AssetUid::NIL,
                parent: None,
                rows: vec![(source, root)],
                change: edit.change,
                groups: Vec::new(),
                deleted: false,
                redirected: HashSet::new(),
            });
        };
        let owner = self
            .ecs
            .resource::<MountedFiles>()
            .mounted
            .get(&id)
            .and_then(|c| c.placement);
        let key = scope(&edit.address);
        ensure(
            self.edit_scope(owner).as_ref() == Some(&key),
            "edit placement mismatch",
        )?;
        let origin = self.file_uid(id, owner);
        let parent = hierarchy::parent(&self.ecs, root).and_then(|p| self.instance_path(p));
        let rows: Vec<_> = hierarchy::subtree_if(&self.ecs, root, |e| {
            self.ecs.get::<CellMembership>(e) == Some(&CellMembership(id))
                && self.ecs.get::<PersistentId>(e).is_some()
        })
        .map(|e| (self.ecs.get::<PersistentId>(e).unwrap().0, e))
        .collect();
        ensure(!rows.is_empty(), "missing persistent edit identity")?;
        // Detaching is a change of ownership. Keep the live parent, local pose
        // and sibling slot until that parent actually leaves the World.
        let mut groups = vec![];
        for &(source, e) in &rows {
            let mut address = key.clone();
            address.path.push(source);
            let parent = self.ecs.get::<HlodMember>(e).map(|m| m.0);
            // Remember the file-local parent before removing membership. A
            // reloaded placement can assign different world-local group IDs.
            let local = parent.and_then(|id| match owner {
                None => Some(id),
                Some(anchor) => self
                    .ecs
                    .resource::<MountedFiles>()
                    .placements
                    .get(&anchor)?
                    .groups
                    .as_ref()?
                    .iter()
                    .find_map(|(&local, &mapped)| (mapped == id).then_some(local)),
            });
            groups.extend(local);
            if let Some(mut node) = self.ecs.get_mut::<LodLeases>(e) {
                let ready = std::mem::take(&mut node.reported_ready_as_child);

                if ready
                    && let Some(id) = parent
                    && let Some(mut table) = self.group_residency_mut()
                    && let Some(g) = table.get_mut(id)
                {
                    g.ready_children = g.ready_children.saturating_sub(1);
                }
            }
            self.ecs
                .entity_mut(e)
                .remove::<(
                    CellMembership,
                    LevelActivity,
                    FixedBounds,
                    FixedPlacement,
                    HlodMember,
                )>()
                .insert(DetachedRow(address.clone(), local));
            if id.is_persistent() {
                self.source_id_to_entity.remove(&source);
            }
            let mut files = self.ecs.resource_mut::<MountedFiles>();
            if let Some(file) = files.mounted.get_mut(&id) {
                file.source_id_to_entity.remove(&source);
            }
            files.edits.live.insert(address.path, e);
        }
        let mut files = self.ecs.resource_mut::<MountedFiles>();
        let mask = files.edits.suppressed.entry(key.clone()).or_default();
        // Restoring a second edit after a cross-file save must not let the
        // previous directory resurrect the old copy.
        let mut redirected = HashSet::new();
        for &(source, _) in &rows {
            if mask.insert(source, None).flatten().is_some() {
                redirected.insert(source);
            }
        }
        if !groups.is_empty() {
            let guards = files.edits.groups.entry(key).or_default();
            for &g in &groups {
                *guards.entry(g).or_default() += 1;
            }
        }
        Ok(Branch {
            origin,
            parent,
            rows,
            groups,
            deleted: false,
            redirected,
            change: edit.change,
        })
    }

    fn release_branch(
        &mut self,
        key: &EditAddress,
        b: &mut Branch,
        mut life: Option<&mut AssetLifecycleManager>,
    ) {
        if b.deleted {
            return;
        }
        let entities = b.rows.iter().map(|&(_, e)| e).collect::<Vec<_>>();
        let owned: crate::ecs::entity::EntityHashSet = entities.iter().copied().collect();
        self.protect_survivors(&entities, |_, child| owned.contains(&child));
        for view in &mut self.views {
            view.cameras
                .retain(|c| *c == view.main_camera || !entities.contains(c));
        }
        let mut departed = crate::scene::streaming::demand::Departed::default();
        self.release_entities_residency(&entities, &mut life, true, Some(&mut departed));
        departed.submit(&mut self.ecs);
        for &(id, e) in b.rows.iter().rev() {
            let mut path = key.path.clone();
            path.push(id);
            self.ecs
                .resource_mut::<MountedFiles>()
                .edits
                .live
                .remove(&path);
            let _ = self.ecs.try_despawn(e);
        }
        b.deleted = true;
    }

    fn restore_rows(
        &mut self,
        key: &EditAddress,
        b: &mut Branch,
        id: CellId,
        owner: Option<Entity>,
    ) -> Result<()> {
        let store = self
            .ecs
            .get_resource::<AssetStore>()
            .cloned()
            .ok_or_else(|| crate::foundation::Error("missing asset store".into()))?;
        let file = if let Some((_, _, m)) = self.map_directory(key.map) {
            self.read_cell(m, b.origin, &store)
        } else {
            if let Some(m) = self
                .streaming_state()
                .filter(|s| s.manifest.world_uid == key.map)
            {
                self.read_cell(&m.manifest, b.origin, &store)
            } else {
                store
                    .cell_by_uid(b.origin)
                    .map(|(_, c)| CellFile::Legacy(c))
            }
        }
        .ok_or_else(|| crate::foundation::Error("original Cell unavailable".into()))?;
        let ids: HashSet<_> = b.rows.iter().map(|r| r.0).collect();
        let groups = owner
            .and_then(|e| self.ecs.resource::<MountedFiles>().placements.get(&e))
            .and_then(|p| p.groups.clone());
        if let CellFile::Columns(cell) = &file {
            let placement = crate::scene::components::columns::ScenePlacement {
                cell_id: id,
                owner,
                groups: groups.as_deref(),
                target: self
                    .views
                    .first()
                    .map_or(TargetId(1), |v| v.viewport.target),
                store: &store,
            };
            let restored = self.restore_columns(cell, placement, &ids)?;
            for (source, e) in &mut b.rows {
                *e = restored[source];
            }
            b.deleted = false;
            return Ok(());
        }
        let (file, decoded) = file.records().unwrap();
        let skip = file
            .entities
            .iter()
            .filter(|r| !ids.contains(&r.id))
            .map(|r| r.id)
            .collect::<HashSet<_>>();
        ensure(
            file.entities.len() - skip.len() == ids.len(),
            "original rows no longer present",
        )?;
        let (rows, _, _) = self.spawn_cell_records(
            FilePlacement {
                id,
                owner,
                local_offset: file.local_offset,
                models: &file.models,
                groups: groups.as_deref(),
                decoded,
                skip: Some(&skip),
            },
            &file.entities,
            file.prepare_mount(false)?,
            &store,
            TargetId(1),
        )?;
        let entities: HashMap<_, _> = rows
            .iter()
            .map(|&e| (self.ecs.get::<PersistentId>(e).unwrap().0, e))
            .collect();
        for (source, e) in &mut b.rows {
            *e = entities[source];
        }
        b.deleted = false;
        Ok(())
    }

    fn return_branch(
        &mut self,
        key: &EditAddress,
        b: &mut Branch,
        action: ResidenceAction,
        life: Option<&mut AssetLifecycleManager>,
    ) -> Result<Option<CellId>> {
        let target = match action {
            ResidenceAction::Restore => (!b.origin.is_nil()).then_some(b.origin),
            ResidenceAction::Saved { cell } => cell,
            _ => unreachable!(),
        };
        let dest = target.and_then(|uid| self.destination(key, uid));
        if let Some((id, owner, active)) = dest {
            for &(source, _) in &b.rows {
                ensure(
                    self.entity_for_source_id(id, source).is_none(),
                    "target already has source row",
                )?;
            }
            if b.deleted {
                self.restore_rows(key, b, id, owner)?
            }
            ensure(
                b.rows.iter().all(|&(_, e)| self.ecs.contains_entity(e)),
                "detached branch no longer exists",
            )?;
            let root = b.rows[0].1;
            let authored = self.ecs.get::<Hierarchy>(root);
            let parent = if let Some(h) = authored {
                // Undo has already applied the source patch to the live row.
                // Resolve it against this placement, even after an eviction.
                if let Some(source) = h.parent {
                    let mut path = key.path.clone();
                    path.push(source);
                    Some(self.resolve_instance_path(&path).ok_or_else(|| {
                        crate::foundation::Error("edit parent is not resident".into())
                    })?)
                } else {
                    owner
                }
            } else if action == ResidenceAction::Restore {
                b.parent
                    .as_ref()
                    .and_then(|path| self.resolve_instance_path(path))
                    .or(owner)
            } else {
                hierarchy::parent(&self.ecs, root)
                    .filter(|&p| self.ecs.get::<CellMembership>(p) == Some(&CellMembership(id)))
                    .or(owner)
            };
            let ordered = authored.is_some();
            hierarchy::rebase(self, root, parent)?;
            if ordered {
                hierarchy::apply_source_order(&mut self.ecs, root, parent)?;
            }
            for &(source, e) in &b.rows {
                let group = self
                    .ecs
                    .get::<LodSpec>(e)
                    .map(|l| l.parent_group)
                    .unwrap_or_else(|| self.ecs.get::<DetachedRow>(e).and_then(|r| r.1))
                    .and_then(|g| self.mapped_group(owner, g));
                if target == Some(b.origin)
                    && !b.redirected.contains(&source)
                    && let Some(g) = group
                {
                    self.ecs.entity_mut(e).insert(HlodMember(g));
                }
                self.ecs
                    .entity_mut(e)
                    .remove::<DetachedRow>()
                    .insert((CellMembership(id), LevelActivity(active)));
                if id.is_persistent() {
                    self.source_id_to_entity.insert(source, e);
                }
                let mut files = self.ecs.resource_mut::<MountedFiles>();
                if let Some(cell) = files.mounted.get_mut(&id) {
                    cell.source_id_to_entity.insert(source, e);
                }
                let mut path = key.path.clone();
                path.push(source);
                files.edits.live.remove(&path);
            }
        } else {
            self.release_branch(key, b, life);
        }
        let mut files = self.ecs.resource_mut::<MountedFiles>();
        let edits = &mut files.edits;
        if let Some(mask) = edits.suppressed.get_mut(key) {
            for &(source, _) in &b.rows {
                if target == Some(b.origin) && !b.redirected.contains(&source) {
                    mask.remove(&source);
                } else {
                    mask.insert(source, target);
                }
            }
            if mask.is_empty() {
                edits.suppressed.remove(key);
            }
        }
        if target == Some(b.origin)
            && let Some(ids) = edits.groups.get_mut(key)
        {
            for group in &b.groups {
                if let Some(n) = ids.get_mut(group) {
                    *n = n.saturating_sub(1);
                    if *n == 0 {
                        ids.remove(group);
                    }
                }
            }
            if ids.is_empty() {
                edits.groups.remove(key);
            }
        }
        Ok(dest.map(|v| v.0))
    }

    fn process_edit(
        &mut self,
        edit: &ResidenceEdit,
        life: Option<&mut AssetLifecycleManager>,
    ) -> Result<(AssetUid, Option<CellId>)> {
        use ResidenceAction::*;
        let key = scope(&edit.address);
        let mut branch = match self
            .ecs
            .resource_mut::<MountedFiles>()
            .edits
            .branches
            .remove(&edit.address)
        {
            Some(branch) => branch,
            None if matches!(edit.action, Detach | Delete) => self.take_branch(edit)?,
            None => return Err(crate::foundation::Error("no dirty branch".into())),
        };
        let origin = branch.origin;
        let mut retain = true;
        let result = match edit.action {
            Detach if branch.deleted => Err(crate::foundation::Error(
                "restore deleted object before editing".into(),
            )),
            Detach | Delete => {
                branch.change = edit.change;
                if edit.action == Delete {
                    self.release_branch(&key, &mut branch, life);
                }
                Ok(None)
            }
            Restore | Saved { .. } => {
                if edit.change != branch.change {
                    Err(crate::foundation::Error("stale residence change".into()))
                } else {
                    let result = self.return_branch(&key, &mut branch, edit.action, life);
                    retain = result.is_err();
                    if retain {
                        self.retry_residence_change(edit, branch.deleted);
                    }
                    result
                }
            }
        };
        if retain {
            self.ecs
                .resource_mut::<MountedFiles>()
                .edits
                .branches
                .insert(edit.address.clone(), branch);
        }
        result.map(|resident| (origin, resident))
    }

    pub(in crate::scene) fn commit_residence(&mut self) {
        let edits = self.take_residence_edits();
        if edits.is_empty() {
            return;
        }
        let mut life = self.ecs.remove_resource::<AssetLifecycleManager>();
        for edit in edits {
            let result = self.process_edit(&edit, life.as_mut());
            let pending_change = self.pending_residence_change(&edit.address);
            let entity = self.resolve_instance_path(&edit.address.path);
            let (origin, resident, error) = match result {
                Ok((origin, id)) => (Some(origin), id, None),
                Err(error) => (None, None, Some(error.to_string())),
            };
            self.ecs
                .resource_mut::<MountedFiles>()
                .edits
                .receipts
                .push(ResidenceReceipt {
                    edit,
                    origin,
                    entity,
                    resident,
                    pending_change,
                    error,
                });
        }
        if let Some(life) = life {
            self.ecs.insert_resource(life);
        }
    }

    pub(in crate::scene) fn protect_groups(&self, output: &mut HashSet<u32>) {
        let files = self.ecs.resource::<MountedFiles>();
        for (key, ids) in &files.edits.groups {
            let owner = if key.path.is_empty() {
                None
            } else {
                let Some(anchor) = self.resolve_instance_path(&key.path) else {
                    continue;
                };
                if self
                    .ecs
                    .get::<LevelSpec>(anchor)
                    .is_none_or(|l| l.scene != key.map)
                {
                    continue;
                }
                Some(anchor)
            };
            for &g in ids.keys() {
                let mut cursor = self.mapped_group(owner, g);
                while let Some(id) = cursor {
                    if !output.insert(id) {
                        break;
                    }
                    cursor = self
                        .group_residency()
                        .and_then(|t| t.get(id))
                        .and_then(|g| g.parent_group_id);
                }
            }
        }
    }
}
