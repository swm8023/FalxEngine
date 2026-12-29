//! Version-bound file deliveries. IO has no access to ECS entities. Only the
//! exclusive streaming systems below consume the immutable local tables.
use super::*;
use crate::{
    application::{Application, WorldCommand},
    ecs::{Resource, WorldInstanceId},
    fileloader::{
        mount::{ColumnCell, MapCell, MapFile},
        uid::{AssetUid, ResourceKind},
        world_format::{CellAsset, WorldManifest},
    },
    foundation::{Result, TargetId, ViewId, WorldId, ensure},
    scene::AssetStore,
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default, Resource)]
pub(super) struct MapFiles(HashMap<AssetUid, Directory>);

pub(super) struct Directory {
    pub file: MapFile,
    pub manifest: Arc<WorldManifest>,
    pub cells: HashMap<AssetUid, CellFile>,
    pub revision: u64,
}

/// Submit Entry with Cell 0 together so a broken replacement cannot invalidate
/// the last directory. Evict follows the corresponding CPU lifecycle event.
pub enum MapDelivery {
    Entry(MapCell),
    /// A nested Level replacement must name the directory it supersedes.
    Replace(MapFile, MapCell),
    Cell(MapCell),
    Evict(MapFile, AssetUid),
}
pub struct DeliverMap(pub WorldId, pub WorldInstanceId, pub MapDelivery);
impl WorldCommand for DeliverMap {
    type Reply = bool;
    fn apply(self, app: &mut Application) -> bool {
        let Some(world) = app.worlds.get_mut(&self.0) else {
            return false;
        };
        if world.instance_id != self.1 {
            return false;
        }
        let read = match &self.2 {
            MapDelivery::Entry(root) | MapDelivery::Replace(_, root) => Some((root.clone(), true)),
            MapDelivery::Cell(cell) => Some((cell.clone(), false)),
            MapDelivery::Evict(..) => None,
        };
        if !world.receive_map(self.2) {
            return false;
        }
        if let Some((cell, entry)) = read {
            let (_, version, _) = world.map_directory(cell.data.owner).unwrap();
            if entry {
                app.lifecycle.on_cpu_ready(
                    cell.file.uid,
                    ResourceKind::WorldManifest,
                    version,
                    cell.file.wire_bytes,
                );
            }
            app.lifecycle.on_cpu_ready(
                cell.data.uid,
                ResourceKind::Cell,
                version,
                crate::scene::assets::decoded_bytes(&cell.data),
            );
        }
        true
    }
}

#[derive(Clone)]
pub(super) enum CellFile {
    Legacy(Arc<CellAsset>),
    Map(MapCell),
    Columns(ColumnCell),
}

impl CellFile {
    pub fn records(&self) -> Option<(&CellAsset, Option<&MapCell>)> {
        match self {
            Self::Legacy(c) => Some((c, None)),
            Self::Map(c) => Some((&c.data.cell, Some(c))),
            Self::Columns(_) => None,
        }
    }

    pub fn count(&self) -> usize {
        match self {
            Self::Columns(c) => c.rows,
            Self::Map(c) => c.data.cell.entities.len(),
            Self::Legacy(c) => c.entities.len(),
        }
    }
}

impl Directory {
    pub fn columns(root: ColumnCell, revision: u64) -> Self {
        Self {
            file: root.map.file.clone(),
            manifest: Arc::new(root.map.entry().manifest.clone()),
            cells: HashMap::from([(root.uid, CellFile::Columns(root))]),
            revision,
        }
    }

    // Directory revisions are local to this World. A physical payload
    // that was evicted and fetched again needs a fresh lifecycle version.
    fn mark_ready(
        &self,
        life: &mut AssetLifecycleManager,
        uid: AssetUid,
        kind: ResourceKind,
        bytes: u64,
    ) {
        let version = life.entry(uid, kind).map_or(self.revision, |old| {
            self.revision.max(old.retired_version.saturating_add(1))
        });
        life.on_cpu_ready(uid, kind, version, bytes);
    }

