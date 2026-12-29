//! One source file becomes one entry and a set of independently mountable Cells.
//! A Level remains a placement. Packaging discovers its file in the dependency graph.

pub mod bucketing;
pub mod collect;
pub use falx_runtime::scene::streaming::groups;

use crate::{meta::CookPlatform, registry::AssetRegistry};
use falx_runtime::fileloader::world_format::cell_codec::*;
use falx_runtime::{
    fileloader::{
        cooked::SceneAsset,
        ecs_asset::{Document, FalxComponent, Record, Registry},
        uid::AssetUid,
        world_format::{
            CellAsset, WorldManifest, WorldPartitionSettings,
            columns::{
                self, Batch, CellColumns, Column, ColumnSchema, Dependency, Encoding, SharedBlock,
                pack_variable,
            },
        },
    },
    foundation::{Error, Result, binary::sha256, ensure},
    scene::components::{self, CellBox, EditorOnly, Hierarchy, columns as scene_columns},
};
use std::collections::{BTreeMap, BTreeSet};

/// Included in map build keys so cached owners and freshly partitioned Cells share one UID scheme.
pub const CELL_UID_NAMESPACE: &str = "falx.cell";

/// Output of cook-time partitioning for a world scene that enables `[world_partition]`
/// or authors explicit `falx.cell_box` components.
#[derive(Clone, Debug)]
pub struct PartitionedWorld {
    pub manifest_uid: AssetUid,
    pub manifest: WorldManifest,
    pub persistent_cell: CellAsset,
    pub cells: BTreeMap<AssetUid, CellAsset>,
}

/// Deterministic `WorldManifest` UID derived from a source scene UID.
pub fn world_manifest_uid_for_scene(scene_uid: AssetUid) -> AssetUid {
    falx_runtime::fileloader::world_format::world_manifest_uid_for_scene(scene_uid)
}

/// Returns `true` when `doc` requires partitioning (`[world_partition].enabled`,
/// or explicit `falx.cell_box`). A Level placement never implies partitioning.
pub fn needs_world_partition(doc: &Document) -> bool {
    if doc.world_partition.as_ref().is_some_and(|wp| wp.enabled) {
        return true;
    }
    doc.entities
        .iter()
        .any(|r| r.components.contains_key(CellBox::KEY))
}

/// Partition a loaded Play snapshot without opening external Levels or model payloads.
/// Already-cooked scene settings override manifest defaults just as in the release cook.
pub fn partition_scene_asset(
    uid: AssetUid,
    scene: &SceneAsset,
    registry: &AssetRegistry,
) -> Result<Option<PartitionedWorld>> {
    let doc = crate::project::SceneToml::from_cooked(uid, scene);
    let mut partition = partition_scene(&doc.0, registry)?;
    if let Some(part) = &mut partition {
        part.manifest.lighting_path = scene.lighting_path;
        part.manifest.post_process = scene.post_process;
    }
    Ok(partition)
}

