//! Cook-time world partitioner producing `FLXWLD01` (`WorldManifest`) + `FLXSEC01` (`SectionAsset`).
//!
//! Modular four-file pipeline:
//! - `collect.rs`: explicit `falx.section_box` domain walk + recursive `falx.level_ref` expansion
//! - `bucketing.rs`: `Persistent Section 0`, manual `Section Box` packing, and `lod_range` numeric bucketing
//! - `groups.rs`: unified `falx.lod` multi-level HLOD group topology validation and `GroupDesc` generation
//! - `partition.rs`: public facade (`needs_world_partition`, `partition_scene_document`)

pub mod bucketing;
pub mod collect;
pub mod groups;

use crate::registry::AssetRegistry;
use falx_runtime::{
    fileloader::{
        ecs_asset::{Document, FalxComponent},
        uid::AssetUid,
        world_format::{SectionAsset, WorldManifest, WorldPartitionSettings},
    },
    foundation::Result,
    scene::components::{LevelRefSpec, SectionBoxSpec},
};
use std::collections::BTreeMap;

/// Output of cook-time partitioning for a world scene that enables `[world_partition]`
/// or authors explicit `falx.section_box` / `falx.level_ref` components.
#[derive(Clone, Debug)]
pub struct PartitionedWorld {
    pub manifest_uid: AssetUid,
    pub manifest: WorldManifest,
    pub persistent_section: SectionAsset,
    pub sections: BTreeMap<AssetUid, SectionAsset>,
}

/// Deterministic `WorldManifest` UID derived from a source scene UID.
pub fn world_manifest_uid_for_scene(scene_uid: AssetUid) -> AssetUid {
    falx_runtime::fileloader::world_format::world_manifest_uid_for_scene(scene_uid)
}

/// Returns `true` when `doc` requires partitioning (`[world_partition].enabled`,
/// any `falx.level_ref`, or any `falx.section_box`).
pub fn needs_world_partition(doc: &Document) -> bool {
    if doc.world_partition.as_ref().is_some_and(|wp| wp.enabled) {
        return true;
    }
    doc.entities.iter().any(|r| {
        r.components.contains_key(LevelRefSpec::KEY)
            || r.components.contains_key(SectionBoxSpec::KEY)
    })
}

