use falx_runtime::{
    application::Application,
    fileloader::{
        cooked::{
            AnimationClipAsset, AnimatorData, BehaviorAsset, CellAsset, CellId, LightData,
            SceneAsset, TrackProperty, TransformTrack, UiLayoutAsset, UiNodeDef,
        },
        ecs_asset::Record,
        uid::{AssetUid, ResourceKind as Kind},
        world_format::WorldManifest,
    },
    foundation::{TargetId, WorldId},
    gameplay::{GameplayContext, GameplayHost, PlayConfig, WORLD_PLAY},
    render::{RenderStateDelta, extract_world_delta},
    residency::{
        AssetLifecycleManager, AssetLoadMode, GpuResidencyEvent, HardAssetRef, SoftAssetRef,
    },
    scene::{
        AssetStore, CellBox, DataLayerMembership, Environment, Level, LevelActivity, LevelStatus,
        Light, Lightmap, Lod, LodSpec, LodState, MeshRenderer, Name, Pose, TransformAnimator,
        Visibility, World, WorldTransform,
        assets::fallback_cube_mesh,
        components::{
            Behaviors, Binding, CellBoxMode, DataLayersSpec, Hierarchy, LoadModeSpec,
            MeshDefinition, MeshRendererSpec, UiDocument,
        },
        step_lod_residency_and_cut,
        streaming::{
            ActivityStats, SourceActivity, StreamingActivity, StreamingActivitySystem,
            demand::{self, RequiredAssets, active},
            lod_cut::{BindingStats, MeshBinding},
        },
    },
};
use std::sync::Arc;

fn uid(name: &str) -> AssetUid {
    AssetUid::deterministic("activity", name)
}

fn row(id: u32) -> Record {
    let mut row = Record::new(id);
    row.put(Name(format!("actor-{id}")));
    row.put(Pose::default());
    row.put(Hierarchy {
        parent: None,
        order: id,
    });
    row
}

fn layered_world() -> World {
    let mut world = World::new(WorldId(42));
    let manifest: WorldManifest = serde_json::from_value(serde_json::json!({
        "world_uid": AssetUid([1;16]), "name": "activity", "persistent_cell": AssetUid([2;16]),
        "data_layers": [{"id": 7, "name": "night", "default_active": true}]
    }))
    .unwrap();
    world.init_world_streaming(manifest);
    world
}

#[test]
fn independent_blockers_publish_only_effective_transitions() {
    let store = AssetStore::default();
    let mut world = layered_world();
    let e = world
        .ecs
        .spawn((
            Light(LightData::default()),
            Environment::default(),
            LevelActivity(true),
            SourceActivity(true),
            DataLayerMembership { layer_ids: vec![7] },
        ))
        .id();
    let plain = world.ecs.spawn_empty().id();
    assert_eq!(
        extract_world_delta(&mut world, &store).render_states.len(),
        2
    );
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for block in orders {
        for release in orders {
            for (on, order) in [(false, block), (true, release)] {
                for (step, gate) in order.into_iter().enumerate() {
                    match gate {
                        0 => world.ecs.get_mut::<LevelActivity>(e).unwrap().0 = on,
                        1 => world.ecs.get_mut::<SourceActivity>(e).unwrap().0 = on,
                        _ => assert!(
                            world
                                .streaming_state_mut()
                                .unwrap()
                                .set_data_layer("night", on)
                        ),
                    }
                    let delta = extract_world_delta(&mut world, &store);
                    assert_eq!(active(&world.ecs, e), on && step == 2);
                    assert!(active(&world.ecs, plain));
                    match (on, step) {
                        (false, 0) => assert!(matches!(delta.render_states.as_slice(), [
                            RenderStateDelta::RemoveLight(a), RenderStateDelta::RemoveEnvironment(b)
                        ] if *a == e && *b == e)),
                        (true, 2) => assert!(matches!(delta.render_states.as_slice(), [
                            RenderStateDelta::UpsertLight(a, _), RenderStateDelta::UpsertEnvironment(b, _)
                        ] if *a == e && *b == e)),
                        _ => assert!(
                            delta.render_states.is_empty(),
                            "unchanged activity {block:?} {release:?} step {step}"
                        ),
                    }
                }
            }
        }
    }
}

