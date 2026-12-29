//! Virtual asset pack. A Level's 256 m square uses local coordinates around its placement.
//! Only materialize files requested by the real streaming systems, outside the frame timer.
use falx_runtime::{
    application::Application,
    fileloader::{
        cooked::{
            CellAsset, CellDesc, CellId, CookedAsset, MaterialOverride, MeshAsset,
            ResolvedMaterialV2, SceneAsset, SpatialAxes, StreamingBucketConfig, WorldManifest,
        },
        ecs_asset::Record,
        uid::{AssetUid, ResourceKind},
    },
    foundation::WorldId,
    gameplay::PlayConfig,
    scene::{
        assets::fallback_cube_mesh,
        components::{
            DisplayName, Hierarchy, LevelSpec, LodLevelSpec, LodSpec, MeshDefinition,
            MeshRendererSpec, Pose, Visible,
        },
        streaming::demand,
    },
};
use std::{collections::HashSet, time::Duration};

#[path = "metro.rs"]
pub mod metro;

const SIDE: u32 = 8;
pub const LEVELS: u32 = SIDE * SIDE;
const PER_LEVEL: u32 = SIDE * SIDE;
pub const CELLS: u32 = LEVELS * PER_LEVEL;
pub const MODELS: u32 = SIDE * SIDE;
const BLOCK_M: f32 = 32.;
const DISTRICT_M: f32 = BLOCK_M * SIDE as f32;
pub const WIDTH: f32 = DISTRICT_M * SIDE as f32;
pub const VARIANTS: u32 = 1024;
const LEVEL: u8 = 1;
const MANIFEST: u8 = 2;
const PERSISTENT: u8 = 3;
const CELL: u8 = 4;
const MESH: u8 = 5;
const MATERIAL: u8 = 6;
const LOAD_RANGE: f32 = 42.;
pub const WORLD: WorldId = WorldId(1);
pub type Point = [f32; 2];

pub fn report(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    let ms =
        |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1].as_secs_f64() * 1000.;
    println!(
        "{label}: n={} median={:.3} p95={:.3} p99={:.3} max={:.3} ms",
        samples.len(),
        ms(50),
        ms(95),
        ms(99),
        ms(100)
    );
}

pub struct Step {
    pub phase: &'static str,
    pub point: Point,
    pub checkpoint: bool,
}

// Camera moves at 45 m/s for the boundary crossing and 960 m/s for the stress pass.
// Holds provide time to drain the mount queue before checking expected residency.
pub fn route() -> Vec<Step> {
    let mut from = [208., 1024.];
    let mut steps = vec![];
    for (phase, to, frames, moving) in [
        ("cold", from, 20, false),
        ("still", from, 100, false),
        ("boundary", [304., 1024.], 128, true),
        ("intersection", [304., 1024.], 20, false),
        ("fast", [1968., 1024.], 104, true),
        ("east", [1968., 1024.], 20, false),
        ("backtrack", [304., 1024.], 104, true),
        ("back", [304., 1024.], 20, false),
        ("teleport", [1792., 1792.], 20, false),
        ("return", [304., 1024.], 20, false),
    ] {
        for i in 1..=frames {
            let point = if moving {
                std::array::from_fn(|a| from[a] + (to[a] - from[a]) * i as f32 / frames as f32)
            } else {
                to
            };
            steps.push(Step {
                phase,
                point,
                checkpoint: !moving && i == frames,
            });
        }
        from = to;
    }
    steps
}

pub fn camera(app: &mut Application, [x, z]: Point) {
    let mut pose = app.camera_pose().unwrap();
    pose.eye = [x, 6., z];
    pose.look_at = [x + 10., 4., z];
    app.set_camera(pose).unwrap();
}

fn uid(tag: u8, index: u32) -> AssetUid {
    let mut bytes = [0; 16];
    bytes[0] = tag;
    bytes[1..5].copy_from_slice(&index.to_le_bytes());
    AssetUid::from_bytes(bytes)
}

