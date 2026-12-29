//! Dense counterpart to the small city. The same virtual files are consumed by
//! CPU Play and Vulkan. Only the district skyline lives in persistent Cells.
use super::*;
#[path = "metro_audit.rs"]
mod audit;
pub use audit::Audit;
use falx_runtime::{
    application::WorldCommand,
    ecs::{Added, Commands, Component, Entity, IntoScheduleConfigs, Query, Without},
    fileloader::{cooked::GroupDesc, ecs_asset::PersistentId},
    scene::{LocalTransform, MeshRenderer, streaming::lod_cut::LodCutNode},
};

pub(crate) const MAP: u8 = 10;
pub(crate) const SKYLINE: u8 = 11;
pub(crate) const PROXIES: u8 = 12;
pub(crate) const DETAIL: u8 = 13;
const DISTRICT_MESH: u8 = 14;
const BLOCK_MESH: u8 = 15;
const BUILDING: u8 = 16;
const CAR: u8 = 17;

pub(crate) const GRID: u32 = 16;
pub(crate) const BUILDINGS: u32 = GRID * GRID;
pub(crate) const TRAFFIC: u32 = 128;
pub(crate) const PER_BLOCK: u32 = BUILDINGS + TRAFFIC;
const TYPES: u32 = 4096;
pub(crate) const THRESHOLDS: [f32; 4] = [28., 52., 80., 160.];
pub(crate) const DETAIL_RANGE: f32 = 100.;
pub(crate) const DISTRICT_RANGE: f32 = 330.;
const ROOT: u32 = PER_LEVEL + 1;
pub(crate) const PROXY_CELL: CellId = CellId(ROOT);
const FAR: [f32; 2] = [-512., WIDTH * 0.5];
pub(crate) const RECORD_BASE: u32 = 1000;

pub fn start() -> Application {
    assert_eq!(CELLS * BUILDINGS, 1_048_576);
    // All 64 placement files supply the coarsest cut even after a teleport.
    // Their child proxy pages and detail files stream independently.
    start_with_files(false)
}

pub fn start_with_files(_files: bool) -> Application {
    let mut app = start_city(MAP, false);
    struct InstallTraffic;
    impl WorldCommand for InstallTraffic {
        type Reply = ();
        fn apply(self, app: &mut Application) {
            app.worlds
                .get_mut(&WORLD)
                .unwrap()
                .systems
                .add_systems((attach_traffic, drive).chain());
        }
    }
    app.dispatch(InstallTraffic);
    app
}

// Only a newly mounted vehicle needs its route derived from the file ID.
// Ordinary fixed renderers stay out of the motion query, even without LOD.
#[derive(Component)]
pub(crate) struct TrafficLane {
    pub(crate) origin: f32,
    pub(crate) step: f32,
}

type Arrivals = (
    Added<MeshRenderer>,
    Without<LodCutNode>,
    Without<TrafficLane>,
);
pub(crate) fn attach_traffic(
    mut commands: Commands,
    arrivals: Query<(Entity, &PersistentId, &MeshRenderer), Arrivals>,
    models: Option<falx_runtime::ecs::Res<falx_runtime::scene::MeshDescriptors>>,
) {
    for (entity, id, mesh) in &arrivals {
        if models.as_ref().unwrap().get(mesh.handle()).unwrap().uid.0[0] == CAR {
            add_lane(&mut commands, entity, id);
        }
    }
}

fn add_lane(commands: &mut Commands, entity: Entity, id: &PersistentId) {
    let n = id.0 - RECORD_BASE;
    let (x, _) = corner(n / PER_BLOCK);
    let lane = (n % PER_BLOCK - BUILDINGS) / SIDE;
    // Exactly representable steps keep the half-open lane inside its Cell
    // after composing the district transform near the 2048 m boundary.
    let step = if lane.is_multiple_of(2) {
        3. / 32.
    } else {
        -4. / 32.
    };
    commands
        .entity(entity)
        .insert(TrafficLane { origin: x, step });
}