#[test]
fn the_initial_view_resolves_inherited_domains_and_layer_alternatives() {
    let mut app = Application::default();
    let mut root = row(1);
    root.put(CellBox {
        mode: CellBoxMode::Manual,
        load_range: Some(100.),
        data_layers: vec!["day".into()],
        ..Default::default()
    });
    let mut child = row(2);
    child.put(Hierarchy {
        parent: Some(1),
        order: 2,
    });
    child.put(DataLayersSpec {
        layers: vec!["night".into()],
    });
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![child, root],
            ..Default::default()
        },
        640,
        480,
    )
    .unwrap();
    let w = app.worlds.get_mut(&WorldId(1)).unwrap();
    let root = w.source_id_to_entity[&1];
    let child = w.source_id_to_entity[&2];
    assert!(active(&w.ecs, root) && active(&w.ecs, child));
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("day", false)
    );
    StreamingActivitySystem(&mut w.ecs);
    assert!(!active(&w.ecs, root) && active(&w.ecs, child));
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", false)
    );
    StreamingActivitySystem(&mut w.ecs);
    assert!(!active(&w.ecs, child));
}

#[test]
fn switching_one_layer_does_not_refresh_all_bindings() {
    let mut world = layered_world();
    let store = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let e = world
        .ecs
        .spawn(DataLayerMembership { layer_ids: vec![7] })
        .id();
    let mesh = uid("layer-mesh");
    store.upsert_mesh(mesh, Arc::new(fallback_cube_mesh()));
    for i in 0..64 {
        let entity = if i == 0 {
            e
        } else {
            world.ecs.spawn_empty().id()
        };
        MeshRenderer::install_geometry(&mut world.ecs, entity, MeshRendererSpec::new(mesh))
            .unwrap();
    }
    let before = mgr.readiness_revision();
    step_lod_residency_and_cut(&mut world, &store, &mut mgr);
    assert_eq!(mgr.entry(mesh, Kind::Mesh).unwrap().ref_count, 64);
    // Initial binding publishes CPU readiness. Consume that asset change
    // before measuring an idle frame and then a layer-only edit.
    let ready = mgr.readiness_revision();
    assert_ne!(before, ready);
    step_lod_residency_and_cut(&mut world, &store, &mut mgr);
    assert_eq!(mgr.readiness_revision(), ready);
    step_lod_residency_and_cut(&mut world, &store, &mut mgr);
    assert_eq!(world.ecs.resource::<BindingStats>().mesh_scanned, 0);
    assert!(active(&world.ecs, e));
    assert!(
        world
            .streaming_state_mut()
            .unwrap()
            .set_data_layer("night", false)
    );
    step_lod_residency_and_cut(&mut world, &store, &mut mgr);
    assert!(!active(&world.ecs, e));
    assert!(!world.ecs.resource::<BindingStats>().full_refresh);
    assert_eq!(world.ecs.resource::<BindingStats>().mesh_scanned, 1);
    assert_eq!(mgr.entry(mesh, Kind::Mesh).unwrap().ref_count, 63);
}