/// Partitions `doc` into `WorldManifest` (`FLXWLD01`) + persistent `Cell 0` + streamable
/// `CellAsset` files.
/// Returns `Ok(None)` when `doc` is a standard unpartitioned single scene (zero-migration path).
pub fn partition_scene_document(
    doc: &Document,
    registry: &AssetRegistry,
    _read_file: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<Option<PartitionedWorld>> {
    partition_scene(doc, registry)
}

fn partition_scene(doc: &Document, registry: &AssetRegistry) -> Result<Option<PartitionedWorld>> {
    if !needs_world_partition(doc) {
        return Ok(None);
    }

    let (part, _) = partition_normalized(&doc.for_play()?, registry, &BTreeMap::new(), false)?;
    Ok(Some(part))
}

fn partition_normalized(
    doc: &Document,
    registry: &AssetRegistry,
    inputs: &BTreeMap<u32, ResolvedInput>,
    has_extensions: bool,
) -> Result<(PartitionedWorld, bucketing::WorldBoxes)> {
    let settings = doc
        .world_partition
        .clone()
        .unwrap_or_else(|| WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
    settings.validate()?;

    let bounds = bucketing::world_bounds(&doc.entities, inputs)?;
    let mut units = if needs_world_partition(doc) {
        collect::collect_normalized(doc)?
    } else {
        vec![collect::CollectedUnit {
            records: doc.entities.clone(),
            domain: collect::PartitionDomain::Persistent,
            inherited_layers: Default::default(),
        }]
    };
    // Collection must see module payloads on domain markers. The v7 CellAsset
    // validator used by bucketing knows just the built-in scene registry.
    let mut extensions = if has_extensions {
        take_extensions(units.iter_mut().flat_map(|u| &mut u.records))
    } else {
        BTreeMap::new()
    };
    let mut bucketed = bucketing::bucket_resolved(
        doc.uid, &doc.name, &settings, units, registry, inputs, &bounds,
    )?;
    if !extensions.is_empty() {
        for cell in bucketed
            .cells
            .values_mut()
            .chain([&mut bucketed.persistent_cell])
        {
            restore_extensions(&mut cell.entities, &mut extensions);
        }
        ensure(
            extensions.is_empty(),
            "lost module components during partition",
        )?;
    }
    let group_descs = groups::build_and_validate_groups(
        &bucketed.persistent_cell.entities,
        &bucketed.cell_descs,
        &bucketed.cells,
        &bucketed.layer_name_to_id,
        |row| inputs.get(&row.id).and_then(|input| input.range),
    )?;

    let manifest_uid = world_manifest_uid_for_scene(doc.uid);
    let manifest = WorldManifest {
        world_uid: doc.uid,
        name: doc.name.clone(),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: settings.spatial_axes,
        buckets: settings.buckets,
        data_layers: bucketed.data_layers,
        persistent_cell: bucketed.persistent_uid,
        cells: bucketed.cell_descs,
        groups: group_descs,
    };
    manifest.validate()?;

    Ok((
        PartitionedWorld {
            manifest_uid,
            manifest,
            persistent_cell: bucketed.persistent_cell,
            cells: bucketed.cells,
        },
        bounds,
    ))
}

// Preserve extension records by persistent ID across the built-in normalizer
// (which sorts rows) and bucket validation (which splits them into files).
fn take_extensions<'a>(rows: impl Iterator<Item = &'a mut Record>) -> BTreeMap<u32, Record> {
    let builtins = components::registry();
    let mut extensions = BTreeMap::new();
    for row in rows {
        let extra = row
            .components
            .extract_if(.., |key, _| !builtins.0.contains_key(key.as_str()));
        for (key, value) in extra {
            extensions
                .entry(row.id)
                .or_insert_with(|| Record::new(row.id))
                .components
                .insert(key, value);
        }
    }
    extensions
}

fn restore_extensions(rows: &mut [Record], extensions: &mut BTreeMap<u32, Record>) {
    for row in rows {
        if let Some(extra) = extensions.remove(&row.id) {
            row.components.extend(extra.components);
        }
    }
}

pub(crate) fn column_source(
    source: &Document,
    purpose: Purpose,
    registry: &Registry,
) -> Result<Document> {
    let mut doc = source.clone();
    ensure(doc.kind == "scene", "expected scene document")?;
    let mut extensions = take_extensions(doc.entities.iter_mut());
    doc.normalize()?;
    if purpose != Purpose::Edit {
        // Normalization gives us parent-first traversal. Keep the original
        // sparse sibling keys even when some siblings have been stripped.
        let mut omitted = BTreeSet::new();
        for row in &doc.entities {
            if row.components.contains_key(EditorOnly::KEY)
                || row
                    .require::<Hierarchy>()?
                    .parent
                    .is_some_and(|p| omitted.contains(&p))
            {
                omitted.insert(row.id);
            }
        }
        doc.entities.retain(|r| !omitted.contains(&r.id));
    }
    for row in &doc.entities {
        if let Some(extra) = extensions.get(&row.id) {
            for (key, value) in &extra.components {
                registry
                    .get(key)
                    .and_then(|desc| (desc.validate)(value))
                    .map_err(|e| Error(format!("{} entity {} {key}: {e}", doc.name, row.id)))?;
            }
        }
    }
    restore_extensions(&mut doc.entities, &mut extensions);
    doc.check_refs()?;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Source;
    use falx_runtime::{
        fileloader::{cooked::LightKind, ecs_asset::Record, world_format::LodMetric},
        scene::components::{
            Behaviors, Binding, CameraSpec, CellBoxMode, DisplayName, Hierarchy, LevelRefSpec,
            LightSpec, LodLevelSpec, LodSpec, MeshRendererSpec, Pose, UiDocument, Visible,
        },
    };

    fn make_entity(id: u32, name: &str, parent: Option<u32>, order: u32, pos: [f32; 3]) -> Record {
        let mut r = Record::new(id);
        r.put(DisplayName { value: name.into() });
        r.put(Hierarchy { parent, order });
        r.put(Pose {
            translation: pos,
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        r.put(Visible { value: true });
        r
    }

    fn make_mesh_spec(mesh: AssetUid) -> MeshRendererSpec {
        MeshRendererSpec {
            mesh,
            material_overrides: vec![],
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: 1,
        }
    }

    #[test]
    fn explicit_domains_put_streaming_lights_scripts_and_ui_in_spatial_boxes_not_cell_zero() {
        let world_uid = AssetUid::deterministic("part.t", "domain_world");
        let beh_uid = AssetUid::deterministic("part.t", "local_trigger");
        let ui_uid = AssetUid::deterministic("part.t", "local_kiosk");
        let landmark_mesh = AssetUid::deterministic("part.t", "landmark");

        let mut doc = Document::new("scene", world_uid, "DomainTest".into());
        doc.next_id = 20;
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });

        // 1: Persistent domain -> Sun + MainCamera
        let mut persistent = make_entity(1, "Persistent", None, 0, [0.0; 3]);
        persistent.put(CellBox {
            mode: CellBoxMode::Persistent,
            ..Default::default()
        });
        let mut sun = make_entity(2, "SunLight", Some(1), 0, [0.0, 50.0, 0.0]);
        sun.put(LightSpec {
            kind: LightKind::Directional,
            ..Default::default()
        });
        let mut cam = make_entity(3, "MainCamera", Some(1), 1, [0.0, 10.0, 20.0]);
        cam.put(CameraSpec {
            eye: [0.0, 10.0, 20.0],
            look_at: [0.0; 3],
            fov_y: 0.8,
            near: 0.1,
            far: 1000.0,
            is_main: true,
            exposure: 1.0,
        });

        // 4: Manual always_loaded box -> LandmarkMesh
        let mut manual = make_entity(4, "AlwaysLandmarkBox", None, 1, [300.0, 0.0, 0.0]);
        manual.put(CellBox {
            mode: CellBoxMode::Manual,
            always_loaded: true,
            load_range: Some(150.0),
            unload_range: Some(180.0),
            ..Default::default()
        });
        let mut landmark = make_entity(5, "LandmarkMesh", Some(4), 0, [0.0, 5.0, 0.0]);
        landmark.put(make_mesh_spec(landmark_mesh));

        // 6: Streaming (AutoPartition) domain -> Local PointLight (35m range -> 64m bucket),
        //    Local Behavior (128m default bucket), Local UI (128m default bucket)
        let mut streaming = make_entity(6, "Streaming", None, 2, [0.0; 3]);
        streaming.put(CellBox {
            mode: CellBoxMode::AutoPartition,
            ..Default::default()
        });
        let mut local_light = make_entity(7, "TorchPointLight", Some(6), 0, [10.0, 2.0, 10.0]);
        local_light.put(LightSpec {
            kind: LightKind::Point,
            range: 35.0,
            ..Default::default()
        });
        let mut local_script = make_entity(8, "LocalTrigger", Some(6), 1, [200.0, 0.0, 0.0]);
        local_script.put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: beh_uid,
                enabled: true,
                overrides: BTreeMap::new(),
            }],
        });
        let mut local_ui = make_entity(9, "LocalKioskUI", Some(6), 2, [205.0, 0.0, 0.0]);
        local_ui.put(UiDocument { asset: ui_uid });

        doc.entities = vec![
            persistent,
            sun,
            cam,
            manual,
            landmark,
            streaming,
            local_light,
            local_script,
            local_ui,
        ];
        doc.normalize().unwrap();

        let reg = AssetRegistry::default();
        let part = partition_scene_document(&doc, &reg, &|_| {
            Err(falx_runtime::foundation::Error("unexpected read".into()))
        })
        .unwrap()
        .unwrap();

        // Cell 0 contains ONLY SunLight & MainCamera (zero local lights, scripts, or UIs!).
        let cell0_names: Vec<String> = part
            .persistent_cell
            .entities
            .iter()
            .map(|r| r.require::<DisplayName>().unwrap().value)
            .collect();
        assert_eq!(cell0_names, vec!["SunLight", "MainCamera"]);

        // Manual always_loaded box is present with is_manual=true, always_loaded=true, and world-composed LandmarkMesh.
        let manual_desc = part
            .manifest
            .cells
            .iter()
            .find(|s| s.is_manual)
            .expect("manual cell");
        assert!(manual_desc.always_loaded);
        assert_eq!(manual_desc.label, "AlwaysLandmarkBox");
        assert_eq!(manual_desc.load_range, 150.0);
        assert_eq!(manual_desc.unload_range, 180.0);
        let manual_cell = &part.cells[&manual_desc.cell_uid];
        assert_eq!(
            manual_cell.entities[0]
                .require::<Pose>()
                .unwrap()
                .translation,
            [300.0, 5.0, 0.0]
        );

        // Local point light (range 35m) landed in 64m spatial bucket (NOT Cell 0!).
        let b64 = part
            .manifest
            .cells
            .iter()
            .find(|s| !s.is_manual && (s.bucket_range - 64.0).abs() < 1e-3)
            .expect("64m bucket for local point light");
        let b64_names: Vec<String> = part.cells[&b64.cell_uid]
            .entities
            .iter()
            .map(|r| r.require::<DisplayName>().unwrap().value)
            .collect();
        assert_eq!(b64_names, vec!["TorchPointLight"]);

        // Local script & local UI landed in 128m spatial bucket (NOT Cell 0!).
        let b128 = part
            .manifest
            .cells
            .iter()
            .find(|s| !s.is_manual && (s.bucket_range - 128.0).abs() < 1e-3)
            .expect("128m bucket for local script and UI");
        let b128_names: Vec<String> = part.cells[&b128.cell_uid]
            .entities
            .iter()
            .map(|r| r.require::<DisplayName>().unwrap().value)
            .collect();
        assert!(b128_names.contains(&"LocalTrigger".to_owned()));
        assert!(b128_names.contains(&"LocalKioskUI".to_owned()));
    }

    #[test]
    fn level_is_a_placement_not_a_partition_or_read_instruction() {
        let mut doc = Document::new(
            "scene",
            AssetUid::deterministic("test", "main"),
            "Main".into(),
        );
        let mut east = make_entity(1, "East", None, 0, [180., 0., 0.]);
        let child = AssetUid::deterministic("test", "outpost");
        east.put(LevelRefSpec {
            scene: child,
            data_layers: vec![],
        });
        doc.entities = vec![east];
        doc.next_id = 2;
        doc.normalize().unwrap();
        assert!(
            !needs_world_partition(&doc),
            "link alone must not enable partition"
        );
        doc.entities[0].put(CellBox {
            mode: CellBoxMode::Persistent,
            ..Default::default()
        });
        let part = partition_scene_document(&doc, &AssetRegistry::default(), &|_| {
            panic!("partitioning the parent must never read a child scene")
        })
        .unwrap()
        .unwrap();
        let cells = &part.persistent_cell.entities;
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].require::<LevelRefSpec>().unwrap().scene, child);
    }

    #[test]
    fn play_snapshot_retains_partition_settings_and_source_ids() {
        let world_uid = AssetUid::deterministic("part.ref", "world");
        let mut doc = Document::new("scene", world_uid, "MainWorld".into());
        doc.next_id = 99;
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        let mut anchor = make_entity(42, "Outpost", None, 0, [180., 0., -40.]);
        anchor.put(LevelRefSpec {
            scene: AssetUid::deterministic("part.ref", "child"),
            data_layers: vec!["outpost".into()],
        });
        anchor.put(LodSpec {
            lod_range: Some(200.),
            ..Default::default()
        });
        doc.entities = vec![anchor];
        doc.normalize().unwrap();
        let reg = AssetRegistry::default();
        let offline = partition_scene_document(&doc, &reg, &|_| panic!("unexpected read"))
            .unwrap()
            .unwrap();
        let scene = Source::<false>(doc).to_cooked().unwrap();
        let loaded = SceneAsset::decode(&scene.encode().unwrap()).unwrap();
        let play = partition_scene_asset(world_uid, &loaded, &reg)
            .unwrap()
            .unwrap();
        assert_eq!(play.manifest, offline.manifest);
        assert_eq!(play.cells, offline.cells);
        let desc = &play.manifest.cells[0];
        assert_eq!(desc.bucket_range, 256.);
        assert_eq!(desc.data_layers.len(), 1);
        let placement = &play.cells[&desc.cell_uid].entities[0];
        assert_eq!(placement.id, 42);
        assert_eq!(
            placement.require::<Pose>().unwrap().translation,
            [180., 0., -40.]
        );
    }

    #[test]
    fn two_level_hlod_chain_builds_topological_groups_and_rejects_invalid_topologies() {
        let world_uid = AssetUid::deterministic("part.g", "world");
        let fine_mesh = AssetUid::deterministic("part.g", "fine");
        let hlod0_mesh = AssetUid::deterministic("part.g", "hlod0");
        let hlod1_mesh = AssetUid::deterministic("part.g", "hlod1");

        let mut doc = Document::new("scene", world_uid, "HlodWorld".into());
        doc.next_id = 20;
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });

        let mut fine_a = make_entity(1, "FineA", None, 0, [0.0, 0.0, 0.0]);
        fine_a.put(make_mesh_spec(fine_mesh));
        fine_a.put(LodSpec {
            lod_range: Some(120.0),
            metric: LodMetric::Distance,
            levels: vec![LodLevelSpec { threshold: 120.0 }],
            parent_group: Some(10),
            ..LodSpec::default()
        });
        let mut fine_b = make_entity(2, "FineB", None, 1, [10.0, 0.0, 0.0]);
        fine_b.put(make_mesh_spec(fine_mesh));
        fine_b.put(LodSpec {
            lod_range: Some(120.0),
            parent_group: Some(10),
            ..LodSpec::default()
        });
        let mut hlod0 = make_entity(3, "Hlod0", None, 2, [5.0, 0.0, 0.0]);
        hlod0.put(make_mesh_spec(hlod0_mesh));
        hlod0.put(LodSpec {
            lod_range: Some(320.0),
            represents_group: Some(10),
            parent_group: Some(100),
            split_threshold: Some(120.0),
            ..LodSpec::default()
        });
        let mut hlod1 = make_entity(4, "Hlod1", None, 3, [5.0, 0.0, 0.0]);
        hlod1.put(make_mesh_spec(hlod1_mesh));
        hlod1.put(LodSpec {
            lod_range: Some(900.0),
            represents_group: Some(100),
            parent_group: None,
            split_threshold: Some(320.0),
            ..LodSpec::default()
        });

        doc.entities = vec![fine_a, fine_b, hlod0, hlod1];
        doc.normalize().unwrap();

        let reg = AssetRegistry::default();
        let part = partition_scene_document(&doc, &reg, &|_| unreachable!())
            .unwrap()
            .unwrap();
        assert_eq!(part.manifest.groups.len(), 2);
        // Parent group 100 comes before child group 10!
        assert_eq!(part.manifest.groups[0].group_id, 100);
        assert_eq!(part.manifest.groups[0].parent_group_id, None);
        assert_eq!(part.manifest.groups[0].total_children, 1);
        assert_eq!(part.manifest.groups[1].group_id, 10);
        assert_eq!(part.manifest.groups[1].parent_group_id, Some(100));
        assert_eq!(part.manifest.groups[1].total_children, 2);

        // Negative 1: Orphan parent_group (no representative for group 999)
        let mut orphan = doc.clone();
        let mut bad_child = make_entity(5, "Orphan", None, 4, [0.0; 3]);
        bad_child.put(LodSpec {
            lod_range: Some(100.0),
            parent_group: Some(999),
            ..LodSpec::default()
        });
        orphan.entities.push(bad_child);
        assert!(partition_scene_document(&orphan, &reg, &|_| unreachable!()).is_err());

        // Negative 2: Cyclic HLOD chain (group 10 -> 100 -> 10)
        let mut cyclic = doc.clone();
        cyclic.entities[3].put(LodSpec {
            lod_range: Some(900.0),
            represents_group: Some(100),
            parent_group: Some(10),
            split_threshold: Some(320.0),
            ..LodSpec::default()
        });
        assert!(partition_scene_document(&cyclic, &reg, &|_| unreachable!()).is_err());

        // Negative 3: Duplicate representative for group 10
        let mut dup = doc.clone();
        let mut dup_rep = make_entity(6, "DupHlod0", None, 4, [5.0, 0.0, 0.0]);
        dup_rep.put(LodSpec {
            lod_range: Some(320.0),
            represents_group: Some(10),
            split_threshold: Some(120.0),
            ..LodSpec::default()
        });
        dup.entities.push(dup_rep);
        assert!(partition_scene_document(&dup, &reg, &|_| unreachable!()).is_err());

        // Negative 4: Unpartitioned single scene returns Ok(None) (zero-migration legacy path)
        let mut legacy = Document::new("scene", world_uid, "Legacy".into());
        legacy.next_id = 3;
        legacy.entities = vec![make_entity(1, "Cube", None, 0, [0.0; 3])];
        legacy.normalize().unwrap();
        assert!(
            partition_scene_document(&legacy, &reg, &|_| unreachable!())
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn effective_range_exceeds_last_bucket() {
    use falx_runtime::scene::components::{DisplayName, Hierarchy, LodSpec, Pose};
    let mut doc = Document::new("scene", AssetUid::generate(2, 1), "far".into());
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    let mut row = falx_runtime::fileloader::ecs_asset::Record::new(1);
    row.put(DisplayName {
        value: "far".into(),
    });
    row.put(Hierarchy {
        parent: None,
        order: 0,
    });
    row.put(Pose {
        translation: [0.; 3],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    row.put(LodSpec {
        lod_range: Some(2400.),
        ..Default::default()
    });
    doc.entities.push(row);
    doc.next_id = 2;
    let part = partition_scene(&doc, &AssetRegistry::default())
        .unwrap()
        .unwrap();
    assert!(part.manifest.cells[0].load_range >= 2400.);
}

pub struct BuiltMap {
    /// Source sibling order, independent of entity IDs and unloaded Cells.
    pub next_order: u32,
    pub entry: MapEntry,
    pub hierarchy: Vec<u8>,
    pub cells: BTreeMap<AssetUid, Vec<u8>>,
    pub dependencies: std::collections::BTreeSet<AssetUid>,
    pub reuse: BTreeMap<AssetUid, CellBuild>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CellBuild {
    pub input: String,
    pub hash: String,
    pub resources: Vec<AssetUid>,
}

/// Bump when a change to layout selection or packing is not already reflected
/// in the wire or component versions.
pub const COLUMN_COOK_VERSION: u32 = 3;

/// A module writes one final column at a time. The input rows remain in
/// authored order within the batch, including rows inheriting this component.
pub type ColumnEncoder = fn(&[&Record], &mut ColumnWriter<'_>) -> Result<Vec<u8>>;
pub type ColumnCondition = fn(&Record, Option<&ResolvedInput>) -> bool;

/// Per-build registry. Ordinary components need only registry.register::<T>().
/// Context-dependent columns use register_output and the same schema on read.
pub struct ColumnCook {
    pub registry: Registry,
    /// The service can supply effective platform versions in place of source hashes.
    pub dependency_versions: BTreeMap<AssetUid, String>,
    encoders: BTreeMap<&'static str, ColumnEncoder>,
    derived: BTreeMap<&'static str, (u32, ColumnCondition)>,
}

impl scene_columns::FileRegistry for ColumnCook {
    fn output<T: scene_columns::FileColumn>(&mut self) -> Result<()> {
        self.register_output::<T>(T::SCHEMA, |rows, writer| T::encode(rows, writer))
    }
}

impl scene_columns::FileWriter for ColumnWriter<'_> {
    fn dependency(&self, uid: AssetUid) -> Result<u32> {
        self.dependency(uid)
    }
    fn intern(&mut self, key: &'static str, row: Vec<u8>) -> Result<u32> {
        self.intern(key, row)
    }
    fn input(&self, id: u32) -> Option<&ResolvedInput> {
        self.inputs.get(&id)
    }
    fn purpose(&self) -> Purpose {
        self.purpose
    }
}

impl ColumnCook {
    pub fn new() -> Result<Self> {
        let mut cook = Self {
            registry: scene_columns::direct_registry()?,
            dependency_versions: BTreeMap::new(),
            encoders: BTreeMap::new(),
            derived: BTreeMap::new(),
        };
        scene_columns::register_file_columns(&mut cook)?;
        crate::cook::map::register_model_layout(&mut cook);
        Ok(cook)
    }

    pub fn register_output<T: FalxComponent>(
        &mut self,
        schema: ColumnSchema,
        encode: ColumnEncoder,
    ) -> Result<()> {
        self.registry.register_schema::<T>(schema)?;
        self.encoders.insert(T::KEY, encode);
        Ok(())
    }

    /// Add an implicit column when a module's resolved defaults require it.
    /// Explicit source values always win. Bump the rule version on changes
    /// so the service can invalidate before loading the document.
    pub fn include_when<T: FalxComponent>(&mut self, version: u32, condition: ColumnCondition) {
        self.derived.insert(T::KEY, (version, condition));
    }

    /// Service-level fingerprint before opening a scene. Individual Cell keys
    /// below use only schemas actually present in that file.
    pub fn version(&self) -> Result<String> {
        let schemas: Vec<_> = self
            .registry
            .0
            .values()
            .map(|d| (d.key, d.version, d.column))
            .collect();
        let rules: Vec<_> = self
            .derived
            .iter()
            .map(|(key, (version, _))| (key, version))
            .collect();
        column_digest(&(schemas, rules))
    }
}

fn column_digest(value: &impl serde::Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        columns::VERSION,
        COLUMN_COOK_VERSION,
        crate::cook::COOKER_VERSION,
        CELL_UID_NAMESPACE,
        value,
    ))
    .map_err(|e| Error(e.to_string()))?;
    Ok(digest(&bytes))
}

type SharedRows = BTreeMap<(&'static str, &'static str), BTreeMap<Vec<u8>, u32>>;

pub struct ColumnWriter<'a> {
    pub inputs: &'a BTreeMap<u32, ResolvedInput>,
    pub purpose: Purpose,
    pub platform: CookPlatform,
    component: &'static str,
    dependencies: &'a [Dependency],
    shared: &'a mut SharedRows,
}

impl ColumnWriter<'_> {
    pub fn dependency(&self, uid: AssetUid) -> Result<u32> {
        self.dependencies
            .binary_search_by_key(&uid, |d| d.uid)
            .map(|i| i as u32)
            .map_err(|_| Error(format!("{}: missing dependency {uid}", self.component)))
    }

    /// Intern a single packed row across every batch in this file. Table keys
    /// are scoped to the current component. Variable offsets are added once.
    pub fn intern(&mut self, key: &'static str, row: Vec<u8>) -> Result<u32> {
        let table = self.shared.entry((self.component, key)).or_default();
        let next = u32::try_from(table.len()).map_err(|_| Error("oversize shared table".into()))?;
        Ok(*table.entry(row).or_insert(next))
    }
}