/// Partitions `doc` into `WorldManifest` (`FLXWLD01`) + persistent `Section 0` + streamable
/// `Section Box` `SectionAsset`s (`FLXSEC01`).
/// Returns `Ok(None)` when `doc` is a standard unpartitioned single scene (zero-migration path).
pub fn partition_scene_document(
    doc: &Document,
    registry: &AssetRegistry,
    read_file: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<Option<PartitionedWorld>> {
    if !needs_world_partition(doc) {
        return Ok(None);
    }

    let settings = doc
        .world_partition
        .clone()
        .unwrap_or_else(|| WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
    settings.validate()?;

    let units = collect::collect_partition_units(doc, registry, read_file)?;
    let bucketed =
        bucketing::bucket_units_into_sections(doc.uid, &doc.name, &settings, units, registry)?;
    let group_descs = groups::build_and_validate_groups(
        &bucketed.persistent_section,
        &bucketed.section_descs,
        &bucketed.sections,
        &bucketed.layer_name_to_id,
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
        persistent_section: bucketed.persistent_uid,
        sections: bucketed.section_descs,
        groups: group_descs,
    };
    manifest.validate()?;

    Ok(Some(PartitionedWorld {
        manifest_uid,
        manifest,
        persistent_section: bucketed.persistent_section,
        sections: bucketed.sections,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Source;
    use crate::registry::AssetRecord;
    use falx_runtime::{
        fileloader::{
            cooked::LightKind,
            ecs_asset::Record,
            uid::{PackagePath, ResourceKind},
            world_format::LodMetric,
        },
        scene::components::{
            Behaviors, Binding, CameraSpec, DisplayName, Hierarchy, LightSpec, LodLevelSpec,
            LodSpec, MeshRendererSpec, Pose, SectionBoxMode, UiDocument, Visible,
        },
    };

    fn make_entity(
        id: u32,
        name: &str,
        parent: Option<u32>,
        order: u32,
        pos: [f32; 3],
    ) -> Record {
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
            materials: vec![None],
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        }
    }

    #[test]
    fn explicit_domains_put_streaming_lights_scripts_and_ui_in_spatial_boxes_not_section_zero() {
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
        persistent.put(SectionBoxSpec {
            mode: SectionBoxMode::Persistent,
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
        manual.put(SectionBoxSpec {
            mode: SectionBoxMode::Manual,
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
        streaming.put(SectionBoxSpec {
            mode: SectionBoxMode::AutoPartition,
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

        // Section 0 contains ONLY SunLight & MainCamera (zero local lights, scripts, or UIs!).
        let sec0_names: Vec<String> = part
            .persistent_section
            .entities
            .iter()
            .map(|r| r.require::<DisplayName>().unwrap().value)
            .collect();
        assert_eq!(sec0_names, vec!["SunLight", "MainCamera"]);

        // Manual always_loaded box is present with is_manual=true, always_loaded=true, and world-composed LandmarkMesh.
        let manual_desc = part
            .manifest
            .sections
            .iter()
            .find(|s| s.is_manual)
            .expect("manual section box");
        assert!(manual_desc.always_loaded);
        assert_eq!(manual_desc.label, "AlwaysLandmarkBox");
        assert_eq!(manual_desc.load_range, 150.0);
        assert_eq!(manual_desc.unload_range, 180.0);
        let manual_sec = &part.sections[&manual_desc.section_uid];
        assert_eq!(
            manual_sec.entities[0].require::<Pose>().unwrap().translation,
            [300.0, 5.0, 0.0]
        );

        // Local point light (range 35m) landed in 64m spatial bucket (NOT Section 0!).
        let b64 = part
            .manifest
            .sections
            .iter()
            .find(|s| !s.is_manual && (s.bucket_range - 64.0).abs() < 1e-3)
            .expect("64m bucket for local point light");
        let b64_names: Vec<String> = part.sections[&b64.section_uid]
            .entities
            .iter()
            .map(|r| r.require::<DisplayName>().unwrap().value)
            .collect();
        assert_eq!(b64_names, vec!["TorchPointLight"]);

        // Local script & local UI landed in 128m spatial bucket (NOT Section 0!).
        let b128 = part
            .manifest
            .sections
            .iter()
            .find(|s| !s.is_manual && (s.bucket_range - 128.0).abs() < 1e-3)
            .expect("128m bucket for local script and UI");
        let b128_names: Vec<String> = part.sections[&b128.section_uid]
            .entities
            .iter()
            .map(|r| r.require::<DisplayName>().unwrap().value)
            .collect();
        assert!(b128_names.contains(&"LocalTrigger".to_owned()));
        assert!(b128_names.contains(&"LocalKioskUI".to_owned()));
    }

    #[test]
    fn lightless_level_ref_expands_into_section_boxes_and_rejects_cycles() {
        let world_uid = AssetUid::deterministic("part.ref", "world");
        let sub_uid = AssetUid::deterministic("part.ref", "sub_outpost");
        let tower_mesh = AssetUid::deterministic("part.ref", "tower");

        // Sublevel has NO lights and NO environment — shares Main Level's Persistent lighting.
        let mut sub_doc = Document::new("scene", sub_uid, "Outpost".into());
        sub_doc.next_id = 5;
        let mut tower = make_entity(1, "OutpostTower", None, 0, [10.0, 0.0, 0.0]);
        tower.put(make_mesh_spec(tower_mesh));
        tower.put(LodSpec {
            lod_range: 200.0,
            ..LodSpec::default()
        });
        sub_doc.entities = vec![tower];
        sub_doc.normalize().unwrap();
        let sub_toml = Source::<false>(sub_doc).to_toml_bytes().unwrap();

        let mut reg = AssetRegistry::default();
        reg.insert(AssetRecord {
            uid: sub_uid,
            package_path: PackagePath::parse("/assets/scenes/sub_outpost").unwrap(),
            kind: ResourceKind::Scene,
            source_file: "assets/scenes/sub_outpost.scene.toml".into(),
            meta_file: None,
            sub_name: None,
            sub_index: None,
            source_hash: "h".into(),
            is_builtin: false,
        })
        .unwrap();

        let mut world = Document::new("scene", world_uid, "MainWorld".into());
        world.next_id = 10;
        let mut persistent = make_entity(1, "Persistent", None, 0, [0.0; 3]);
        persistent.put(SectionBoxSpec {
            mode: SectionBoxMode::Persistent,
            ..Default::default()
        });
        let mut sun = make_entity(2, "MainSun", Some(1), 0, [0.0; 3]);
        sun.put(LightSpec {
            kind: LightKind::Directional,
            ..Default::default()
        });
        let mut streaming = make_entity(3, "Streaming", None, 1, [0.0; 3]);
        streaming.put(SectionBoxSpec {
            mode: SectionBoxMode::AutoPartition,
            ..Default::default()
        });
        let mut lref = make_entity(4, "OutpostRef", Some(3), 0, [180.0, 0.0, -40.0]);
        lref.put(LevelRefSpec {
            scene: sub_uid,
            data_layers: vec!["outpost".into()],
        });
        world.entities = vec![persistent, sun, streaming, lref];
        world.normalize().unwrap();

        let part = partition_scene_document(&world, &reg, &|path| {
            if path == "assets/scenes/sub_outpost.scene.toml" {
                Ok(sub_toml.clone())
            } else {
                Err(falx_runtime::foundation::Error(format!("missing {path}")))
            }
        })
        .unwrap()
        .unwrap();

        assert_eq!(part.persistent_section.entities.len(), 1);
        assert_eq!(part.manifest.sections.len(), 1);
        let box_desc = &part.manifest.sections[0];
        assert_eq!(box_desc.bucket_range, 256.0);
        assert_eq!(box_desc.data_layers.len(), 1);
        let expanded_tower = &part.sections[&box_desc.section_uid].entities[0];
        assert_eq!(
            expanded_tower.require::<Pose>().unwrap().translation,
            [190.0, 0.0, -40.0]
        );

        // Cyclic falx.level_ref (world -> sub -> world) MUST be rejected!
        let mut cyclic_sub = Document::new("scene", sub_uid, "Cyclic".into());
        cyclic_sub.next_id = 5;
        let mut back = make_entity(1, "BackToMain", None, 0, [0.0; 3]);
        back.put(LevelRefSpec {
            scene: world_uid,
            data_layers: vec![],
        });
        cyclic_sub.entities = vec![back];
        cyclic_sub.normalize().unwrap();
        let cyclic_bytes = Source::<false>(cyclic_sub).to_toml_bytes().unwrap();
        assert!(
            partition_scene_document(&world, &reg, &|_| Ok(cyclic_bytes.clone())).is_err()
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
        fine_a.put(LodSpec {
            lod_range: 120.0,
            metric: LodMetric::Distance,
            levels: vec![LodLevelSpec {
                mesh: fine_mesh,
                materials: vec![None],
                threshold: 120.0,
            }],
            parent_group: Some(10),
            ..LodSpec::default()
        });
        let mut fine_b = make_entity(2, "FineB", None, 1, [10.0, 0.0, 0.0]);
        fine_b.put(make_mesh_spec(fine_mesh));
        fine_b.put(LodSpec {
            lod_range: 120.0,
            parent_group: Some(10),
            ..LodSpec::default()
        });
        let mut hlod0 = make_entity(3, "Hlod0", None, 2, [5.0, 0.0, 0.0]);
        hlod0.put(make_mesh_spec(hlod0_mesh));
        hlod0.put(LodSpec {
            lod_range: 320.0,
            represents_group: Some(10),
            parent_group: Some(100),
            split_threshold: Some(120.0),
            ..LodSpec::default()
        });
        let mut hlod1 = make_entity(4, "Hlod1", None, 3, [5.0, 0.0, 0.0]);
        hlod1.put(make_mesh_spec(hlod1_mesh));
        hlod1.put(LodSpec {
            lod_range: 900.0,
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
            lod_range: 100.0,
            parent_group: Some(999),
            ..LodSpec::default()
        });
        orphan.entities.push(bad_child);
        assert!(partition_scene_document(&orphan, &reg, &|_| unreachable!()).is_err());

        // Negative 2: Cyclic HLOD chain (group 10 -> 100 -> 10)
        let mut cyclic = doc.clone();
        cyclic.entities[3].put(LodSpec {
            lod_range: 900.0,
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
            lod_range: 320.0,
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