#[test]
fn stationary_layer_switch_mount_and_recycled_slots_are_incremental() {
    let mut w = layered_world();
    let plain = w
        .ecs
        .spawn_batch((0..4096).map(|_| Pose::default()))
        .collect::<Vec<_>>();
    let members = w
        .ecs
        .spawn_batch((0..128).map(|i| DataLayerMembership {
            layer_ids: vec![if i < 4 { 7 } else { 9 }],
        }))
        .collect::<Vec<_>>();
    let layouts = members
        .iter()
        .map(|&e| w.ecs.entity(e).location().archetype_id)
        .collect::<Vec<_>>();
    StreamingActivitySystem(&mut w.ecs);
    assert_eq!(w.ecs.resource::<ActivityStats>().evaluated, 128);
    assert!(
        plain
            .iter()
            .all(|&e| w.ecs.get::<StreamingActivity>(e).is_none() && active(&w.ecs, e))
    );
    let before = *w.ecs.resource::<ActivityStats>();
    StreamingActivitySystem(&mut w.ecs);
    assert_eq!(*w.ecs.resource::<ActivityStats>(), before);
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", false)
    );
    StreamingActivitySystem(&mut w.ecs);
    let switched = *w.ecs.resource::<ActivityStats>();
    assert_eq!(switched.input_ticks, before.input_ticks);
    assert_eq!(switched.layer_visits - before.layer_visits, 4);
    assert_eq!(switched.evaluated - before.evaluated, 4);
    assert_eq!(switched.transitions - before.transitions, 4);
    let mut late = row(11);
    late.put(DataLayersSpec {
        layers: vec!["night".into()],
    });
    let file = CellAsset {
        cell_id: CellId(5),
        name: "late".into(),
        entities: vec![late],
        ..Default::default()
    };
    let e = w
        .mount_cell(&file, &AssetStore::default(), TargetId(1))
        .unwrap()[0];
    assert!(!active(&w.ecs, e));
    let mounted = *w.ecs.resource::<ActivityStats>();
    assert_eq!(mounted.evaluated - switched.evaluated, 1);
    assert_eq!(mounted.input_ticks - switched.input_ticks, 1);
    assert!(
        members
            .iter()
            .zip(layouts)
            .all(|(&e, layout)| w.ecs.entity(e).location().archetype_id == layout)
    );
    w.unmount_cell(CellId(5), None);
    assert!(!active(&w.ecs, e));
    w.ecs
        .get_mut::<DataLayerMembership>(members[0])
        .unwrap()
        .layer_ids = vec![9];
    w.ecs.entity_mut(members[1]).remove::<DataLayerMembership>();
    let old = members[2];
    let slot = w.ecs.despawn_no_free(old).unwrap();
    let new = w.ecs.spawn_at(slot, ()).unwrap().id();
    StreamingActivitySystem(&mut w.ecs);
    let cleaned = *w.ecs.resource::<ActivityStats>();
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", true)
    );
    StreamingActivitySystem(&mut w.ecs);
    assert_eq!(
        w.ecs.resource::<ActivityStats>().layer_visits - cleaned.layer_visits,
        1
    );
    assert!(!active(&w.ecs, members[0]));
    assert!(active(&w.ecs, members[1]));
    assert!(active(&w.ecs, members[3]));
    assert!(!active(&w.ecs, old) && active(&w.ecs, new));
}

#[test]
fn fixed_and_tiered_receivers_release_independently_without_migrating_again() {
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), 640, 480)
        .unwrap();
    let mesh = uid("shared-mesh");
    let chart = uid("shared-chart");
    let mut geometry = fallback_cube_mesh();
    geometry.submeshes[0].default_material = None;
    app.assets.upsert_mesh(mesh, Arc::new(geometry));
    app.lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
        uid: mesh,
        kind: Kind::Mesh,
        version: 1,
        vram_bytes: 64,
    });
    let id = WorldId(1);
    let w = app.worlds.get_mut(&id).unwrap();
    let map = Lightmap {
        texture: chart,
        uv_transform: [1., 1., 0., 0.],
        scale: 1.,
        dual_state: false,
        baked_model: None,
    };
    let fixed = w.ecs.spawn((map, SourceActivity(true))).id();
    let tiered = w.ecs.spawn((map, LevelActivity(true), Lod::default())).id();
    w.ecs.spawn(map);
    for e in [fixed, tiered] {
        MeshRenderer::install_geometry(&mut w.ecs, e, MeshRendererSpec::new(mesh)).unwrap();
    }
    let check = |app: &Application, a: bool, b: bool| {
        let ecs = &app.worlds[&id].ecs;
        let count = u32::from(a) + u32::from(b);
        for (asset, kind) in [(mesh, Kind::Mesh), (chart, Kind::Texture)] {
            assert_eq!(app.lifecycle.entry(asset, kind).unwrap().ref_count, count);
            assert_eq!(demand::in_operation(ecs, asset, kind), count != 0);
        }
        for (e, on) in [(fixed, a), (tiered, b)] {
            assert_eq!(ecs.get::<MeshBinding>(e).unwrap().is_visible(), on);
        }
        let lod = ecs.get::<LodState>(tiered).unwrap();
        assert_eq!(lod.target_lod(), b.then_some(0));
        assert_eq!(lod.active_lod(), b.then_some(0));
    };
    app.simulate(0.).unwrap();
    check(&app, true, true);
    app.simulate(0.).unwrap();
    assert_eq!(
        app.worlds[&id]
            .ecs
            .resource::<BindingStats>()
            .lightmap_visited,
        0
    );
    let layouts = |app: &Application| {
        [fixed, tiered].map(|e| app.worlds[&id].ecs.entity(e).location().archetype_id)
    };
    let initial = layouts(&app);
    for (a, b) in [(false, true), (false, false), (true, false), (true, true)] {
        let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
        ecs.get_mut::<SourceActivity>(fixed).unwrap().0 = a;
        ecs.get_mut::<LevelActivity>(tiered).unwrap().0 = b;
        app.simulate(0.).unwrap();
        check(&app, a, b);
        assert_eq!(
            app.worlds[&id]
                .ecs
                .resource::<BindingStats>()
                .lightmap_visited,
            1
        );
        assert_eq!(layouts(&app), initial);
    }
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    ecs.despawn(fixed);
    ecs.entity_mut(tiered).remove::<Lightmap>();
    app.simulate(0.).unwrap();
    assert_eq!(
        app.lifecycle.entry(chart, Kind::Texture).unwrap().ref_count,
        0
    );
    let w = app.worlds.get_mut(&id).unwrap();
    w.ecs.entity_mut(tiered).insert(map);
    app.simulate(0.).unwrap();
    assert_eq!(
        app.lifecycle.entry(chart, Kind::Texture).unwrap().ref_count,
        1
    );
    app.worlds
        .get_mut(&id)
        .unwrap()
        .despawn_entity_tree(tiered, Some(&mut app.lifecycle));
    app.simulate(0.).unwrap();
    assert_eq!(
        app.lifecycle.entry(chart, Kind::Texture).unwrap().ref_count,
        0
    );
    assert!(!demand::in_operation(
        &app.worlds[&id].ecs,
        chart,
        Kind::Texture
    ));
}