fn entity(id: u32, x: f32, z: f32) -> Record {
    let mut row = Record::new(id);
    row.put(DisplayName {
        value: format!("City-{id}"),
    });
    row.put(Hierarchy {
        parent: None,
        order: id - 1,
    });
    row.put(Visible { value: true });
    row.put(Pose {
        translation: [x, 0., z],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    row
}

pub fn start() -> Application {
    start_city(MANIFEST, true)
}

fn start_city(manifest: u8, stream_levels: bool) -> Application {
    assert_eq!(WIDTH, 2048.);
    assert_eq!(LEVELS, 64);
    assert_eq!(CELLS, 4096);
    assert_eq!(CELLS * MODELS, 262_144);
    let mut app = Application::default();
    let mut scene = SceneAsset {
        name: "City".into(),
        ..Default::default()
    };
    for i in 0..LEVELS {
        let level = uid(LEVEL, i);
        app.assets.register_world_manifest(level, uid(manifest, i));
        let center = |coord| (coord as f32 + 0.5) * DISTRICT_M;
        let mut row = entity(i + 1, center(i % SIDE), center(i / SIDE));
        row.put(LevelSpec {
            scene: level,
            data_layers: vec![],
        });
        if stream_levels {
            row.put(LodSpec {
                lod_range: Some(245.),
                preload_margin_ratio: 0.1,
                hysteresis_ratio: 0.08,
                ..Default::default()
            });
        }
        scene.entities.push(row);
    }
    app.start_play_session(
        PlayConfig::default(),
        Some(uid(LEVEL, LEVELS)),
        &scene,
        1280,
        720,
    )
    .unwrap();
    app
}

fn corner(local: u32) -> (f32, f32) {
    let min = |x| x as f32 * BLOCK_M - DISTRICT_M * 0.5;
    (min(local % SIDE), min(local / SIDE))
}

fn manifest(level: u32) -> WorldManifest {
    assert!(level < LEVELS);
    let cells = (0..PER_LEVEL)
        .map(|local| {
            let (x, z) = corner(local);
            CellDesc {
                cell_id: CellId(local + 1),
                label: format!("block-{local}"),
                bucket_range: 64.,
                cell_coord: [(local % SIDE) as i32 - 4, 0, (local / SIDE) as i32 - 4],
                aabb_min: [x, 0., z],
                aabb_max: [x + BLOCK_M, 20., z + BLOCK_M],
                load_range: LOAD_RANGE,
                unload_range: 48.,
                always_loaded: false,
                is_manual: false,
                data_layers: vec![],
                cell_uid: uid(CELL, level * PER_LEVEL + local),
                entity_count: MODELS,
                estimated_gpu_bytes: 0,
            }
        })
        .collect();
    WorldManifest {
        world_uid: uid(LEVEL, level),
        name: format!("district-{level}"),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: SpatialAxes::Xz,
        buckets: StreamingBucketConfig::default_buckets(),
        data_layers: vec![],
        persistent_cell: uid(PERSISTENT, level),
        cells,
        groups: vec![],
    }
}

fn model_uid(mut geometry: AssetUid) -> AssetUid {
    // Keep the geometry tag useful to the benchmark, while distinguishing the two assets.
    geometry.0[15] = 1;
    geometry
}

fn model_definition(
    logical: AssetUid,
    tiers: &[AssetUid],
    lod: Option<&LodSpec>,
) -> MeshDefinition {
    let info: std::collections::BTreeMap<_, _> = tiers
        .iter()
        .map(|&id| {
            let CookedAsset::Mesh(mesh) = read(id) else {
                panic!("expected geometry {id}")
            };
            (id, mesh.geometry_info())
        })
        .collect();
    MeshDefinition::from_geometries("city", 0, logical, tiers, lod, |id| info.get(&id)).unwrap()
}

fn block(index: u32) -> CellAsset {
    assert!(index < CELLS);
    let level = index / PER_LEVEL;
    let local = index % PER_LEVEL;
    let (x, z) = corner(local);
    let col = level % SIDE * SIDE + local % SIDE;
    let row = level / SIDE * SIDE + local / SIDE;
    let mut models = std::collections::BTreeMap::new();
    let entities = (0..MODELS)
        .map(|slot| {
            let offset = |n| (n as f32 + 0.5) * (BLOCK_M / SIDE as f32);
            let mut model = entity(
                local * MODELS + slot + 1,
                x + offset(slot % SIDE),
                z + offset(slot / SIDE),
            );
            let variant = ((col + 5 * row) * MODELS + slot) % VARIANTS;
            let mut mesh = uid(MESH, variant);
            let mut material_overrides = vec![MaterialOverride {
                slot: "wall".into(),
                material: uid(MATERIAL, variant % 32),
                lod: None,
            }];
            if !(slot + row).is_multiple_of(4) {
                mesh = model_uid(mesh);
                model.put(LodSpec {
                    lod_range: Some(112.),
                    entry_lod: 1,
                    levels: [28., 112.]
                        .map(|threshold| LodLevelSpec { threshold })
                        .to_vec(),
                    ..Default::default()
                });
                models.insert(
                    mesh,
                    model_definition(
                        mesh,
                        &[uid(MESH, variant), uid(MESH, variant + VARIANTS)],
                        model.read::<LodSpec>().unwrap().as_ref(),
                    ),
                );
                if slot.is_multiple_of(2) {
                    material_overrides.push(MaterialOverride {
                        slot: "wall".into(),
                        material: uid(MATERIAL, 32 + variant % 8),
                        lod: Some(1),
                    });
                }
            }
            model.put(MeshRendererSpec {
                mesh,
                material_overrides,
                cast_shadow: true,
                receive_shadow: true,
                lightmap: None,
                reflection_plane: None,
                render_layer_mask: 1,
            });
            model
        })
        .collect();
    CellAsset {
        cell_id: CellId(local + 1),
        name: format!("block-{index}"),
        models,
        entities,
        ..Default::default()
    }
}

fn cuboid(slot: &str, w: f32, h: f32, d: f32, base: f32) -> MeshAsset {
    let mut mesh = fallback_cube_mesh();
    for v in &mut mesh.vertices {
        let [x, y, z] = v.position;
        v.position = [x * w, base + (y + 0.5) * h, z * d];
    }
    mesh.aabb_min = [-w * 0.5, base, -d * 0.5];
    mesh.aabb_max = [w * 0.5, base + h, d * 0.5];
    let sub = &mut mesh.submeshes[0];
    sub.slot_id = slot.into();
    sub.name = slot.into();
    sub.default_material = Some(uid(MATERIAL, 40));
    sub.aabb_min = mesh.aabb_min;
    sub.aabb_max = mesh.aabb_max;
    mesh
}

// 16 widths × 8 depths × 8 heights, with a second, inset roof submesh on LOD0.
fn building(index: u32) -> MeshAsset {
    assert!(index < 2 * VARIANTS);
    let w = 1.8 + (index % 16) as f32 * 0.1;
    let d = 1.8 + (index / 16 % 8) as f32 * 0.2;
    let h = 4. + (index / 128 % 8) as f32 * 2.;
    if index >= VARIANTS {
        return cuboid("wall", w, h, d, 0.);
    }
    let mut mesh = cuboid("wall", w, h - 1., d, 0.);
    let mut roof = cuboid("roof", w * 0.7, 1., d * 0.7, h - 1.);
    roof.submeshes[0].first_index = mesh.indices.len() as u32;
    let base = mesh.vertices.len() as u32;
    mesh.indices.extend(roof.indices.iter().map(|i| i + base));
    mesh.vertices.extend(roof.vertices);
    mesh.submeshes.extend(roof.submeshes);
    mesh.aabb_max[1] = h;
    mesh
}

pub fn read(id: AssetUid) -> CookedAsset {
    let n = u32::from_le_bytes(id.0[1..5].try_into().unwrap());
    match id.0[0] {
        MANIFEST => CookedAsset::WorldManifest(manifest(n)),
        PERSISTENT => CookedAsset::Cell(CellAsset {
            cell_id: CellId(0),
            name: format!("district-{n}"),
            ..Default::default()
        }),
        CELL => CookedAsset::Cell(block(n)),
        MESH => CookedAsset::Mesh(building(n)),
        MATERIAL => CookedAsset::Material(ResolvedMaterialV2::default_standard_lit()),
        tag => metro::read(tag, n),
    }
}

pub fn assert_settled(app: &Application, phase: &str, [x, z]: Point) {
    let world = &app.worlds[&WORLD];
    let progress = demand::scene_progress(&world.ecs, &app.lifecycle);
    let blocks: HashSet<_> = world
        .active_cells()
        .filter(|c| !c.local_id.is_persistent())
        .map(|c| (c.placement.unwrap(), c.local_id))
        .collect();
    // Check the expected world-space footprint independently of the streaming index.
    // Cells in the hysteresis band may legitimately differ on a return trip.
    for i in 0..CELLS {
        let col = i % (SIDE * SIDE);
        let row = i / (SIDE * SIDE);
        let distance =
            |p: f32, c: u32| ((p - (c as f32 + 0.5) * BLOCK_M).abs() - BLOCK_M * 0.5).max(0.);
        if distance(x, col).hypot(distance(z, row)) <= LOAD_RANGE {
            let placement = world.source_id_to_entity[&(1 + col / SIDE + row / SIDE * SIDE)];
            let local = CellId(1 + col % SIDE + row % SIDE * SIDE);
            assert!(
                blocks.contains(&(placement, local)),
                "{phase}: missing block {col},{row}"
            );
        }
    }
    let primitives = &app.render_scenes[&WORLD].primitives;
    let mut coarse = 0;
    let mut overrides = 0;
    for p in primitives {
        assert!(p.bounds_valid && p.desc.visible);
        let mesh = p.desc.mesh.uid;
        assert_eq!(mesh.0[0], MESH);
        assert!(app.lifecycle.is_gpu_ready(mesh, ResourceKind::Mesh));
        let n = u32::from_le_bytes(mesh.0[1..5].try_into().unwrap());
        let tier = n >= VARIANTS;
        let per_lod = tier && n.is_multiple_of(2);
        coarse += usize::from(tier);
        overrides += usize::from(per_lod);
        let wall = if per_lod { 32 + n % 8 } else { n % 32 };
        assert_eq!(p.desc.materials[0].unwrap().uid, uid(MATERIAL, wall));
        if !tier {
            assert_eq!(p.desc.materials[1].unwrap().uid, uid(MATERIAL, 40));
        }
    }
    println!(
        "{phase}: cells={} primitives={} coarse={coarse} overrides={overrides} progress={progress:?}",
        blocks.len(),
        primitives.len()
    );
    assert!(progress.total > 0 && progress.is_gpu_ready());
    assert_eq!(primitives.len(), blocks.len() * MODELS as usize);
    assert!(0 < overrides && overrides < coarse && coarse < primitives.len());
}