fn shared_blocks(registry: &Registry, shared: SharedRows) -> Result<Vec<SharedBlock<'static>>> {
    let mut blocks = Vec::with_capacity(shared.len());
    for ((component, key), table) in shared {
        let schema = registry
            .get(component)?
            .column
            .and_then(|c| c.shared.iter().find(|s| s.key == key))
            .ok_or_else(|| Error(format!("unregistered shared block {component}.{key}")))?;
        let mut rows = vec![Vec::new(); table.len()];
        for (row, index) in table {
            rows[index as usize] = row;
        }
        let count = rows.len() as u32;
        let data = match schema.encoding {
            Encoding::Variable(_) => {
                pack_variable(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>())?
            }
            encoding => {
                let width = match encoding {
                    Encoding::Fixed { width, .. } => width,
                    Encoding::LocalRef | Encoding::DependencyIndex => 4,
                    _ => return Err(Error(format!("invalid shared encoding {component}.{key}"))),
                };
                ensure(
                    rows.iter().all(|r| r.len() == width),
                    "invalid shared row width",
                )?;
                rows.concat()
            }
        };
        blocks.push(SharedBlock {
            component,
            key,
            rows: count,
            data: data.into(),
        });
    }
    Ok(blocks)
}

struct ColumnFile<'a> {
    cook: &'a ColumnCook,
    inputs: &'a BTreeMap<u32, ResolvedInput>,
    platform: CookPlatform,
    purpose: Purpose,
    owner: AssetUid,
    assets: &'a AssetRegistry,
}

