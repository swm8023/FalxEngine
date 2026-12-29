//! Generate the dense Play maps once, then run city_hlod_files in a fresh process.
#[allow(dead_code, unused_imports)]
#[path = "../../../runtime/tests/city_roam/city.rs"]
mod city;
use city::{LEVELS, metro};
use falx_build::{
    cook::{
        compress_fcook_bytes,
        map::{project_geometry, resolve_inputs},
    },
    meta::CookPlatform,
    partition::build_map,
    registry::AssetRegistry,
};
use falx_runtime::{
    fileloader::{
        ecs_asset::{Document, Record},
        uid::AssetUid,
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
    assert_eq!(MAP_VERSION, 7);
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
        let inputs = resolve_inputs(&doc, &models, |id| {
            let mesh = city::read(id);
            let raw = mesh.encode()?;
            let version = digest(&raw);
            if !output.files.contains(&id) {
                output.write(&dir, id, raw);
            }
            project_geometry(id, version, mesh)
        })
        .unwrap();
        let map = build_map(
            &doc,
            &AssetRegistry::default(),
            CookPlatform::Pc,
            Purpose::Play,
            "metro-v7",
            &inputs,
        )
        .unwrap();
        assert_eq!(map.entry.manifest.groups.len(), 65);
        assert_eq!(map.cells.len(), 66);
        assert_eq!(inputs.len(), 1 + 64 + 64 * 384);
        rows += inputs.len();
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
    use falx_runtime::fileloader::world_format::cell_codec::MapEntry;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification/ecs-v2-h-validation/maps");
    let read = |uid: AssetUid| fs::read(dir.join(uid.to_canonical())).unwrap();
    let mut count = 0;
    let mut objects = BTreeSet::new();
    for level in 0..LEVELS {
        let expected = metro::district(level);
        let mut id = expected.world_uid;
        id.0[0] = metro::MAP;
        let entry = MapEntry::decode(&read(id)).unwrap();
        assert_eq!(entry.manifest.world_uid, expected.world_uid);
        assert_eq!(entry.manifest.groups.len(), 65);
        assert_eq!(entry.manifest.cells.len(), 65);
        let hierarchy = entry.decode_hierarchy(&read(entry.hierarchy_uid)).unwrap();
        let mut rows = 0;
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
            let cell = entry.decode_cell(uid, &bytes).unwrap();
            if uid != root {
                assert!(entry.decode_cell(uid, &skyline).is_err());
            }
            rows += cell.instances.len();
            count += 1;
            objects.extend(cell.resources);
        }
        assert_eq!(rows, 1 + 64 + 64 * 384);
        assert_eq!(
            hierarchy.iter().filter(|row| row.cell.is_some()).count(),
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
    println!(
        "verified cells={count} resources={} meshes={meshes}",
        objects.len()
    );
}
