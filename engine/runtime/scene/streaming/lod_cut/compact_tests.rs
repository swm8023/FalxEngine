use super::*;
use crate::{
    fileloader::{
        cooked::ResolvedMaterialV2,
        ecs_asset::{FalxComponent, Record},
        world_format::{
            CellAsset,
            cell_codec::{ModelTableEntry, Purpose, ResolvedInput, RuleTableEntry},
            columns::{CellColumns, fixture, scene_registry},
        },
    },
    foundation::WorldId,
    render::sync::{RenderStateDelta, extract_world_delta},
    residency::GpuResidencyEvent,
    scene::{
        LodSpec, MeshDescriptors, MeshRenderer, PlanarReflection,
        assets::fallback_plane_mesh,
        components::{
            MeshLodDefaults,
            mesh_definition::tests::{tower, uid},
        },
        streaming::install_source_model,
    },
};

#[test]
fn affine_world_sphere_covers_transformed_box_and_drives_screen_lod() {
    use crate::ecs::Tick;
    use crate::scene::{Pose, hierarchy::propagate_transforms};

    let (mut model, spec) = tower();
    model.aabb_min = [1., -3., 0.5];
    model.aabb_max = [5., -1., 1.5];
    model.lod.metric = LodMetric::ScreenSize;
    model.lod.thresholds = vec![0.5, 0.25, 0.1, 0.];
    let mut world = World::new(WorldId(91));
    let base = Pose {
        rotation: [-0.4, 0.7, 0.1],
        scale: [-4., 2., 1.],
        translation: [1., -4., 8.],
    };
    let local = Pose {
        rotation: [0.3, -0.6, 0.8],
        scale: [1., 2., 0.5],
        translation: [6., 1., -3.],
    };
    let parent = world.ecs.spawn(base).id();
    let e = world.ecs.spawn((crate::scene::Parent(parent), local)).id();
    install_source_model(&mut world.ecs, e, &model, spec, None).unwrap();
    let store = AssetStore::default();
    let mut life = AssetLifecycleManager::default();
    for pose in [base, Pose::default()] {
        *world.ecs.get_mut::<Pose>(parent).unwrap() = pose;
        propagate_transforms(&mut world.ecs, Tick::new(0));
        let reference = pose.matrices().0 * local.matrices().0;
        let center = reference.transform_point3(Vec3::new(3., -2., 1.));
        let corners: [Vec3; 8] = std::array::from_fn(|i| {
            let point = std::array::from_fn(|d| {
                if i & (1 << d) == 0 {
                    model.aabb_min[d]
                } else {
                    model.aabb_max[d]
                }
            });
            reference.transform_point3(Vec3::from_array(point))
        });
        let radius = corners
            .iter()
            .map(|p| p.distance(center))
            .fold(0., f32::max);
        let (box_center, extent) = crate::render::compute_world_aabb(
            world.ecs.get::<WorldTransform>(e).unwrap().matrix(),
            model.aabb_min,
            model.aabb_max,
        )
        .unwrap();
        let lo = corners.into_iter().fold(Vec3::INFINITY, Vec3::min);
        let hi = corners.into_iter().fold(Vec3::NEG_INFINITY, Vec3::max);
        assert!((Vec3::from(box_center) - Vec3::from(extent)).abs_diff_eq(lo, 1e-5));
        assert!((Vec3::from(box_center) + Vec3::from(extent)).abs_diff_eq(hi, 1e-5));
        for (fraction, tier) in [(0.55, 0), (0.45, 1), (0.2, 2), (0.08, 3)] {
            let distance = radius / (fraction * (std::f32::consts::FRAC_PI_4 * 0.5).tan());
            let eye = (center + Vec3::Z * distance).to_array();
            world
                .ecs
                .insert_resource(StreamingSources(smallvec::smallvec![(eye, 1.)]));
            step_lod_residency_and_cut(&mut world, &store, &mut life);
            let b = world.ecs.get::<WorldBounds>(e).unwrap();
            assert!(b.center.abs_diff_eq(center, 1e-5), "{b:?} vs {center:?}");
            assert!(
                corners
                    .iter()
                    .all(|p| p.distance(b.center) <= b.radius + 1e-5)
            );
            assert!((radius - b.radius).abs() < 1e-5, "{b:?} vs {radius}");
            if tier == 0 {
                eprintln!(
                    "corner reference: center error {}, radius error {}",
                    b.center.distance(center),
                    (radius - b.radius).abs()
                );
            }
            assert_eq!(
                world.ecs.get::<LodState>(e).unwrap().target_lod(),
                Some(tier)
            );
        }
    }
}

fn slot(name: &str, lod: Option<u8>) -> MaterialOverride {
    MaterialOverride {
        slot: "10".into(),
        material: uid(name),
        lod,
    }
}

