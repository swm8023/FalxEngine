//! Generate the dense Play maps once, then run city_hlod_files in a fresh process.
#[allow(dead_code, unused_imports)]
#[path = "../../../runtime/tests/city_roam/city.rs"]
mod city;
use city::{LEVELS, metro};
use falx_build::{
    cook::{compress_fcook_bytes, map::project_geometry},
    meta::CookPlatform,
    partition::{BuiltMap, ColumnCook},
    registry::{AssetRecord, AssetRegistry},
};
use falx_runtime::{
    fileloader::{
        ecs_asset::{Document, Record},
        uid::{AssetUid, PackagePath, ResourceKind},
        world_format::cell_codec::{MAP_VERSION, Purpose, digest},
    },
    scene::components::{CellBox, CellBoxMode, DisplayName, Hierarchy, Pose},
};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn source(level: u32) -> Document {
    let manifest = metro::district(level);
    let mut doc = Document::new("scene", manifest.world_uid, manifest.name);
    let mut root = metro::proxy_page(level, true).entities.pop().unwrap();
    root.put(CellBox {
        mode: CellBoxMode::Persistent,
        ..Default::default()
    });
    doc.entities.push(root);
    for (i, desc) in manifest.cells.into_iter().enumerate() {
        let id = 100 + i as u32;
        let mut marker = Record::new(id);
        marker.put(DisplayName { value: desc.label });
        marker.put(Hierarchy {
            parent: None,
            order: id,
        });
        marker.put(Pose {
            translation: [0.; 3],
            rotation: [0.; 3],
            scale: [1.; 3],
        });
        marker.put(CellBox {
            mode: CellBoxMode::Manual,
            load_range: Some(desc.load_range),
            unload_range: Some(desc.unload_range),
            bounds_override: Some((desc.aabb_min, desc.aabb_max)),
            ..Default::default()
        });
        doc.entities.push(marker);
        let cell = if desc.cell_id == metro::PROXY_CELL {
            metro::proxy_page(level, false)
        } else {
            metro::detail(level * 64 + i as u32)
        };
        for (order, mut row) in cell.entities.into_iter().enumerate() {
            row.put(Hierarchy {
                parent: Some(id),
                order: order as u32,
            });
            doc.entities.push(row);
        }
    }
    doc.next_id = metro::RECORD_BASE + 64 * metro::PER_BLOCK;
    doc
}

fn build_district(
    doc: &Document,
    models: std::collections::BTreeMap<AssetUid, falx_runtime::scene::components::MeshDefinition>,
    load: impl FnMut(
        AssetUid,
    ) -> falx_runtime::foundation::Result<falx_build::cook::map::GeometryProjection>,
) -> falx_runtime::foundation::Result<BuiltMap> {
    let mut registry = AssetRegistry {
        models,
        ..Default::default()
    };
    let mut resources = BTreeSet::new();
    for model in registry.models.values() {
        resources.extend(falx_build::mesh_source::references(model));
    }
    for row in &doc.entities {
        resources.extend(
            row.all_package_dependencies()
                .into_iter()
                .filter(|id| !registry.models.contains_key(id)),
        );
    }
    for id in resources {
        let asset = city::read(id);
        let kind = asset.kind();
        assert!(matches!(kind, ResourceKind::Mesh | ResourceKind::Material));
        registry.insert(AssetRecord {
            uid: id,
            kind,
            package_path: PackagePath::parse(&format!("/assets/{id}"))?,
            source_hash: digest(&asset.encode()?),
            source_file: format!("assets/{id}"),
            meta_file: None,
            sub_index: None,
            sub_name: None,
            is_builtin: false,
        })?;
    }
    ColumnCook::new()?.build_map_incremental(
        doc,
        &registry,
        CookPlatform::Pc,
        Purpose::Play,
        &Default::default(),
        load,
    )
}

