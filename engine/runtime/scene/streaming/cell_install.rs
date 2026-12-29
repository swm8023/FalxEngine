//! Version-bound file deliveries. IO has no access to ECS entities. Only the
//! exclusive streaming systems below consume the immutable local tables.
use super::*;
use crate::{
    ecs::Resource,
    fileloader::{
        mount::{ColumnCell, ColumnMap},
        uid::{AssetUid, ResourceKind},
        world_format::{CellAsset, CellId, WorldManifest},
    },
    foundation::{Result, TargetId, ViewId, WorldId, ensure},
    scene::AssetStore,
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default, Resource)]
pub(super) struct MapFiles(HashMap<AssetUid, Directory>);

pub(super) struct Directory {
    pub file: ColumnMap,
    pub manifest: Arc<WorldManifest>,
    pub cells: HashMap<AssetUid, ColumnCell>,
    pub revision: u64,
    /// Only Levels opened from the shared store track subsequent slot updates.
    pub store_version: Option<u64>,
}

#[derive(Clone)]
pub(super) enum CellFile {
    Source(Arc<CellAsset>),
    Columns(ColumnCell),
}
impl CellFile {
    pub fn count(&self) -> usize {
        match self {
            Self::Columns(c) => c.rows,
            Self::Source(c) => c.entities.len(),
        }
    }
    pub fn id(&self) -> CellId {
        match self {
            Self::Columns(c) => c.id,
            Self::Source(c) => c.cell_id,
        }
    }
}

impl Directory {
    pub fn columns(root: ColumnCell, revision: u64) -> Self {
        Self {
            file: root.map.clone(),
            manifest: Arc::new(root.map.entry().manifest.clone()),
            cells: HashMap::from([(root.uid, root)]),
            revision,
            store_version: None,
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
            self.mark_ready(life, cell.uid, ResourceKind::Cell, cell.bytes());
        }
    }
}

impl World {
    pub(super) fn column_directory(&self, map: AssetUid) -> Option<&Directory> {
        self.ecs.get_resource::<MapFiles>()?.0.get(&map)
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
        dir.cells.insert(cell.uid, cell);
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
        if let Some(dir) = self.column_directory(manifest.world_uid) {
            if !Arc::ptr_eq(manifest, &dir.manifest) {
                return None;
            }
            if let Some(c) = dir.cells.get(&uid) {
                return Some(CellFile::Columns(c.clone()));
            }
            let cell = store.map_cell(manifest, uid).ok()??;
            if Arc::ptr_eq(&dir.file.entry, &cell.map.entry) {
                return Some(CellFile::Columns(cell));
            }
            // A re-fetch of the same immutable directory has a new Arc.
            if dir.file.entry.revision != cell.map.revision || dir.file.uid != cell.map.uid {
                return None;
            }
            return cell.rebind(&dir.file).ok().map(CellFile::Columns);
        }
        match store.map_cell(manifest, uid) {
            Ok(Some(cell)) => Some(CellFile::Columns(cell)),
            Ok(None) => store.cell_by_uid(uid).map(|(_, c)| CellFile::Source(c)),
            Err(_) => None,
        }
    }
}