fn fixture_rows(fixed: bool, scale: f32) -> (CellAsset, ResolvedInput) {
    let (mut definition, _) = tower();
    definition.uid = uid(if fixed { "fixed" } else { "tower" });
    if fixed {
        definition.levels.truncate(1);
        definition.lod = MeshLodDefaults::from_lod(None);
    }
    if !fixed {
        definition.lod.preload_margin_ratio = 0.15;
        definition.levels[3]
            .exceptions
            .push(crate::fileloader::cooked::MaterialSlot {
                id: "10".into(),
                display_name: "wall".into(),
                default_material: None,
            });
    }
    let mut spec: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":definition.uid})).unwrap();
    spec.material_overrides.push(slot("paint", None));
    let input = ResolvedInput::from_model(
        ModelTableEntry {
            definition,
            version: "v1".into(),
        },
        &spec,
        None,
        scale,
    )
    .unwrap();
    let mut row = Record::new(42);
    use crate::scene::components::{DisplayName, Hierarchy, Pose};
    row.put(DisplayName {
        value: "Tower".into(),
    });
    row.put(Pose {
        translation: [0.; 3],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    row.put(Hierarchy {
        parent: None,
        order: 0,
    });
    row.put(spec);
    row.put(PlanarReflection {
        plane: [0., 1., 0., 0.],
    });
    (
        CellAsset {
            entities: vec![row],
            ..Default::default()
        },
        input,
    )
}

fn wire(cell: &CellAsset, input: ResolvedInput) -> Vec<u8> {
    let inputs = cell
        .entities
        .iter()
        .map(|r| (r.id, input.clone()))
        .collect();
    fixture::encode(uid("world"), uid("cell"), cell, &inputs, Purpose::Play).unwrap()
}

fn mount(world: &mut World, raw: &[u8]) -> crate::foundation::Result<Vec<Entity>> {
    use crate::scene::components::columns::{PreparedScene, ScenePlacement};
    let scene = PreparedScene::decode("fixture", raw, &scene_registry()?, Purpose::Play, "pc")?;
    let mut staged = scene.stage(
        &mut world.ecs,
        ScenePlacement::new(
            crate::fileloader::world_format::CellId(1),
            &AssetStore::default(),
        ),
    )?;
    staged.publish_rules(&mut world.ecs)?;
    Ok(staged.columns.entities().to_vec())
}

fn install(world: &mut World, fixed: bool, scale: f32) -> Entity {
    let (rows, input) = fixture_rows(fixed, scale);
    mount(world, &wire(&rows, input)).unwrap()[0]
}

#[test]
fn explicit_equal_rule_survives_cook_and_model_default_change() {
    use rules::{LodRule, LodRuleTable, RuleEdit};
    let (mut cell, input) = fixture_rows(false, 1.);
    let r = input.rule.as_ref().unwrap();
    let spec = LodSpec {
        levels: r
            .thresholds
            .iter()
            .map(|&threshold| crate::scene::components::LodLevelSpec { threshold })
            .collect(),
        entry_lod: r.entry,
        metric: r.metric,
        hysteresis_ratio: r.hysteresis,
        preload_margin_ratio: r.preload,
        ..Default::default()
    };
    // The multiplier includes a platform adjustment. Keep the original field
    // for editing and use the cooked value for the selector.
    let rows = &mut cell.entities;
    let mut custom = rows[0].clone();
    custom.id = 43;
    custom.put(crate::scene::components::Hierarchy {
        parent: None,
        order: 1,
    });
    custom.put(spec);
    rows[0].put(LodSpec {
        distance_scale: 2.,
        ..Default::default()
    });
    rows.push(custom);
    let wire = wire(&cell, input);
    let registry = scene_registry().unwrap();
    let decoded = CellColumns::decode("tower", &wire, &registry).unwrap();
    assert_eq!(decoded.encode(&registry).unwrap(), wire);
    for key in ["material_overrides", "distance_scale", "entry_lod"] {
        assert!(
            wire.windows(key.len())
                .filter(|w| *w == key.as_bytes())
                .count()
                <= 1
        );
    }
    let mut stale = wire.clone();
    stale[8..12].copy_from_slice(&7u32.to_le_bytes());
    let mut w = World::new(WorldId(95));
    assert!(mount(&mut w, &stale).is_err());
    let [a, b]: [Entity; 2] = mount(&mut w, &wire).unwrap().try_into().unwrap();
    let mut life = AssetLifecycleManager::default();
    let store = AssetStore::default();
    frame(&mut w, &store, &mut life, 60.);
    let index = |w: &World, e| w.ecs.get::<Lod>(e).unwrap().rule_index();
    let target = |w: &World, e| w.ecs.get::<LodState>(e).unwrap().target_lod();
    assert_eq!(index(&w, a), index(&w, b));
    assert_eq!((target(&w, a), target(&w, b)), (Some(1), Some(1)));
    let source = w.ecs.get::<MeshRenderer>(a).unwrap().handle().rule_source();
    let rule = LodRule::new(LodMetric::Distance, 0, 0., 0., &[70., 80., 160., 300.]).unwrap();
    w.ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::SetDefault { source, rule });
    frame(&mut w, &store, &mut life, 60.);
    assert_ne!(index(&w, a), index(&w, b));
    assert_eq!((target(&w, a), target(&w, b)), (Some(0), Some(1)));
    w.ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::Override {
            entity: b,
            rule: None,
        });
    frame(&mut w, &store, &mut life, 60.);
    assert_eq!(index(&w, a), index(&w, b));
    assert_eq!(target(&w, b), Some(0));
}