impl ColumnFile<'_> {
    fn build(
        &self,
        uid: AssetUid,
        cell: CellAsset,
        previous: Option<&CellBuild>,
    ) -> Result<(CellBuild, Option<Vec<u8>>)> {
        use crate::cook::map::column_dependencies;
        let cook = self.cook;
        let registry = &cook.registry;
        Document::check_entity_refs(&cell.name, &cell.entities)?;
        let mut batches =
            BTreeMap::<(Vec<&'static str>, scene_columns::SceneLayout), Vec<&Record>>::new();
        let mut schemas = BTreeMap::new();
        for row in &cell.entities {
            let input = self.inputs.get(&row.id);
            let layout = scene_columns::layout(row, input, self.purpose)?;
            let derived = cook.derived.iter().filter_map(|(&key, (_, condition))| {
                (!row.components.contains_key(key) && condition(row, input)).then_some(key)
            });
            let mut keys = Vec::with_capacity(row.components.len() + cook.derived.len());
            for key in row.components.keys().map(String::as_str).chain(derived) {
                if !layout.emits(key) {
                    continue;
                }
                let desc = registry
                    .get(key)
                    .map_err(|e| Error(format!("entity {}: missing column {key}: {e}", row.id)))?;
                let schema = desc.column.ok_or_else(|| {
                    Error(format!("entity {}: missing column schema {key}", row.id))
                })?;
                if desc.column_adapter.is_none() && !cook.encoders.contains_key(key) {
                    return Err(Error(format!(
                        "entity {}: missing column encoder {key}",
                        row.id
                    )));
                }
                let rule = cook.derived.get(desc.key).map(|v| v.0);
                schemas.insert(desc.key, (desc.version, schema, rule));
                keys.push(desc.key);
            }
            keys.sort_unstable();
            batches.entry((keys, layout)).or_default().push(row);
        }

        let (resources, models) = column_dependencies(&cell.entities, self.inputs, registry)?;
        let mut dependencies = Vec::with_capacity(resources.len());
        for &resource in &resources {
            let record = self
                .assets
                .get(resource)
                .ok_or_else(|| Error(format!("missing dependency {resource}")))?;
            let version = cook
                .dependency_versions
                .get(&resource)
                .unwrap_or(&record.source_hash);
            ensure(
                !version.is_empty(),
                &format!("missing dependency version {resource}"),
            )?;
            dependencies.push(Dependency {
                uid: resource,
                kind: record.kind,
                digest: sha256(version.as_bytes()),
                estimated_bytes: bucketing::estimated_bytes(record.kind),
            });
        }
        // Model versions cover the definition and every projected geometry.
        // Do not serialize the same definition once per instance into the key.
        let input = column_digest(&(
            self.owner,
            uid,
            self.platform,
            self.purpose,
            cell.cell_id,
            cell.local_offset,
            &cell.name,
            batches.iter().collect::<Vec<_>>(),
            &schemas,
            &models,
            &dependencies,
        ))?;
        if let Some(old) =
            previous.filter(|old| old.input == input && old.resources.iter().eq(&resources))
        {
            return Ok((old.clone(), None));
        }

        let mut file = CellColumns {
            owner: self.owner,
            uid,
            cell_id: cell.cell_id,
            name: cell.name,
            local_offset: cell.local_offset,
            dependencies,
            shared: vec![],
            batches: Vec::with_capacity(batches.len()),
        };
        let mut shared = SharedRows::new();
        for ((keys, _), rows) in batches {
            let mut batch = Batch {
                ids: rows.iter().map(|r| r.id).collect(),
                columns: Vec::with_capacity(keys.len()),
            };
            for key in keys {
                let column = if let Some(encode) = cook.encoders.get(key) {
                    let mut writer = ColumnWriter {
                        inputs: self.inputs,
                        purpose: self.purpose,
                        platform: self.platform,
                        component: key,
                        dependencies: &file.dependencies,
                        shared: &mut shared,
                    };
                    let data = encode(&rows, &mut writer)
                        .map_err(|e| Error(format!("column {key}: {e}")))?;
                    Column::new(key, data)
                } else {
                    registry.get(key)?.encode_column(&rows)?
                };
                batch.columns.push(column);
            }
            file.batches.push(batch);
        }
        file.shared = shared_blocks(registry, shared)?;
        let bytes = file.encode(registry)?;
        let build = CellBuild {
            input,
            hash: digest(&bytes),
            resources: resources.into_iter().collect(),
        };
        Ok((build, Some(bytes)))
    }
}