fn animator() -> AnimatorData {
    AnimatorData {
        clip: uid("clip"),
        speed: 1.,
        looping: true,
        playing: true,
    }
}

fn install_clip(store: &AssetStore) {
    store.upsert_animation(
        uid("clip"),
        Arc::new(AnimationClipAsset {
            name: "clip".into(),
            duration: 10.,
            looping: true,
            tracks: vec![TransformTrack {
                target_node: String::new(),
                node_index: None,
                interpolation: Default::default(),
                property: TrackProperty::Scale,
                times: vec![0., 1.],
                values: vec![[1.; 4], [3.; 4]],
            }],
            compressed: None,
        }),
    );
}

#[test]
fn adding_the_first_gate_during_scene_update_samples_only_once() {
    let mut app = Application::default();
    install_clip(&app.assets);
    let mut owner = row(1);
    owner.put(animator());
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![owner],
            ..Default::default()
        },
        640,
        480,
    )
    .unwrap();
    let w = app.worlds.get_mut(&WorldId(1)).unwrap();
    let e = w.source_id_to_entity[&1];
    w.systems
        .add_systems(move |ecs: &mut falx_runtime::ecs::EcsWorld| {
            ecs.entity_mut(e).insert(LevelActivity(true));
        });
    for time in [0.25, 0.5] {
        app.simulate(0.25).unwrap();
        assert_eq!(
            app.worlds[&WorldId(1)]
                .ecs
                .get::<TransformAnimator>(e)
                .unwrap()
                .time,
            time
        );
    }
}