#[test]
fn packed_state_preserves_all_256_ordinals_and_gate_flags() {
    let mut state = LodState::default();
    for tier in (0..=u8::MAX).map(Some).chain([None]) {
        state.set_active(tier);
        state.set_target(tier);
        state.set_prefetch(tier);
        for mode in [
            None,
            Some(AssetLoadMode::OnDemand),
            Some(AssetLoadMode::Auto),
            Some(AssetLoadMode::AlwaysResident),
        ] {
            state.gates(true, mode);
            assert_eq!(state.demand(), mode);
            assert!(state.visible());
            assert_eq!(
                (state.active_lod(), state.target_lod(), state.prefetch()),
                (tier, tier, tier)
            );
        }
    }
}

#[test]
fn malformed_cell_rejected_before_installing_descriptors() {
    let (cell, input) = fixture_rows(false, 1.);
    let raw = wire(&cell, input);
    let registry = scene_registry().unwrap();
    let decoded = CellColumns::decode("tower", &raw, &registry).unwrap();
    assert!(!decoded.dependencies.iter().any(|d| d.uid == uid("tower")));
    for name in ["G0", "G1", "G2", "G3", "paint"] {
        assert!(decoded.dependencies.iter().any(|d| d.uid == uid(name)));
    }
    for key in ["models", "overrides", "rules"] {
        let mut invalid = decoded.clone();
        invalid.shared.retain(|b| b.key != key);
        assert!(invalid.encode(&registry).is_err());
    }
    for offset in [0, 4] {
        let bytes = &decoded.batches[0]
            .columns
            .iter()
            .find(|c| c.key == MeshRenderer::KEY)
            .unwrap()
            .data;
        let start = bytes.as_ptr() as usize - raw.as_ptr() as usize + offset;
        let mut invalid = raw.clone();
        invalid[start..start + 4].copy_from_slice(&42u32.to_le_bytes());
        let hash = crate::foundation::binary::sha256(&invalid[48..]);
        invalid[16..48].copy_from_slice(&hash);
        let mut world = World::new(WorldId(99));
        assert!(mount(&mut world, &invalid).is_err());
        assert!(
            world
                .ecs
                .get_resource::<MeshDescriptors>()
                .is_none_or(|table| table.is_empty())
        );
    }
    for key in ["materials", "lod_meshes"] {
        let mut row = cell.entities[0].clone();
        row.components.get_mut(MeshRendererSpec::KEY).unwrap()[key] =
            serde_json::json!([uid("G0")]);
        assert!(row.require::<MeshRendererSpec>().is_err());
    }
    let mut row = cell.entities[0].clone();
    row.components.insert(
        "falx.lod".into(),
        serde_json::json!({"levels":[{"threshold":30., "mesh":uid("G0")}]}),
    );
    assert!(row.require::<LodSpec>().is_err());
}

fn frame(world: &mut World, store: &AssetStore, mgr: &mut AssetLifecycleManager, d: f32) {
    world.ecs.increment_change_tick();
    world
        .ecs
        .insert_resource(StreamingSources(smallvec::smallvec![([d, 0., 0.], 1.)]));
    step_lod_residency_and_cut(world, store, mgr);
}

fn upload(store: &AssetStore, mgr: &mut AssetLifecycleManager, name: &str, parts: usize) {
    let mut mesh = fallback_plane_mesh();
    mesh.submeshes[0].default_material = Some(uid("wrong"));
    mesh.submeshes.resize(parts, mesh.submeshes[0].clone());
    store.upsert_mesh(uid(name), Arc::new(mesh));
    mgr.on_gpu_event(GpuResidencyEvent::Ready {
        uid: uid(name),
        kind: ResourceKind::Mesh,
        version: 1,
        vram_bytes: 100,
    });
}

fn materials(store: &AssetStore) {
    for name in ["paint", "glass", "frost", "game", "stone", "shared"] {
        store.upsert_material(
            uid(name),
            Arc::new(ResolvedMaterialV2::default_standard_lit()),
        );
    }
}

fn assert_bound(w: &World, e: Entity, mesh: &str, palette: &[&str]) {
    let b = w.ecs.get::<MeshBinding>(e).unwrap().0.as_ref().unwrap();
    assert_eq!(b.mesh, uid(mesh));
    assert_eq!(
        b.materials,
        palette
            .iter()
            .map(|name| Some(uid(name)))
            .collect::<Vec<_>>()
    );
}

#[test]
fn driven_initial_middle_tier_is_extracted_before_anchor_and_entry_arrive() {
    for static_cell in [false, true] {
        middle_tier_before_anchor(static_cell);
    }
}

