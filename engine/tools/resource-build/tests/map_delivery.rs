use falx_build::{
    cook::{DiskCooker, LazyCooker, cooked_cache_rel_path, resolve_map_source},
    meta::CookPlatform,
    pak::package_column_map,
    partition::{BuiltMap, ColumnCook, world_manifest_uid_for_scene},
    project::Source,
    registry::scan_workspace,
    store::{MemoryWorkspaceStore, WorkspaceStore},
};
use falx_runtime::{
    fileloader::{
        ANDROID_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET, WEB_PACKAGE_TARGET,
        cooked::{CookedAsset, decompress_fcook_if_zstd, is_zstd_fcook},
        ecs_asset::{Document, Record},
        mount::{CookedMount, PakMount, PakV3Writer},
        streamer::AsyncAssetStreamer,
        uid::{AssetUid, ResourceKind},
        world_format::{
            cell_codec::{MapEntry, Purpose},
            columns::scene_registry,
        },
    },
    filesystem::{MemoryFileSystem, ready},
    foundation::Result,
    scene::components::{DisplayName, EditorOnly, Hierarchy, Level, Pose},
};
use std::collections::BTreeMap;

fn uid(n: u64) -> AssetUid {
    AssetUid::generate(13, n)
}

fn sources() -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for id in [1, 2] {
        let mut scene = Source::<false>(Document::new("scene", uid(id), format!("Scene{id}")));
        scene.next_id = 4;
        for n in 1..=3 {
            let mut row = Record::new(n);
            row.put(DisplayName {
                value: format!("Row{n}"),
            });
            row.put(Hierarchy {
                parent: (n == 3).then_some(2),
                order: n,
            });
            row.put(Pose::default());
            if n == 1 && id == 1 {
                row.put(Level {
                    scene: uid(2),
                    data_layers: vec![],
                });
            }
            if n == 2 {
                row.put(EditorOnly {});
            }
            scene.entities.push(row);
        }
        files.insert(
            format!("assets/level{id}.scene.toml"),
            scene.to_toml_bytes()?,
        );
    }
    Ok(files)
}

fn build(id: u64, platform: CookPlatform, purpose: Purpose) -> Result<BuiltMap> {
    let mut files = sources()?;
    let (registry, _) = scan_workspace(&mut files)?;
    let path = &registry.get(uid(id)).unwrap().source_file;
    let mut scene = falx_build::project::SceneToml::parse(path, &files[path])?;
    let cook = ColumnCook::new()?;
    resolve_map_source(&mut scene, purpose, Some(&cook), &registry, &|p| {
        Ok(files[p].clone())
    })?;
    cook.build_map_incremental(
        &scene,
        &registry,
        platform,
        purpose,
        &BTreeMap::new(),
        |_| unreachable!(),
    )
}