#[test]
fn city_district_uses_production_columns() {
    let mut doc = source(0);
    let models = metro::cook_source(&mut doc);
    let map = build_district(&doc, models, |id| {
        let mesh = city::read(id);
        project_geometry(id, digest(&mesh.encode()?), mesh)
    })
    .unwrap();
    assert_eq!(map.entry.manifest.groups.len(), 65);
    let dir = map.entry.encode().unwrap();
    assert_eq!(dir[8..12], 8u32.to_le_bytes());
    let reader =
        falx_runtime::fileloader::mount::ColumnMap::decode(AssetUid::generate(71, 1), &dir)
            .unwrap();
    assert_eq!(
        reader
            .entry()
            .decode_hierarchy(&map.hierarchy)
            .unwrap()
            .iter()
            .filter(|r| r.cell.is_some())
            .count(),
        1 + 64 + 64 * 384
    );
    let mut count = 0;
    for (uid, bytes) in map.cells {
        let file = reader.prepare_cell(uid, &bytes).unwrap();
        if file.rows() == metro::PER_BLOCK as usize {
            count += 1;
        }
    }
    assert_eq!(count, 64);
}

#[derive(Default)]
struct Output {
    files: BTreeSet<AssetUid>,
    raw: usize,
    stored: usize,
    save: Duration,
}

impl Output {
    fn write(&mut self, dir: &Path, id: AssetUid, bytes: Vec<u8>) {
        let start = Instant::now();
        assert!(self.files.insert(id));
        self.raw += bytes.len();
        let packed = compress_fcook_bytes(bytes).unwrap();
        self.stored += packed.len();
        fs::write(dir.join(id.to_canonical()), packed).unwrap();
        self.save += start.elapsed();
    }
}

#[test]
#[ignore = "64 real Play maps and their geometry, requires isolated verification directory"]
fn city_cook() {
    assert_eq!(MAP_VERSION, 8);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification/ecs-v2-h-validation/maps");
    fs::create_dir_all(&dir).unwrap();
    let mut output = Output::default();
    let mut generated = Duration::ZERO;
    let start = Instant::now();
    let mut dependencies = BTreeSet::new();
    let mut rows = 0;
    for level in 0..LEVELS {
        let t = Instant::now();
        let mut doc = source(level);
        let models = metro::cook_source(&mut doc);
        generated += t.elapsed();
        let map = build_district(&doc, models, |id| {
            let mesh = city::read(id);
            let raw = mesh.encode()?;
            let version = digest(&raw);
            if !output.files.contains(&id) {
                output.write(&dir, id, raw);
            }
            project_geometry(id, version, mesh)
        })
        .unwrap();
        assert_eq!(map.entry.manifest.groups.len(), 65);
        assert_eq!(map.cells.len(), 66);
        let count = 1 + map
            .entry
            .manifest
            .cells
            .iter()
            .map(|d| d.entity_count as usize)
            .sum::<usize>();
        assert_eq!(count, 1 + 64 + 64 * 384);
        rows += count;
        if level == 0 {
            for s in &map.entry.manifest.cells {
                if s.entity_count == 64 || s.label == "block-0" {
                    println!(
                        "{} load={} unload={} count={}",
                        s.label, s.load_range, s.unload_range, s.entity_count
                    );
                }
            }
        }
        dependencies.extend(map.dependencies);
        for (id, bytes) in map.cells {
            output.write(&dir, id, bytes);
        }
        output.write(&dir, map.entry.hierarchy_uid, map.hierarchy);
        // The virtual and disk hosts share the same manifest lookup keys.
        let mut id = map.entry.manifest.world_uid;
        id.0[0] = metro::MAP;
        output.write(&dir, id, map.entry.encode().unwrap());
        println!("cooked {} levels in {:?}", level + 1, start.elapsed());
    }
    for id in dependencies {
        if !output.files.contains(&id) {
            output.write(&dir, id, city::read(id).encode().unwrap());
        }
    }
    let elapsed = start.elapsed();
    println!(
        "rows={rows} generated={generated:?} cook={:?} compress_write={:?} total={elapsed:?} files={} raw={} stored={}",
        elapsed - generated - output.save,
        output.save,
        output.files.len(),
        output.raw,
        output.stored
    );
}