fn middle_tier_before_anchor(static_cell: bool) {
    use crate::render::{driven::SubmissionMode, sync::RenderScene};
    let mut w = World::new(WorldId(182));
    w.ecs.insert_resource(SubmissionMode::Gpu);
    let mut manager = AssetLifecycleManager::default();
    let store = AssetStore::default();
    let (mut model, spec) = tower();
    model.lod.entry_lod = 2;
    materials(&store);
    upload(&store, &mut manager, "G1", 2);
    let e = w.ecs.spawn(crate::scene::Pose::default()).id();
    install_source_model(&mut w.ecs, e, &model, spec, None).unwrap();
    if static_cell {
        w.ecs.entity_mut(e).insert(CellMembership(CellId(3)));
    }
    let mut scene = RenderScene::new(WorldId(182));
    let mut key = None;
    for (stage, ready) in [(0, vec![1]), (1, vec![1, 2]), (2, vec![0, 1, 2])] {
        if stage == 1 {
            upload(&store, &mut manager, "G2", 1);
        }
        if stage == 2 {
            upload(&store, &mut manager, "G0", 3);
        }
        frame(&mut w, &store, &mut manager, 10.);
        let binding = w.ecs.get::<MeshBinding>(e).unwrap();
        let payload = binding.2.as_ref().unwrap();
        assert_eq!(payload.entry, 2);
        assert_eq!(w.ecs.get::<LodState>(e).unwrap().target_lod(), Some(0));
        assert_eq!(
            payload
                .tiers
                .iter()
                .filter(|t| t.ready)
                .map(|t| t.level)
                .collect::<Vec<_>>(),
            ready
        );
        scene
            .apply_delta(extract_world_delta(&mut w, &store))
            .unwrap();
        let snapshot = scene.draw_items_snapshot();
        assert_eq!(snapshot.len(), 1, "lost resident tier at stage {stage}");
        let draw = &snapshot[0];
        assert_eq!(*key.get_or_insert(draw.object_key), draw.object_key);
        assert!(draw.cast_shadow);
        let selection = draw.source.payload.as_ref().unwrap();
        assert_eq!(
            selection.select(100., 1., Some(1)),
            Some(if stage == 2 { 0 } else { 1 })
        );
        if stage == 0 {
            assert_eq!(draw.mesh.uid, uid("G1"));
            assert_eq!(draw.materials[0].unwrap().uid, uid("frost"));
        }
    }
}

#[test]
fn driven_streaming_distances_work_once_per_static_source_range() {
    use crate::render::driven::SubmissionMode;
    let mut w = World::new(WorldId(177));
    w.ecs.insert_resource(SubmissionMode::Gpu);
    let mut manager = AssetLifecycleManager::default();
    let store = AssetStore::default();
    let (model, spec) = tower();
    materials(&store);
    for (geometry, parts) in [("G0", 3), ("G1", 2), ("G2", 1), ("G3", 1)] {
        upload(&store, &mut manager, geometry, parts);
    }
    let mut entities = vec![];
    for i in 0..128 {
        let e = w.ecs.spawn((CellMembership(CellId(1)), FixedBounds)).id();
        install_source_model(&mut w.ecs, e, &model, spec.clone(), None).unwrap();
        w.ecs.get_mut::<WorldBounds>(e).unwrap().center =
            Vec3::new(if i == 0 { 70. } else { 0. }, 0., 0.);
        entities.push(e);
    }
    for d in [10., 10., 10., 11.] {
        frame(&mut w, &store, &mut manager, d);
    }
    let stats = w.ecs.resource::<BindingStats>();
    assert_eq!(
        (stats.lod_ranges, stats.lod_visited, stats.lod_selected),
        (1, 0, 0)
    );
    let payload = |e| w.ecs.get::<MeshBinding>(e).unwrap().2.clone().unwrap();
    let a = payload(entities[0]);
    let b = payload(entities[1]);
    assert_eq!(a.select(59. * 59., 1., None), Some(1));
    assert_eq!(b.select(11. * 11., 1., None), Some(0));
    frame(&mut w, &store, &mut manager, 200.);
    let moved = w
        .ecs
        .get::<MeshBinding>(entities[1])
        .unwrap()
        .2
        .as_ref()
        .unwrap();
    assert_eq!(moved.select(200. * 200., 1., None), Some(3));
    assert_eq!(moved.select(301. * 301., 1., None), None);
    w.ecs
        .entity_mut(entities[1])
        .insert(CellMembership(CellId(2)));
    frame(&mut w, &store, &mut manager, 201.);
    assert_eq!(w.ecs.resource::<BindingStats>().lod_ranges, 2);
    // A non-camera streaming source remains far. A different main camera
    // still needs ready close geometry from this mounted Cell.
    use crate::scene::streaming::cell_box::RenderOrigins;
    w.ecs
        .insert_resource(RenderOrigins(smallvec::smallvec![([11., 0., 0.], 1.)]));
    frame(&mut w, &store, &mut manager, 201.);
    let view = w
        .ecs
        .get::<MeshBinding>(entities[1])
        .unwrap()
        .2
        .as_ref()
        .unwrap();
    assert_eq!(view.select(11. * 11., 1., None), Some(0));
    assert_eq!(view.select(201. * 201., 1., None), Some(3));
    w.ecs.remove_resource::<RenderOrigins>();
    w.ecs.insert_resource(SubmissionMode::Legacy);
    frame(&mut w, &store, &mut manager, 12.);
    assert_eq!(
        w.ecs.get::<LodState>(entities[1]).unwrap().active_lod(),
        Some(0)
    );
    assert_eq!(
        w.ecs.get::<LodState>(entities[0]).unwrap().active_lod(),
        Some(1)
    );
}