#[test]
fn manual_level_and_pin_hold_the_file_but_do_not_override_disabled_layers() {
    let mut app = Application::default();
    install_clip(&app.assets);
    let mut anchor = row(1);
    anchor.put(Level {
        scene: uid("sub"),
        data_layers: vec!["night".into()],
    });
    anchor.put(LoadModeSpec {
        mode: AssetLoadMode::OnDemand,
    });
    let mut child = row(2);
    child.put(CellBox {
        mode: CellBoxMode::Manual,
        load_range: Some(100.),
        ..Default::default()
    });
    child.put(LightData::default());
    child.put(animator());
    let geometry = fallback_cube_mesh().geometry_info();
    let lod: LodSpec = serde_json::from_value(serde_json::json!({
        "lod_range":300., "levels":[{"threshold":50},{"threshold":150},{"threshold":300}]
    }))
    .unwrap();
    let model = MeshDefinition::from_geometries(
        "sub",
        2,
        uid("model"),
        &[uid("near"), uid("mid"), uid("far")],
        Some(&lod),
        |_| Some(&geometry),
    )
    .unwrap();
    child.put(MeshRendererSpec::new(model.uid));
    app.assets.upsert_scene(
        uid("sub"),
        Arc::new(SceneAsset {
            entities: vec![child],
            models: [(model.uid, model)].into(),
            ..Default::default()
        }),
    );
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![anchor],
            ..Default::default()
        },
        640,
        480,
    )
    .unwrap();
    let id = WorldId(1);
    let anchor = app.worlds[&id].source_id_to_entity[&1];
    app.simulate(0.25).unwrap();
    assert!(app.worlds[&id].resolve_instance_path(&[1, 2]).is_none());
    assert!(app.worlds.get_mut(&id).unwrap().load_level(anchor));
    let delta = app.game(0.25).unwrap().remove(0).0;
    let e = app.worlds[&id].resolve_instance_path(&[1, 2]).unwrap();
    assert!(active(&app.worlds[&id].ecs, e));
    assert!(
        delta
            .render_states
            .iter()
            .any(|d| matches!(d, RenderStateDelta::UpsertLight(x,_) if *x==e))
    );
    let time = |app: &Application| {
        app.worlds[&id]
            .ecs
            .get::<TransformAnimator>(e)
            .unwrap()
            .time
    };
    assert_eq!(time(&app), 0.25);
    let scale = |app: &Application| {
        app.worlds[&id]
            .ecs
            .get::<WorldTransform>(e)
            .unwrap()
            .matrix()
            .x_axis
            .x
    };
    assert_eq!(scale(&app), 1.5);
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.pin_level(anchor));
    assert!(w.unload_level(anchor));
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", false)
    );
    let delta = app.game(0.25).unwrap().remove(0).0;
    let w = &app.worlds[&id];
    let status = w.ecs.get::<LevelStatus>(anchor).unwrap();
    assert!(status.mounted && !status.active && status.loads == 0 && status.pins == 1);
    assert!(!active(&w.ecs, e));
    assert_eq!(w.ecs.get::<LodState>(e).unwrap().target_lod(), None);
    assert_eq!(
        app.lifecycle
            .entry(uid("near"), Kind::Mesh)
            .unwrap()
            .ref_count,
        0
    );
    assert_eq!(time(&app), 0.25);
    assert!(!demand::in_operation(
        &w.ecs,
        uid("clip"),
        Kind::AnimationClip
    ));
    assert!(
        delta
            .render_states
            .iter()
            .any(|d| matches!(d,RenderStateDelta::RemoveLight(x) if *x==e))
    );
    assert!(
        app.worlds
            .get_mut(&id)
            .unwrap()
            .streaming_state_mut()
            .unwrap()
            .set_data_layer("night", true)
    );
    app.simulate(0.25).unwrap();
    assert_eq!(time(&app), 0.5);
    assert_eq!(scale(&app), 2.);
    assert_eq!(
        app.worlds[&id].ecs.get::<LodState>(e).unwrap().target_lod(),
        Some(0)
    );
    assert_eq!(
        app.lifecycle
            .entry(uid("near"), Kind::Mesh)
            .unwrap()
            .ref_count,
        1
    );
    for unselected in ["mid", "far"] {
        assert!(app.lifecycle.entry(uid(unselected), Kind::Mesh).is_none());
    }
    assert!(app.worlds.get_mut(&id).unwrap().unpin_level(anchor));
    app.simulate(0.25).unwrap();
    assert!(app.worlds[&id].resolve_instance_path(&[1, 2]).is_none());
    assert_eq!(
        app.lifecycle
            .entry(uid("sub"), Kind::Scene)
            .unwrap()
            .ref_count,
        0
    );
}