/// Provide effective inputs by persistent id, after resolving inheritance.
/// Placement targets are references only. No external files are opened here.
pub fn build_map(
    source: &Document,
    registry: &AssetRegistry,
    platform: CookPlatform,
    purpose: Purpose,
    revision: &str,
    inputs: &BTreeMap<u32, ResolvedInput>,
) -> Result<BuiltMap> {
    build_map_incremental(
        source,
        registry,
        platform,
        purpose,
        revision,
        inputs,
        &BTreeMap::new(),
    )
}

/// A prior Cell may only be reused if its complete validated object is available.
/// The returned cells map contains just the newly encoded files.
pub fn build_map_incremental(
    source: &Document,
    registry: &AssetRegistry,
    platform: CookPlatform,
    purpose: Purpose,
    revision: &str,
    inputs: &BTreeMap<u32, ResolvedInput>,
    previous: &BTreeMap<AssetUid, CellBuild>,
) -> Result<BuiltMap> {
    let doc = if purpose == Purpose::Edit {
        let mut d = source.clone();
        d.normalize()?;
        d.check_refs()?;
        d
    } else {
        source.for_play()?
    };
    build_normalized(
        &doc,
        registry,
        platform,
        purpose,
        MapFormat::Legacy(revision),
        inputs,
        previous,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum MapFormat<'a> {
    Legacy(&'a str),
    Columns(&'a ColumnCook),
}

// A domain marker may disappear, promoting children from different sibling
// lists to roots in different files. Give those roots a single source order
// across files. The hierarchy sidecar always retains the exact authored keys.
fn restore_root_order(doc: &Document, cells: &mut BTreeMap<AssetUid, CellAsset>) -> Result<()> {
    let mut roots = BTreeMap::new();
    for row in cells.values_mut().flat_map(|cell| &mut cell.entities) {
        if row.require::<Hierarchy>()?.parent.is_none() {
            roots.insert(row.id, row);
        }
    }
    let mut ordered = Vec::with_capacity(roots.len());
    let mut parents = BTreeSet::new();
    for row in &doc.entities {
        if let Some(root) = roots.remove(&row.id) {
            let h = row.require::<Hierarchy>()?;
            parents.insert(h.parent);
            ordered.push((root, h.order));
        }
    }
    for (rank, (root, order)) in ordered.into_iter().enumerate() {
        root.put(Hierarchy {
            parent: None,
            order: if parents.len() > 1 {
                rank as u32
            } else {
                order
            },
        });
    }
    Ok(())
}

pub(crate) fn build_normalized(
    doc: &Document,
    registry: &AssetRegistry,
    platform: CookPlatform,
    purpose: Purpose,
    format: MapFormat<'_>,
    inputs: &BTreeMap<u32, ResolvedInput>,
    previous: &BTreeMap<AssetUid, CellBuild>,
) -> Result<BuiltMap> {
    use components::DisplayName;
    let has_extensions = matches!(format, MapFormat::Columns(cook)
        if cook.registry.0.keys().any(|key| !components::registry().0.contains_key(key)));
    let (mut part, bounds) = partition_normalized(doc, registry, inputs, has_extensions)?;
    part.cells
        .insert(part.manifest.persistent_cell, part.persistent_cell);
    // Avoid changing existing siblings' source order for ordinary resident maps.
    if !needs_world_partition(doc) {
        part.cells
            .get_mut(&part.manifest.persistent_cell)
            .unwrap()
            .entities
            .clone_from(&doc.entities);
    } else if matches!(format, MapFormat::Columns(_)) {
        restore_root_order(doc, &mut part.cells)?;
    }
    let mut cells = BTreeMap::new();
    let mut owners = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    let mut dependencies = std::collections::BTreeSet::new();
    let mut reuse = BTreeMap::new();
    for (uid, cell) in part.cells {
        for row in &cell.entities {
            owners.insert(row.id, uid);
        }
        if let MapFormat::Columns(cook) = format {
            let file = ColumnFile {
                cook,
                inputs,
                platform,
                purpose,
                owner: doc.uid,
                assets: registry,
            };
            let (build, bytes) = file
                .build(uid, cell, previous.get(&uid))
                .map_err(|e| Error(format!("Cell {uid}: {e}")))?;
            if let Some(bytes) = bytes {
                cells.insert(uid, bytes);
            }
            dependencies.extend(build.resources.iter().copied());
            hashes.insert(uid, build.hash.clone());
            reuse.insert(uid, build);
            continue;
        }
        let resolved: Vec<_> = cell.entities.iter().map(|r| inputs.get(&r.id)).collect();
        let input = digest(
            &serde_json::to_vec(&(
                MAP_VERSION,
                CELL_UID_NAMESPACE,
                crate::cook::COOKER_VERSION,
                platform,
                doc.uid,
                &doc.world_partition,
                &cell,
                resolved,
            ))
            .map_err(|e| falx_runtime::foundation::Error(e.to_string()))?,
        );
        if let Some(old) = previous.get(&uid).filter(|old| old.input == input) {
            dependencies.extend(old.resources.iter().copied());
            hashes.insert(uid, old.hash.clone());
            reuse.insert(uid, old.clone());
            continue;
        }
        let packed = DecodedCell::build(doc.uid, uid, cell, inputs)?;
        dependencies.extend(packed.resources.iter().copied());
        let bytes = packed.encode()?;
        let hash = digest(&bytes);
        hashes.insert(uid, hash.clone());
        reuse.insert(
            uid,
            CellBuild {
                input,
                hash,
                resources: packed.resources,
            },
        );
        cells.insert(uid, bytes);
    }
    let mut next_order = 0;
    let mut tree = Vec::with_capacity(doc.entities.len());
    for row in &doc.entities {
        let h = row.require::<Hierarchy>()?;
        next_order = next_order.max(h.order.saturating_add(1));
        tree.push(HierarchyItem {
            id: row.id,
            parent: h.parent,
            order: h.order,
            name: row.require::<DisplayName>()?.value,
            bounds: bounds[&row.id],
            cell: owners.get(&row.id).copied(),
        });
    }
    let hierarchy = match format {
        MapFormat::Legacy(_) => encode_hierarchy(&part.manifest, &tree)?,
        MapFormat::Columns(_) => encode_hierarchy_v8(&part.manifest, &tree)?,
    };
    let hierarchy_uid = AssetUid::deterministic("falx.hierarchy", &doc.uid.to_canonical());
    hashes.insert(hierarchy_uid, digest(&hierarchy));
    let mut entry = MapEntry {
        manifest: part.manifest,
        revision: String::new(),
        platform: platform.as_str().into(),
        purpose,
        hierarchy_uid,
        hashes,
    };
    match format {
        MapFormat::Legacy(revision) => {
            entry.revision = revision.to_owned();
            entry.encode()?;
        }
        MapFormat::Columns(_) => {
            entry.revision =
                column_digest(&(&entry.manifest, platform, purpose, &entry.hashes, &reuse))?;
            entry.encode_v8()?;
        }
    }
    Ok(BuiltMap {
        next_order,
        entry,
        cells,
        hierarchy,
        dependencies,
        reuse,
    })
}

#[cfg(test)]
mod map_tests;

#[cfg(test)]
mod column_tests;
