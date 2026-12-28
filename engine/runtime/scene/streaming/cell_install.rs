//! Version-bound file deliveries. IO has no access to ECS entities. Only the
//! exclusive streaming systems below consume the immutable local tables.
use super::*;
use crate::{
    application::{Application, WorldCommand},
    ecs::{Resource, WorldInstanceId},
    fileloader::{
        mount::{MapCell, MapFile},
        uid::AssetUid,
        world_format::{CellAsset, WorldManifest},
    },
    foundation::{Result, TargetId, ViewId, WorldId, ensure},
    scene::AssetStore,
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default, Resource)]
pub(super) struct MapFiles(HashMap<AssetUid, Directory>);

struct Directory {
    file: MapFile,
    manifest: Arc<WorldManifest>,
    cells: HashMap<AssetUid, MapCell>,
    revision: u64,
}

/// Submit Entry with Cell 0 together so a broken replacement cannot invalidate
/// the last directory. Evict follows the corresponding CPU lifecycle event.
pub enum MapDelivery {
    Entry(MapCell),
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
        world.receive_map(self.2)
    }
}

pub(super) enum CellFile {
    Legacy(Arc<CellAsset>),
    Map(MapCell),
}
impl std::ops::Deref for CellFile {
    type Target = CellAsset;
    fn deref(&self) -> &CellAsset {
        match self {
            Self::Legacy(c) => c,
            Self::Map(c) => &c.data.cell,
        }
    }
}

impl World {
    pub(super) fn receive_map(&mut self, delivery: MapDelivery) -> bool {
        let mut files = self.ecs.get_resource_or_init::<MapFiles>();
        match delivery {
            MapDelivery::Entry(root) => {
                let file = root.file.clone();
                let map = file.entry.manifest.world_uid;
                if root.data.uid != file.entry.manifest.persistent_section {
                    return false;
                }
                let revision = files.0.get(&map).map_or(1, |old| old.revision + 1);
                let manifest = Arc::new(file.entry.manifest.clone());
                files.0.insert(
                    map,
                    Directory {
                        file,
                        manifest,
                        cells: HashMap::from([(root.data.uid, root)]),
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
                dir.cells.insert(cell.data.uid, cell);
            }
            MapDelivery::Evict(file, id) => {
                let Some(dir) = files.0.get_mut(&file.entry.manifest.world_uid) else {
                    return false;
                };
                if !Arc::ptr_eq(&dir.file.entry, &file.entry) {
                    return false;
                }
                if id == file.uid {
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
                .then(|| dir.cells.get(&uid).cloned().map(CellFile::Map))
                .flatten();
        }
        store.section_by_uid(uid).map(|(_, c)| CellFile::Legacy(c))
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
        let (_, cameras, main) = world.spawn_section_records(
            crate::scene::FilePlacement {
                id: root.data.cell.section_id,
                owner: None,
                local_offset: root.data.cell.local_offset,
                groups: None,
                decoded: Some(&root),
            },
            &root.data.cell.entities,
            root.data.cell.prepare_mount(true)?,
            store,
            target,
        )?;
        world.finish_manifest(cameras, main, width, height, target, view)
    }
}