fn drive(mut cars: Query<(&TrafficLane, &mut LocalTransform)>) {
    for (lane, mut local) in &mut cars {
        let pos = &mut local.0.translation[0];
        *pos = lane.origin + (*pos - lane.origin + lane.step).rem_euclid(BLOCK_M);
    }
}

pub fn route() -> Vec<Step> {
    let mut steps = Vec::new();
    for i in 0..24 {
        steps.push(Step {
            phase: "skyline",
            point: FAR,
            checkpoint: i == 23,
        });
    }
    // Each dense cell exceeds the default 256-entity soft budget. Give each
    // arrival time to finish the queue without slowing down moving segments.
    for step in super::route() {
        if step.checkpoint && step.phase != "still" {
            for _ in 0..96 {
                steps.push(Step {
                    checkpoint: false,
                    ..step
                });
            }
        }
        steps.push(step);
    }
    for i in 0..12 {
        steps.push(Step {
            phase: "depart",
            point: FAR,
            checkpoint: i == 11,
        });
    }
    steps
}

pub fn camera(app: &mut Application, [x, z]: Point) {
    let mut pose = app.camera_pose().unwrap();
    let dir = if x > WIDTH - 160. { -1. } else { 1. };
    // Cover the city diagonal even from the outside observation point.
    pose.far = 2. * WIDTH;
    pose.eye = [x, 20., z];
    pose.look_at = [x + dir * 80., if x < 0. { 19. } else { 0. }, z];
    app.set_camera(pose).unwrap();
}

pub(crate) fn district(index: u32) -> WorldManifest {
    let mut map = manifest(index);
    map.persistent_cell = uid(SKYLINE, index);
    for (i, desc) in map.cells.iter_mut().enumerate() {
        let local = i as u32;
        desc.cell_uid = uid(DETAIL, index * PER_LEVEL + local);
        desc.entity_count = PER_BLOCK;
        desc.bucket_range = 128.;
        desc.load_range = 120.;
        desc.unload_range = 136.;
        let (x, z) = corner(local);
        map.groups.push(GroupDesc {
            group_id: local + 1,
            parent_group_id: Some(ROOT),
            proxy_cell: Some(PROXY_CELL),
            center: [x + 16., 0., z + 16.],
            radius: 24.,
            metric: Default::default(),
            enter_threshold: DETAIL_RANGE,
            exit_threshold: DETAIL_RANGE * 1.1,
            total_children: BUILDINGS as u16,
            data_layers: vec![],
        });
    }
    let half = DISTRICT_M * 0.5;
    map.cells.push(CellDesc {
        cell_id: PROXY_CELL,
        label: "block-proxies".into(),
        bucket_range: 512.,
        cell_coord: [0, 0, 0],
        aabb_min: [-half, 0., -half],
        aabb_max: [half, 20., half],
        load_range: 365.,
        unload_range: 390.,
        always_loaded: false,
        is_manual: false,
        data_layers: vec![],
        cell_uid: uid(PROXIES, index),
        entity_count: PER_LEVEL,
        estimated_gpu_bytes: 0,
    });
    map.groups.push(GroupDesc {
        group_id: ROOT,
        parent_group_id: None,
        proxy_cell: None,
        center: [0.; 3],
        radius: 182.,
        metric: Default::default(),
        enter_threshold: DISTRICT_RANGE,
        exit_threshold: DISTRICT_RANGE * 1.1,
        total_children: PER_LEVEL as u16,
        data_layers: vec![],
    });
    map
}

fn renderer(mesh: AssetUid) -> MeshRendererSpec {
    MeshRendererSpec {
        mesh,
        material_overrides: vec![],
        cast_shadow: true,
        receive_shadow: true,
        lightmap: None,
        reflection_plane: None,
        render_layer_mask: 1,
    }
}