#[test]
#[ignore = "read back all published files after measuring the first route"]
fn city_verify() {
    use falx_runtime::fileloader::world_format::{cell_codec::MapEntry, columns::scene_registry};
    assert_eq!(MAP_VERSION, 8);
    let registry = scene_registry().unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification/ecs-v2-h-validation/maps");
    let read = |uid: AssetUid| fs::read(dir.join(uid.to_canonical())).unwrap();
    let mut count = 0;
    let (mut buildings, mut cars, mut proxies) = (0, 0, 0);
    let mut objects = BTreeSet::new();
    for level in 0..LEVELS {
        let expected = metro::district(level);
        let mut id = expected.world_uid;
        id.0[0] = metro::MAP;
        let entry = MapEntry::decode(&read(id)).unwrap();
        assert_eq!(entry.purpose, Purpose::Play);
        assert_eq!(entry.platform, "pc");
        assert_eq!(entry.manifest.world_uid, expected.world_uid);
        assert_eq!(entry.manifest.groups.len(), 65);
        assert_eq!(entry.manifest.cells.len(), 65);
        let hierarchy = entry.decode_hierarchy(&read(entry.hierarchy_uid)).unwrap();
        let mut rows = BTreeSet::new();
        let mut blocks = BTreeSet::new();
        let root = entry.manifest.persistent_cell;
        let skyline = read(root);
        for uid in entry
            .manifest
            .cells
            .iter()
            .map(|s| s.cell_uid)
            .chain([root])
        {
            let bytes = read(uid);
            let raw = falx_runtime::fileloader::cooked::decompress_fcook_if_zstd(&bytes).unwrap();
            let cell = entry.decode_cell_v8(uid, &raw, &registry).unwrap();
            if uid != root {
                let wrong =
                    falx_runtime::fileloader::cooked::decompress_fcook_if_zstd(&skyline).unwrap();
                assert!(entry.decode_cell_v8(uid, &wrong, &registry).is_err());
            }
            // Check the full corpus here. Decoding the same columns a second
            // time in the benchmark host would inflate first-read wall time.
            let n: usize = cell.batches.iter().map(|b| b.ids.len()).sum();
            let detail = n == metro::PER_BLOCK as usize;
            if detail {
                let table = |key: &str| cell.shared.iter().find(|t| t.key == key).unwrap().rows;
                assert_eq!((table("models"), table("rules")), (264, 1));
                assert_eq!(cell.batches.len(), 2);
                let block = (cell.batches[0].ids[0] - metro::RECORD_BASE) / metro::PER_BLOCK;
                assert!(block < 64 && blocks.insert(block));
                let first = metro::RECORD_BASE + block * metro::PER_BLOCK;
                for batch in &cell.batches {
                    let lod = batch.columns.iter().any(|c| c.key == "falx.lod");
                    for &id in &batch.ids {
                        assert!((first..first + metro::PER_BLOCK).contains(&id));
                        assert_eq!(lod, id - first < metro::BUILDINGS);
                    }
                    if lod {
                        buildings += batch.ids.len();
                    } else {
                        cars += batch.ids.len();
                    }
                }
            } else {
                assert_eq!(n, if uid == root { 1 } else { 64 });
                proxies += n;
            }
            for batch in &cell.batches {
                assert!(batch.columns.iter().any(|c| c.key == "falx.mesh_renderer"));
                for &id in &batch.ids {
                    assert!(rows.insert((id, uid)));
                }
            }
            count += 1;
            objects.extend(cell.dependencies.iter().map(|d| d.uid));
        }
        assert_eq!(blocks.len(), 64);
        assert_eq!(rows.len(), 1 + 64 + 64 * 384);
        assert_eq!(
            hierarchy
                .iter()
                .filter_map(|r| Some((r.id, r.cell?)))
                .collect::<BTreeSet<_>>(),
            rows
        );
    }
    let mut meshes = 0;
    for id in &objects {
        let asset = falx_runtime::fileloader::cooked::CookedAsset::decode_auto(&read(*id)).unwrap();
        if let falx_runtime::fileloader::cooked::CookedAsset::Mesh(m) = asset {
            m.validate().unwrap();
            meshes += 1;
        }
    }
    assert_eq!(meshes, 64 + 4096 + 4096 * 4 + 8);
    assert_eq!((buildings, cars, proxies), (1_048_576, 524_288, 4_160));
    assert_eq!(count, 4_224);
    println!(
        "verified cells={count} resources={} meshes={meshes} buildings={buildings} cars={cars} proxies={proxies}",
        objects.len()
    );
}