#[test]
fn source_model_inherits_default_range_and_releases_old_rules_on_edit() {
    let (model, spec) = tower();
    let mut w = World::new(WorldId(98));
    let mut m = AssetLifecycleManager::default();
    let store = AssetStore::default();
    let entity = w.ecs.spawn_empty().id();
    let mut lod = LodSpec {
        distance_scale: 2.,
        ..Default::default()
    };
    install_source_model(&mut w.ecs, entity, &model, spec.clone(), Some(&lod)).unwrap();
    materials(&store);
    upload(&store, &mut m, "G1", 2);
    frame(&mut w, &store, &mut m, 120.);
    let node = w.ecs.get::<LodState>(entity).unwrap();
    assert_eq!(w.ecs.get::<Lod>(entity).unwrap().max_range(), 300.);
    assert_eq!(node.active_lod(), Some(1));
    assert_bound(&w, entity, "G1", &["frost", "stone"]);
    assert!(m.entry(model.uid, ResourceKind::Mesh).is_none());
    lod.lod_range = Some(550.);
    lod.distance_scale = 1.;
    install_source_model(&mut w.ecs, entity, &model, spec.clone(), Some(&lod)).unwrap();
    upload(&store, &mut m, "G2", 1);
    frame(&mut w, &store, &mut m, 120.);
    assert_eq!(w.ecs.get::<Lod>(entity).unwrap().max_range(), 550.);
    assert_bound(&w, entity, "G2", &["stone"]);
    w.ecs.despawn(entity);
    frame(&mut w, &store, &mut m, 120.);
    assert_eq!(m.stats().active_leases, 0);
    assert!(w.ecs.resource::<MeshDescriptors>().is_empty());
}

#[test]
fn single_threshold_without_range_or_group_stays_fixed_in_source_and_cell() {
    let (cell, mut input) = fixture_rows(true, 1.);
    let model = &mut Arc::make_mut(input.model.as_mut().unwrap()).definition;
    model.lod.thresholds = vec![40.];
    input.rule = Some(RuleTableEntry::from_defaults(&model.lod));
    let spec: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":model.uid})).unwrap();

    let mut w = World::new(WorldId(23));
    let source = w.ecs.spawn_empty().id();
    install_source_model(&mut w.ecs, source, model, spec, None).unwrap();
    let cooked = mount(&mut w, &wire(&cell, input)).unwrap()[0];
    for entity in [source, cooked] {
        assert!(w.ecs.get::<MeshRenderer>(entity).is_some());
        assert!(w.ecs.get::<Lod>(entity).is_none());
        assert!(w.ecs.get::<LodState>(entity).is_none());
        assert!(w.ecs.get::<LodLeases>(entity).is_none());
    }
}

#[test]
fn fixed_draw_uses_only_committed_ranges_and_releases_on_remove() {
    let mut w = World::new(WorldId(21));
    let mut m = AssetLifecycleManager::default();
    let s = AssetStore::default();
    let e = install(&mut w, true, 1.);
    assert!(w.ecs.get::<Lod>(e).is_none());
    assert!(w.ecs.get::<WorldBounds>(e).is_none());
    assert!(w.ecs.get::<LodState>(e).is_none());
    assert!(w.ecs.get::<LodLeases>(e).is_none());
    let r = w.ecs.get::<MeshRenderer>(e).unwrap();
    assert_eq!(
        w.ecs
            .resource::<MeshDescriptors>()
            .resolve(r, 0, &[])
            .unwrap()
            .ranges
            .len(),
        3
    );
    assert_eq!(m.entries().count(), 0);
    materials(&s);
    frame(&mut w, &s, &mut m, 0.);
    assert!(m.entry(uid("fixed"), ResourceKind::Mesh).is_none());
    assert_eq!(
        m.entry(uid("G0"), ResourceKind::Mesh).map(|e| e.ref_count),
        Some(1)
    );
    assert_eq!(
        m.entry(uid("paint"), ResourceKind::Material)
            .unwrap()
            .ref_count,
        1
    );
    assert!(!w.ecs.get::<MeshBinding>(e).unwrap().is_visible());
    upload(&s, &mut m, "G0", 3);
    frame(&mut w, &s, &mut m, 0.);
    assert_bound(&w, e, "G0", &["paint", "glass", "paint"]);
    let delta = extract_world_delta(&mut w, &s);
    let [RenderStateDelta::UpsertMesh(id, proxy)] = delta.render_states.as_slice() else {
        panic!()
    };
    assert_eq!(*id, e);
    assert!(proxy.visible);
    assert_eq!(proxy.reflection_plane, Some([0., 1., 0., 0.]));
    assert_eq!(proxy.materials[2].unwrap().uid, uid("paint"));
    frame(&mut w, &s, &mut m, 0.);
    assert!(extract_world_delta(&mut w, &s).render_states.is_empty());
    MeshRenderer::remove(&mut w.ecs, e);
    frame(&mut w, &s, &mut m, 0.);
    assert_eq!(m.stats().active_leases, 0);
    assert!(
        matches!(extract_world_delta(&mut w,&s).render_states.as_slice(),[RenderStateDelta::RemoveMesh(id)] if *id==e)
    );
}