    pub fn ready(&self, life: &mut AssetLifecycleManager) {
        self.mark_ready(
            life,
            self.file.uid,
            ResourceKind::WorldManifest,
            self.file.wire_bytes,
        );
        for cell in self.cells.values() {
            if let CellFile::Columns(cell) = cell {
                self.mark_ready(life, cell.uid, ResourceKind::Cell, cell.bytes());
            }
        }
    }
}

impl World {
    pub(super) fn column_directory(&self, map: AssetUid) -> Option<&Directory> {
        let dir = self.ecs.get_resource::<MapFiles>()?.0.get(&map)?;
        matches!(
            dir.cells.get(&dir.manifest.persistent_cell),
            Some(CellFile::Columns(_))
        )
        .then_some(dir)
    }

    pub(super) fn put_directory(&mut self, dir: Directory) {
        self.ecs
            .get_resource_or_init::<MapFiles>()
            .0
            .insert(dir.manifest.world_uid, dir);
    }

    pub(super) fn cache_columns(&mut self, cell: ColumnCell, life: &mut AssetLifecycleManager) {
        let mut files = self.ecs.resource_mut::<MapFiles>();
        let dir = files
            .0
            .get_mut(&cell.map.entry().manifest.world_uid)
            .unwrap();
        dir.mark_ready(life, cell.uid, ResourceKind::Cell, cell.bytes());
        dir.cells.insert(cell.uid, CellFile::Columns(cell));
    }

    /// Mirror CPU eviction in the directory that owns the immutable bytes.
    /// Removing either half of an idle Level's entry invalidates that pair.
    pub fn evict_column_file(&mut self, uid: AssetUid, kind: ResourceKind) {
        if !matches!(kind, ResourceKind::Cell | ResourceKind::WorldManifest) {
            return;
        }
        let root = self.root_scene_uid();
        let Some(mut files) = self.ecs.get_resource_mut::<MapFiles>() else {
            return;
        };
        files.0.retain(|&map, dir| {
            if !matches!(
                dir.cells.get(&dir.manifest.persistent_cell),
                Some(CellFile::Columns(_))
            ) {
                return true;
            }
            if (kind == ResourceKind::WorldManifest && uid == dir.file.uid)
                || (kind == ResourceKind::Cell && uid == dir.manifest.persistent_cell)
            {
                return map == root;
            }
            if kind == ResourceKind::Cell {
                dir.cells.remove(&uid);
            }
            true
        });
    }

    /// Construct the persistent file off to the side. The caller only replaces
    /// a live World after the entire file, including views, validates.
    pub fn from_column_map(
        id: WorldId,
        root: ColumnCell,
        store: &AssetStore,
        width: u32,
        height: u32,
        target: TargetId,
        view: ViewId,
    ) -> Result<Self> {
        ensure(root.id.is_persistent(), "expected persistent map Cell")?;
        let mut world = Self::new(id);
        let directory = Directory::columns(root.clone(), 1);
        world.post_process = directory.manifest.post_process;
        world.init_world_streaming(directory.manifest.clone());
        world.put_directory(directory);
        let (cameras, main) = world.mount_column_root(&root, store, target)?;
        world.finish_manifest(cameras, main, width, height, target, view)
    }