pub(crate) fn proxy_page(level: u32, root: bool) -> CellAsset {
    let mut rows = Vec::new();
    for local in 0..if root { 1 } else { PER_LEVEL } {
        let (mut row, mesh) = if root {
            (entity(1, 0., 0.), uid(DISTRICT_MESH, level))
        } else {
            let (x, z) = corner(local);
            (
                entity(2 + local, x + 16., z + 16.),
                uid(BLOCK_MESH, level * PER_LEVEL + local),
            )
        };
        row.put(renderer(mesh));
        row.put(LodSpec {
            lod_range: Some(WIDTH * 2.),
            parent_group: (!root).then_some(ROOT),
            represents_group: Some(if root { ROOT } else { local + 1 }),
            split_threshold: Some(if root { DISTRICT_RANGE } else { DETAIL_RANGE }),
            ..Default::default()
        });
        rows.push(row);
    }
    CellAsset {
        cell_id: if root { CellId::PERSISTENT } else { PROXY_CELL },
        name: format!("proxies-{level}-{root}"),
        entities: rows,
        ..Default::default()
    }
}

fn variant(block: u32, slot: u32) -> u32 {
    (block * 541 + slot * 193) % TYPES
}

fn building_model(k: u32) -> MeshDefinition {
    let ids = [0, 1, 2, 3].map(|i| uid(BUILDING, i * TYPES + k));
    let lod = LodSpec {
        lod_range: Some(THRESHOLDS[3]),
        entry_lod: 3,
        levels: THRESHOLDS
            .map(|threshold| LodLevelSpec { threshold })
            .to_vec(),
        ..Default::default()
    };
    model_definition(model_uid(ids[0]), &ids, Some(&lod))
}

/// The Cook fixture receives the same logical UIDs and geometry choices as the virtual Cells.
#[allow(dead_code)]
pub(crate) fn cook_source(
    doc: &mut falx_runtime::fileloader::ecs_asset::Document,
) -> std::collections::BTreeMap<AssetUid, MeshDefinition> {
    let mut models = std::collections::BTreeMap::new();
    for row in &mut doc.entities {
        let Some(mut renderer) = row.read::<MeshRendererSpec>().unwrap() else {
            continue;
        };
        let id = renderer.mesh;
        renderer.mesh = model_uid(id);
        models.entry(renderer.mesh).or_insert_with(|| {
            if id.0[0] == BUILDING {
                building_model(u32::from_le_bytes(id.0[1..5].try_into().unwrap()))
            } else {
                model_definition(renderer.mesh, &[id], None)
            }
        });
        row.put(renderer);
    }
    models
}

pub(crate) fn detail(index: u32) -> CellAsset {
    let local = index % PER_LEVEL;
    let (x, z) = corner(local);
    let first = RECORD_BASE + local * PER_BLOCK;
    let mut rows = Vec::with_capacity(PER_BLOCK as usize);
    let mut models = std::collections::BTreeMap::new();
    for slot in 0..BUILDINGS {
        let center = |i| (i as f32 + 0.5) * BLOCK_M / GRID as f32;
        let mut row = entity(
            first + slot,
            x + center(slot % GRID),
            z + center(slot / GRID),
        );
        let k = variant(index, slot);
        let mut mr = renderer(model_uid(uid(BUILDING, k)));
        models.entry(mr.mesh).or_insert_with(|| building_model(k));
        mr.material_overrides.push(MaterialOverride {
            slot: "wall".into(),
            material: uid(MATERIAL, k % 32),
            lod: None,
        });
        if k.is_multiple_of(2) {
            mr.material_overrides.push(MaterialOverride {
                slot: "wall".into(),
                material: uid(MATERIAL, 32 + k % 8),
                lod: Some(3),
            });
        }
        row.put(mr);
        row.put(LodSpec {
            parent_group: Some(local + 1),
            ..Default::default()
        });
        rows.push(row);
    }
    for slot in 0..TRAFFIC {
        let lane = slot / SIDE;
        let offset = (slot % SIDE) as f32 * 4. + (lane % 4) as f32 + 0.5;
        let mut car = entity(first + BUILDINGS + slot, x + offset, z + lane as f32 * 2.);
        car.put(renderer(uid(CAR, slot % 8)));
        rows.push(car);
    }
    CellAsset {
        cell_id: CellId(local + 1),
        name: format!("detail-{index}"),
        models,
        entities: rows,
        ..Default::default()
    }
}