#[test]
fn two_cells_switch_after_gpu_and_revert_gameplay_while_stationary() {
    let mut w = World::new(WorldId(22));
    let mut m = AssetLifecycleManager::default();
    let s = AssetStore::default();
    let a = install(&mut w, false, 1.);
    let b = install(&mut w, false, 2.);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().len(), 1);
    materials(&s);
    upload(&s, &mut m, "G2", 1);
    upload(&s, &mut m, "G1", 2);
    frame(&mut w, &s, &mut m, 120.);
    assert_eq!(w.ecs.get::<LodState>(a).unwrap().active_lod(), Some(2));
    assert_eq!(w.ecs.get::<LodState>(b).unwrap().active_lod(), Some(1));
    assert_bound(&w, a, "G2", &["paint"]);
    assert_bound(&w, b, "G1", &["frost", "paint"]);
    for name in ["wrong", "stone", "glass"] {
        assert!(m.entry(uid(name), ResourceKind::Material).is_none());
    }
    w.ecs.entity_mut(b).insert(InstanceMaterialOverrides(vec![
        slot("game", Some(1)),
        slot("shared", None),
    ]));
    frame(&mut w, &s, &mut m, 120.);
    assert_bound(&w, b, "G1", &["frost", "game"]);
    w.ecs.entity_mut(b).remove::<InstanceMaterialOverrides>();
    frame(&mut w, &s, &mut m, 120.);
    assert_bound(&w, b, "G1", &["frost", "paint"]);
    frame(&mut w, &s, &mut m, 10.);
    assert_bound(&w, a, "G2", &["paint"]);
    assert_eq!(m.entry(uid("G0"), ResourceKind::Mesh).unwrap().ref_count, 2);
    let near = uid("G0");
    let kind = ResourceKind::Mesh;
    m.on_cpu_ready(near, kind, 1, 100);
    m.on_gpu_event(GpuResidencyEvent::Failed {
        uid: near,
        kind,
        version: 1,
        message: "tier upload failed".into(),
    });
    for _ in 0..3 {
        frame(&mut w, &s, &mut m, 10.);
        let state = w.ecs.get::<LodState>(a).unwrap();
        assert_eq!((state.target_lod(), state.active_lod()), (Some(0), Some(2)));
        assert_bound(&w, a, "G2", &["paint"]);
        assert_bound(&w, b, "G1", &["frost", "paint"]);
    }
    m.retry_failed(near, kind);
    assert!(m.pending_gpu_uploads(|_, _| true).contains(&(near, kind)));
    upload(&s, &mut m, "G0", 3);
    for _ in 0..4 {
        frame(&mut w, &s, &mut m, 10.);
    }
    assert_bound(&w, a, "G0", &["paint", "glass", "paint"]);
    assert_bound(&w, b, "G0", &["paint", "glass", "paint"]);
    let stats = w.ecs.resource::<BindingStats>();
    assert_eq!(
        (
            stats.lod_visited,
            stats.mesh_changed,
            stats.materials_rebuilt,
            stats.leases_acquired,
            stats.bindings_committed
        ),
        (0, 0, 0, 0, 0)
    );
    w.ecs.despawn(a);
    frame(&mut w, &s, &mut m, 10.);
    assert_eq!(m.entry(uid("G0"), ResourceKind::Mesh).unwrap().ref_count, 1);
    w.ecs.despawn(b);
    frame(&mut w, &s, &mut m, 10.);
    assert_eq!(m.stats().active_leases, 0);
    assert!(w.ecs.resource::<MeshDescriptors>().is_empty());
}

#[test]
fn attachment_replacement_and_motion_do_not_rebind_or_duplicate_tier_leases() {
    use crate::{
        fileloader::cooked::{CookedPixelFormat, CookedTextureDimension, TextureAsset, TextureMip},
        foundation::math::Mat4,
        residency::AssetResidencyState,
        scene::streaming::demand,
    };
    let mut w = World::new(WorldId(29));
    let mut mgr = AssetLifecycleManager::default();
    let store = AssetStore::default();
    let e = install(&mut w, false, 1.);
    materials(&store);
    upload(&store, &mut mgr, "G1", 2);
    let map = Lightmap {
        texture: uid("chart"),
        uv_transform: [1., 1., 0., 0.],
        scale: 2.,
        dual_state: true,
        baked_model: Some(Mat4::IDENTITY.to_cols_array()),
    };
    let kind = ResourceKind::Texture;
    let refs = |mgr: &AssetLifecycleManager, texture| mgr.entry(texture, kind).unwrap().gpu_refs;
    w.ecs.entity_mut(e).insert((map, WorldTransform::default()));
    frame(&mut w, &store, &mut mgr, 35.);
    assert_eq!(w.ecs.get::<LodState>(e).unwrap().prefetch(), Some(0));
    assert_eq!(refs(&mgr, map.texture), 1);
    demand::test_reconcile(&mut w, &store, &mut mgr);
    assert!(demand::in_operation(&w.ecs, map.texture, kind));
    assert_bound(&w, e, "G1", &["frost", "paint"]);
    let graph = w.ecs.get::<MeshBinding>(e).unwrap().0.clone().unwrap();
    // Late delivery and replacement under the same UID must both advance the
    // upload, even if no mesh input or component value changes.
    for fill in [100, 200] {
        store.upsert_texture(
            map.texture,
            Arc::new(TextureAsset {
                width: 2,
                height: 1,
                layers: 1,
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba8Unorm,
                sampler: Default::default(),
                mips: vec![TextureMip {
                    width: 2,
                    height: 1,
                    data: vec![fill; 8],
                }],
            }),
        );
        frame(&mut w, &store, &mut mgr, 35.);
        let version = store.texture_version(map.texture).unwrap();
        assert!(matches!(
            mgr.entry(map.texture, kind).unwrap().state,
            AssetResidencyState::CpuReady { version: v } if v == version
        ));
        assert_eq!(refs(&mgr, map.texture), 1);
        assert_eq!(w.ecs.resource::<BindingStats>().leases_acquired, 0);
    }
    let next = uid("replacement");
    w.ecs.get_mut::<Lightmap>(e).unwrap().texture = next;
    w.ecs.entity_mut(e).remove::<PlanarReflection>();
    frame(&mut w, &store, &mut mgr, 35.);
    assert_eq!((refs(&mgr, map.texture), refs(&mgr, next)), (0, 1));
    let stats = w.ecs.resource::<BindingStats>();
    assert_eq!((stats.materials_rebuilt, stats.bindings_committed), (0, 0));
    assert!(Arc::ptr_eq(
        &graph,
        w.ecs.get::<MeshBinding>(e).unwrap().0.as_ref().unwrap()
    ));
    for (x, count) in [(0.25, 0), (0., 1)] {
        w.ecs
            .get_mut::<WorldTransform>(e)
            .unwrap()
            .model
            .translation
            .x = x;
        frame(&mut w, &store, &mut mgr, 35.);
        assert_eq!(refs(&mgr, next), count);
    }
    w.ecs.entity_mut(e).remove::<Lightmap>();
    frame(&mut w, &store, &mut mgr, 35.);
    assert_eq!(refs(&mgr, next), 0);
    assert!(w.ecs.get::<LightmapLease>(e).is_none());
    w.ecs.entity_mut(e).insert(map);
    frame(&mut w, &store, &mut mgr, 35.);
    w.ecs.despawn(e);
    frame(&mut w, &store, &mut mgr, 35.);
    assert_eq!(mgr.stats().active_leases, 0);
}