#[test]
fn release_index_reads_columns_on_demand_and_retries_a_damaged_cell() -> Result<()> {
    let registry = scene_registry()?;
    for target in [
        WEB_PACKAGE_TARGET,
        PC_VULKAN_PACKAGE_TARGET,
        ANDROID_PACKAGE_TARGET,
    ] {
        let platform = CookPlatform::from_pak_target(target)?;
        let mut map = build(1, platform, Purpose::Release)?;
        let mut level = build(2, platform, Purpose::Release)?;
        let mut inputs = package_column_map(&mut map)?;
        inputs.extend(package_column_map(&mut level)?);
        let bytes = PakV3Writer::write(target, &[], &inputs)?;
        let mount = |data| {
            ready(PakMount::open(
                MemoryFileSystem::from_file("map.fpak", data),
                "map.fpak",
                target,
            ))
        };
        let pak = mount(bytes.clone())?;
        let manifest = world_manifest_uid_for_scene(uid(1));
        let directory = ready(pak.read_entry_bytes(manifest))?;
        assert!(is_zstd_fcook(&directory));
        let entry = MapEntry::decode_v8(&directory)?;
        assert_eq!(entry.platform, platform.as_str());
        assert_eq!(entry.purpose, Purpose::Release);
        assert_eq!(entry.decode_hierarchy_v8(&map.hierarchy)?.len(), 1);
        let cell = entry.manifest.persistent_cell;
        assert_eq!(pak.entries()[&manifest].dependencies, [cell]);
        assert_eq!(pak.entries()[&cell].dependencies, [uid(2)]);
        let mut stream = AsyncAssetStreamer::default();
        assert_eq!(
            stream.enqueue_dependencies(&CookedAsset::Map(entry.clone().into())),
            [cell]
        );
        let pending = stream.next_batch_with_tickets();
        assert_eq!(pending.len(), 1);
        let (generation, first, requested) = pending[0];
        assert_eq!(requested, cell);
        let mut damaged = bytes;
        damaged[pak.entries()[&cell].offset as usize] ^= 1;
        let err = ready(mount(damaged)?.read_entry_bytes(cell)).unwrap_err();
        assert!(err.to_string().contains("hash"));
        assert!(stream.fail_ticket(generation, first, cell, err.to_string()));
        assert!(stream.invalidate(cell, Some(ResourceKind::Cell)));
        let (generation, retry, requested) = stream.next_batch_with_tickets()[0];
        assert_eq!(requested, cell);
        assert!(!stream.finish_read(generation, first, cell));
        let bytes = ready(pak.read_entry_bytes(cell))?;
        let raw = decompress_fcook_if_zstd(&bytes)?;
        let columns = entry.decode_cell_v8(cell, &raw, &registry)?;
        assert!(columns.cell_id.is_persistent());
        assert_eq!(columns.batches[0].ids, [1]);
        assert_eq!(columns.dependencies[0].uid, uid(2));
        assert!(stream.finish_read(generation, retry, cell));
        assert!(stream.next_batch().is_empty());

        // Only a client demand for the placement can start a second map read.
        let external = world_manifest_uid_for_scene(columns.dependencies[0].uid);
        assert!(stream.enqueue_demand(external, ResourceKind::WorldManifest, 1, true));
        let requests = stream.next_batch_with_tickets();
        assert_eq!(requests.len(), 1);
        let (generation, ticket, uid) = requests[0];
        assert_eq!(uid, external);
        let entry = MapEntry::decode_v8(&ready(pak.read_entry_bytes(uid))?)?;
        let persistent = entry.manifest.persistent_cell;
        assert_ne!(persistent, cell);
        assert!(stream.complete_ticket(
            generation,
            ticket,
            uid,
            &CookedAsset::Map(entry.clone().into())
        ));
        assert_eq!(stream.next_batch(), [(generation, persistent)]);
        let packed = ready(pak.read_entry_bytes(persistent))?;
        entry.prepare_cell_v8(persistent, &decompress_fcook_if_zstd(&packed)?, &registry)?;
        eprintln!(
            "{platform:?} startup={manifest}/{cell} retry={cell} demand={external}/{persistent}"
        );
    }
    Ok(())
}

#[test]
fn release_checks_the_whole_index_before_consuming_files() -> Result<()> {
    let mut map = build(1, CookPlatform::Pc, Purpose::Release)?;
    let id = map.entry.manifest.persistent_cell;
    let dependencies = std::mem::take(&mut map.reuse.get_mut(&id).unwrap().resources);
    assert!(package_column_map(&mut map).is_err());
    map.reuse.get_mut(&id).unwrap().resources = dependencies;
    let byte = map.cells[&id][0];
    map.cells.get_mut(&id).unwrap()[0] ^= 1;
    assert!(package_column_map(&mut map).is_err());
    map.cells.get_mut(&id).unwrap()[0] = byte;
    map.hierarchy[0] ^= 1;
    assert!(package_column_map(&mut map).is_err());
    map.hierarchy[0] ^= 1;
    assert_eq!(package_column_map(&mut map)?.len(), 2);
    for purpose in [Purpose::Play, Purpose::Edit] {
        assert!(package_column_map(&mut build(1, CookPlatform::Pc, purpose)?).is_err());
    }
    Ok(())
}

#[test]
fn release_repairs_same_size_cache_damage_from_source_in_both_stores() -> Result<()> {
    let mut files = sources()?;
    let (registry, _) = scan_workspace(&mut files)?;
    let platform = CookPlatform::Web;
    let path = cooked_cache_rel_path(platform, uid(1));
    LazyCooker::new(&mut files, &registry).cook_uid(uid(1), platform)?;
    let expected = files[&path].clone();
    files.get_mut(&path).unwrap()[0] ^= 1;
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let mut disk = DiskCooker::new(&store, &registry);
    assert_eq!(disk.cook_uid_bytes(uid(1), platform)?.1, expected);
    assert_eq!(store.read_file(&path)?, expected);
    assert_eq!(disk.stats.cache_misses, 1);
    assert_eq!(disk.cook_uid_bytes(uid(1), platform)?.1, expected);
    assert_eq!(disk.stats.cache_hits, 1);
    let mut memory = LazyCooker::new(&mut files, &registry);
    memory.cook_uid(uid(1), platform)?;
    memory.cook_uid(uid(1), platform)?;
    assert_eq!((memory.stats.cache_misses, memory.stats.cache_hits), (1, 1));
    assert_eq!(files[&path], expected);
    Ok(())
}