#[test]
fn hidden_play_keeps_hard_refs_and_defers_soft_refs_across_activity_changes() {
    struct Actor;
    impl GameplayHost for Actor {
        fn on_update(
            &mut self,
            ctx: &mut GameplayContext<'_>,
            _: f32,
        ) -> falx_runtime::foundation::Result<()> {
            ctx.world
                .ecs
                .get_mut::<Pose>(ctx.owner.unwrap())
                .unwrap()
                .translation[0] += 1.;
            Ok(())
        }
    }
    let mut app = Application::default();
    install_clip(&app.assets);
    let behavior = uid("actor");
    app.assets.upsert_behavior(
        behavior,
        Arc::new(BehaviorAsset {
            name: "Actor".into(),
            ..Default::default()
        }),
    );
    let mut owner = row(1);
    owner.put(animator());
    owner.put(Behaviors {
        bindings: vec![Binding {
            key: 1,
            behavior,
            enabled: true,
            overrides: Default::default(),
        }],
    });
    let scene = SceneAsset {
        entities: vec![owner],
        ..Default::default()
    };
    app.start_play_session(
        PlayConfig {
            world_id: WORLD_PLAY,
            factory: Some(|_| Some(Box::new(Actor))),
            ..Default::default()
        },
        None,
        &scene,
        640,
        480,
    )
    .unwrap();
    let w = app.worlds.get_mut(&WORLD_PLAY).unwrap();
    let e = w.source_id_to_entity[&1];
    let soft = SoftAssetRef::<()>::new(uid("soft"));
    let hard = uid("hard");
    let ibl = uid("sky");
    w.ecs.entity_mut(e).insert((
        Visibility(false),
        Environment {
            ibl: Some(app.assets.ibl_handle(ibl)),
            ..Default::default()
        },
        SourceActivity(true),
        RequiredAssets(vec![(HardAssetRef::new(hard), Kind::Mesh)]),
    ));
    let mut layout = None;
    for (on, n) in [(true, 1.), (false, 1.), (true, 2.)] {
        app.worlds
            .get_mut(&WORLD_PLAY)
            .unwrap()
            .ecs
            .get_mut::<SourceActivity>(e)
            .unwrap()
            .0 = on;
        app.simulate(0.25).unwrap();
        let w = &app.worlds[&WORLD_PLAY];
        let current = w.ecs.entity(e).location().archetype_id;
        assert_eq!(current, *layout.get_or_insert(current));
        assert_eq!(w.ecs.get::<Pose>(e).unwrap().translation[0], n);
        assert_eq!(w.ecs.get::<TransformAnimator>(e).unwrap().time, n * 0.25);
        assert_eq!(app.lifecycle.entry(hard, Kind::Mesh).unwrap().ref_count, 1);
        assert!(soft.status(&app.lifecycle, Kind::Mesh).is_none());
        for (asset, kind) in [
            (behavior, Kind::Behavior),
            (uid("clip"), Kind::AnimationClip),
            (ibl, Kind::Ibl),
        ] {
            assert_eq!(demand::in_operation(&w.ecs, asset, kind), on);
            assert_eq!(
                app.lifecycle.entry(asset, kind).unwrap().ref_count,
                u32::from(on)
            );
        }
    }
    app.worlds.get_mut(&WORLD_PLAY).unwrap().ecs.despawn(e);
    app.simulate(0.25).unwrap();
    assert_eq!(app.lifecycle.entry(hard, Kind::Mesh).unwrap().ref_count, 0);
}

#[test]
fn a_gate_edited_after_play_removes_its_page_before_layout_and_demand() {
    use falx_runtime::{ecs::Query, ui::UiIdIndex};
    let mut app = Application::default();
    let page = uid("hud");
    app.assets.upsert_ui_layout(
        page,
        Arc::new(UiLayoutAsset {
            name: "hud".into(),
            default_font: None,
            nodes: UiLayoutAsset::records(vec![UiNodeDef {
                id: "score".into(),
                background: Some([1.; 4]),
                ..Default::default()
            }]),
        }),
    );
    let mut owner = row(1);
    owner.put(UiDocument { asset: page });
    app.start_play_session(
        PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        },
        None,
        &SceneAsset {
            entities: vec![owner],
            ..Default::default()
        },
        640,
        480,
    )
    .unwrap();
    let w = app.worlds.get_mut(&WORLD_PLAY).unwrap();
    let e = w.source_id_to_entity[&1];
    w.ecs.entity_mut(e).insert(SourceActivity(false));
    w.systems
        .add_systems(|mut gates: Query<&mut SourceActivity>| {
            for mut gate in &mut gates {
                gate.0 = !gate.0;
            }
        });
    for on in [true, false, true] {
        app.game(0.).unwrap();
        let ecs = &app.worlds[&WORLD_PLAY].ecs;
        assert_eq!(active(ecs, e), on);
        assert_eq!(ecs.resource::<UiIdIndex>().get("score").is_some(), on);
        assert_eq!(
            app.lifecycle.entry(page, Kind::UiLayout).unwrap().ref_count,
            u32::from(on)
        );
    }
}