#[test]
fn scaled_child_enters_cut_only_when_entry_ready() {
    let mut w = World::new(WorldId(23));
    let mut m = AssetLifecycleManager::default();
    let s = AssetStore::default();
    let proxy = install(&mut w, false, 1.);
    let child = install(&mut w, false, 2.);
    w.ecs.entity_mut(proxy).insert(HlodProxy(7));
    w.ecs.entity_mut(child).insert(HlodMember(7));
    let mut table = GroupResidencyTable::default();
    table.states.push(GroupResidencyState::from_desc(
        &GroupDesc {
            group_id: 7,
            parent_group_id: None,
            center: [0.; 3],
            radius: 1.,
            metric: LodMetric::Distance,
            enter_threshold: 130.,
            exit_threshold: 150.,
            total_children: 1,
            proxy_cell: None,
            data_layers: vec![],
        },
        &HashSet::new(),
    ));
    table.reindex();
    w.ecs.insert_resource(table);
    materials(&s);
    upload(&s, &mut m, "G2", 1);
    upload(&s, &mut m, "G1", 2);
    frame(&mut w, &s, &mut m, 120.);
    assert_bound(&w, proxy, "G2", &["paint"]);
    assert!(!w.ecs.get::<MeshBinding>(child).unwrap().is_visible());
    upload(&s, &mut m, "G0", 3);
    frame(&mut w, &s, &mut m, 120.);
    assert_bound(&w, child, "G1", &["frost", "paint"]);
    assert!(!w.ecs.get::<MeshBinding>(proxy).unwrap().is_visible());
    frame(&mut w, &s, &mut m, 155.);
    assert_bound(&w, proxy, "G2", &["paint"]);
    assert!(!w.ecs.get::<MeshBinding>(child).unwrap().is_visible());
}

#[test]
fn stationary_retry_and_hot_reload_do_not_upload_twice() {
    use ResourceKind::{Mesh, Texture};
    let mut w = World::new(WorldId(24));
    let mut m = AssetLifecycleManager::default();
    let s = AssetStore::default();
    let e = install(&mut w, true, 1.);
    materials(&s);
    upload(&s, &mut m, "G0", 3);
    frame(&mut w, &s, &mut m, 0.);
    let mut changed = ResolvedMaterialV2::default_standard_lit();
    let tex = uid("new-texture");
    changed.textures.insert("base".into(), Some(tex));
    s.upsert_material(uid("game"), Arc::new(changed));
    w.ecs
        .entity_mut(e)
        .insert(InstanceMaterialOverrides(vec![slot("game", None)]));
    frame(&mut w, &s, &mut m, 0.);
    assert_bound(&w, e, "G0", &["paint", "glass", "paint"]);
    m.on_cpu_ready(tex, Texture, 1, 16);
    assert_eq!(m.pending_gpu_uploads(|_, _| true), [(tex, Texture)]);
    m.on_gpu_event(GpuResidencyEvent::Failed {
        uid: tex,
        kind: Texture,
        version: 1,
        message: "lost".into(),
    });
    frame(&mut w, &s, &mut m, 0.);
    assert_bound(&w, e, "G0", &["paint", "glass", "paint"]);
    assert!(m.pending_gpu_uploads(|_, _| true).is_empty());
    m.retry_failed(tex, Texture);
    assert_eq!(m.pending_gpu_uploads(|_, _| true), [(tex, Texture)]);
    m.on_gpu_event(GpuResidencyEvent::Ready {
        uid: tex,
        kind: Texture,
        version: 1,
        vram_bytes: 16,
    });
    frame(&mut w, &s, &mut m, 0.);
    assert_bound(&w, e, "G0", &["game", "glass", "game"]);
    s.upsert_material(
        uid("game"),
        Arc::new(ResolvedMaterialV2::default_standard_lit()),
    );
    frame(&mut w, &s, &mut m, 0.);
    assert_eq!(m.entry(tex, Texture).unwrap().ref_count, 0);
    assert_eq!(m.entry(uid("G0"), Mesh).unwrap().ref_count, 1);
    assert!(m.pending_gpu_uploads(|_, _| true).is_empty());
}