// Merge boxes into one indexed mesh per HLOD proxy. Retain a roof material slot
// on detailed buildings while keeping each aggregated skyline to one draw range.
fn append_box(mesh: &mut MeshAsset, mut part: MeshAsset) {
    let mut sub = part.submeshes.remove(0);
    for i in 0..3 {
        mesh.aabb_min[i] = mesh.aabb_min[i].min(sub.aabb_min[i]);
        mesh.aabb_max[i] = mesh.aabb_max[i].max(sub.aabb_max[i]);
    }
    sub.first_index = mesh.indices.len() as u32;
    let base = mesh.vertices.len() as u32;
    mesh.vertices.extend(part.vertices);
    mesh.indices
        .extend(part.indices.into_iter().map(|i| i + base));
    let last = mesh.submeshes.last_mut().unwrap();
    if last.slot_id == sub.slot_id {
        last.index_count += sub.index_count;
        for i in 0..3 {
            last.aabb_min[i] = last.aabb_min[i].min(sub.aabb_min[i]);
            last.aabb_max[i] = last.aabb_max[i].max(sub.aabb_max[i]);
        }
    } else {
        mesh.submeshes.push(sub);
    }
}

fn height(k: u32) -> f32 {
    3. + (k / 256) as f32
}

fn tower(index: u32) -> MeshAsset {
    let k = index % TYPES;
    let w = 1.1 + (k % 16) as f32 * 0.03;
    let d = 1.1 + (k / 16 % 16) as f32 * 0.03;
    let h = height(k);
    let roofs = 3 - index / TYPES;
    let base = h - roofs as f32 * 0.5;
    let mut mesh = cuboid("wall", w, base, d, 0.);
    for i in 0..roofs {
        let k = 0.85 - 0.2 * i as f32;
        append_box(
            &mut mesh,
            cuboid("roof", w * k, 0.5, d * k, base + i as f32 * 0.5),
        );
    }
    mesh
}

fn skyline_mesh(index: u32, district: bool) -> MeshAsset {
    let (side, span) = if district {
        (SIDE, DISTRICT_M)
    } else {
        (4, BLOCK_M)
    };
    let step = span / side as f32;
    let mut mesh = None;
    for i in 0..side * side {
        let block = if district {
            index * PER_LEVEL + i
        } else {
            index
        };
        let first = if district {
            0
        } else {
            (i % 4) * 4 + (i / 4) * 4 * GRID
        };
        let h = height(variant(block, first));
        let pos = |k| (k as f32 + 0.5) * step - span * 0.5;
        let (x, z) = (pos(i % side), pos(i / side));
        let mut part = cuboid("wall", step * 0.85, h, step * 0.85, 0.);
        for v in &mut part.vertices {
            v.position[0] += x;
            v.position[2] += z;
        }
        for (j, d) in [x, 0., z].into_iter().enumerate() {
            part.aabb_min[j] += d;
            part.aabb_max[j] += d;
        }
        part.submeshes[0].aabb_min = part.aabb_min;
        part.submeshes[0].aabb_max = part.aabb_max;
        if let Some(m) = &mut mesh {
            append_box(m, part);
        } else {
            mesh = Some(part);
        }
    }
    mesh.unwrap()
}

pub(super) fn read(tag: u8, n: u32) -> CookedAsset {
    match tag {
        MAP => CookedAsset::WorldManifest(district(n)),
        SKYLINE | PROXIES => CookedAsset::Cell(proxy_page(n, tag == SKYLINE)),
        DETAIL => CookedAsset::Cell(detail(n)),
        DISTRICT_MESH | BLOCK_MESH => CookedAsset::Mesh(skyline_mesh(n, tag == DISTRICT_MESH)),
        BUILDING => CookedAsset::Mesh(tower(n)),
        CAR => CookedAsset::Mesh(cuboid("body", 0.8 + n as f32 * 0.05, 0.25, 0.3, 0.)),
        _ => panic!("unexpected metro asset {tag}/{n}"),
    }
}