    pub(super) fn receive_map(&mut self, delivery: MapDelivery) -> bool {
        let root_map = self.root_scene_uid();
        let mut files = self.ecs.get_resource_or_init::<MapFiles>();
        let delivery = match delivery {
            MapDelivery::Replace(previous, root) => {
                if root_map == root.data.owner
                    || files
                        .0
                        .get(&root.data.owner)
                        .is_none_or(|d| !Arc::ptr_eq(&d.file.entry, &previous.entry))
                {
                    return false;
                }
                MapDelivery::Entry(root)
            }
            MapDelivery::Entry(ref root) if files.0.contains_key(&root.data.owner) => return false,
            other => other,
        };
        match delivery {
            MapDelivery::Replace(..) => unreachable!(),
            MapDelivery::Entry(root) => {
                let file = root.file.clone();
                let map = file.entry.manifest.world_uid;
                if root.data.uid != file.entry.manifest.persistent_cell {
                    return false;
                }
                let revision = files.0.get(&map).map_or(1, |old| old.revision + 1);
                let manifest = Arc::new(file.entry.manifest.clone());
                files.0.insert(
                    map,
                    Directory {
                        file,
                        manifest,
                        cells: HashMap::from([(root.data.uid, CellFile::Map(root))]),
                        revision,
                    },
                );
            }
            MapDelivery::Cell(cell) => {
                let Some(dir) = files.0.get_mut(&cell.data.owner) else {
                    return false;
                };
                if !Arc::ptr_eq(&dir.file.entry, &cell.file.entry) {
                    return false;
                }
                dir.cells.insert(cell.data.uid, CellFile::Map(cell));
            }
            MapDelivery::Evict(file, id) => {
                let Some(dir) = files.0.get_mut(&file.entry.manifest.world_uid) else {
                    return false;
                };
                if !Arc::ptr_eq(&dir.file.entry, &file.entry) {
                    return false;
                }
                if id == file.uid {
                    if root_map == file.entry.manifest.world_uid {
                        return false;
                    }
                    files.0.remove(&file.entry.manifest.world_uid);
                } else {
                    return dir.cells.remove(&id).is_some();
                }
            }
        }
        true
    }
    pub(super) fn map_directory(
        &self,
        map: AssetUid,
    ) -> Option<(AssetUid, u64, &Arc<WorldManifest>)> {
        let dir = self.ecs.get_resource::<MapFiles>()?.0.get(&map)?;
        Some((dir.file.uid, dir.revision, &dir.manifest))
    }
    pub(super) fn read_cell(
        &self,
        manifest: &Arc<WorldManifest>,
        uid: AssetUid,
        store: &AssetStore,
    ) -> Option<CellFile> {
        if let Some(dir) = self
            .ecs
            .get_resource::<MapFiles>()
            .and_then(|files| files.0.get(&manifest.world_uid))
        {
            return Arc::ptr_eq(manifest, &dir.manifest)
                .then(|| dir.cells.get(&uid).cloned())
                .flatten();
        }
        match store.map_cell(manifest, uid) {
            Ok(Some(cell)) => Some(CellFile::Map(cell)),
            Ok(None) => store.cell_by_uid(uid).map(|(_, c)| CellFile::Legacy(c)),
            Err(_) => None,
        }
    }

    /// Bootstrap before publishing this World. Child files still enter exclusively
    /// through commit_levels / commit_cells, including in a paused editor.
    #[allow(clippy::too_many_arguments)]
    pub fn from_map(
        id: WorldId,
        root: MapCell,
        store: &AssetStore,
        width: u32,
        height: u32,
        target: TargetId,
        view: ViewId,
    ) -> Result<Self> {
        let mut world = Self::new(id);
        ensure(
            world.receive_map(MapDelivery::Entry(root.clone())),
            "expected persistent map Cell",
        )?;
        let manifest = world.map_directory(root.data.owner).unwrap().2.clone();
        world.post_process = manifest.post_process;
        world.init_world_streaming(manifest);
        let (_, cameras, main) = world.spawn_cell_records(
            crate::scene::FilePlacement {
                id: root.data.cell.cell_id,
                owner: None,
                local_offset: root.data.cell.local_offset,
                models: &root.data.cell.models,
                groups: None,
                decoded: Some(&root),
                skip: None,
            },
            &root.data.cell.entities,
            root.data.cell.prepare_mount(true)?,
            store,
            target,
        )?;
        world.finish_manifest(cameras, main, width, height, target, view)
    }
}