#[test]
fn prefetch_cancels_and_empty_exception_does_not_restore_geometry_default() {
    use crate::{
        residency::{LifecycleAction, SoftAssetRef},
        scene::streaming::demand,
    };
    let mut w = World::new(WorldId(25));
    let mut m = AssetLifecycleManager::default();
    let s = AssetStore::default();
    let e = install(&mut w, false, 1.);
    let near = uid("G0");
    let kind = ResourceKind::Mesh;
    let soft = SoftAssetRef::<()>::new(near);
    assert!(soft.status(&m, kind).is_none());
    w.ecs.entity_mut(e).insert(AssetLoadMode::OnDemand);
    frame(&mut w, &s, &mut m, 35.);
    assert!(m.drain_actions().is_empty());
    w.ecs.entity_mut(e).remove::<AssetLoadMode>();
    frame(&mut w, &s, &mut m, 35.);
    assert_eq!(w.ecs.get::<LodState>(e).unwrap().prefetch(), Some(0));
    assert_eq!(soft.status(&m, kind).unwrap().ref_count, 1);
    demand::test_reconcile(&mut w, &s, &mut m);
    assert!(!demand::in_operation(&w.ecs, near, kind));
    assert!(demand::in_operation(&w.ecs, uid("G1"), kind));
    let requests = m.drain_actions();
    let priorities: Vec<_> = requests
        .iter()
        .filter_map(|a| match a {
            LifecycleAction::RequestLoad { uid, priority, .. } if *uid == near => Some(*priority),
            _ => None,
        })
        .collect();
    assert_eq!(priorities, [PRIORITY_LOW]);
    let handle = w.ecs.get::<MeshRenderer>(e).unwrap().handle();
    let spec: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":uid("tower")})).unwrap();
    MeshRenderer::install(&mut w.ecs, e, handle, spec).unwrap();
    upload(&s, &mut m, "G3", 1);
    frame(&mut w, &s, &mut m, 220.);
    assert!(
        m.drain_actions()
            .contains(&LifecycleAction::CancelLoad { uid: near, kind })
    );
    assert_eq!(
        w.ecs
            .get::<MeshBinding>(e)
            .unwrap()
            .0
            .as_ref()
            .unwrap()
            .materials,
        [Some(
            crate::fileloader::uid::builtin_uids::default_material()
        )]
    );
    upload(&s, &mut m, "G0", 3);
    frame(&mut w, &s, &mut m, 220.);
    assert_eq!(
        w.ecs.get::<MeshBinding>(e).unwrap().mesh_uid(),
        Some(uid("G3"))
    );
    assert_eq!(soft.status(&m, kind).unwrap().ref_count, 0);
    MeshRenderer::remove(&mut w.ecs, e);
    frame(&mut w, &s, &mut m, 220.);
    assert_eq!(m.stats().active_leases, 0);
    assert!(w.ecs.get::<MeshRenderer>(e).is_none());
    assert!(w.ecs.get::<MeshBinding>(e).is_none());
}

#[test]
fn repeated_play_stop_drains_live_and_detached_holders() {
    use crate::{
        application::{Application, WorldCommand},
        fileloader::cooked::SceneAsset,
        gameplay::{PlayConfig, WORLD_PLAY},
    };
    struct Install;
    impl WorldCommand for Install {
        type Reply = Entity;
        fn apply(self, app: &mut Application) -> Entity {
            let w = app.worlds.get_mut(&WORLD_PLAY).unwrap();
            install(w, true, 1.);
            install(w, true, 1.)
        }
    }
    struct Remove(Entity);
    impl WorldCommand for Remove {
        type Reply = ();
        fn apply(self, app: &mut Application) {
            app.worlds.get_mut(&WORLD_PLAY).unwrap().ecs.despawn(self.0);
        }
    }
    let mut app = Application::default();
    let scene = SceneAsset::default();
    let mesh = uid("G0");
    for _ in 0..4 {
        app.start_play_session(
            PlayConfig {
                world_id: WORLD_PLAY,
                ..Default::default()
            },
            None,
            &scene,
            640,
            480,
        )
        .unwrap();
        let entity = app.dispatch(Install);
        app.simulate(1. / 60.).unwrap();
        assert_eq!(
            app.lifecycle
                .entry(mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            2
        );
        let w = &app.worlds[&WORLD_PLAY];
        let table = w.ecs.resource::<MeshDescriptors>();
        assert_eq!(table.len(), 1);
        assert_eq!(table.override_count(), 1);
        println!(
            "PIE descriptors={:?} leases={}",
            table.memory(),
            app.lifecycle.stats().active_leases
        );
        app.dispatch(Remove(entity));
        // No intervening demand tick: stop must drain the hook's queue too.
        app.stop_play_session(None);
        assert!(!app.worlds.contains_key(&WORLD_PLAY));
        assert_eq!(app.lifecycle.stats().active_leases, 0);
        assert_eq!(
            app.lifecycle
                .entry(mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            0
        );
        assert_eq!(app.drain_lifecycle_actions().iter().filter(|action| matches!(action,crate::residency::LifecycleAction::CancelLoad { uid, kind:ResourceKind::Mesh } if *uid==mesh)).count(),1);
    }
}
