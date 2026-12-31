use super::*;
use crate::{
    fileloader::{
        cooked::CookedAsset, streamer::AsyncAssetStreamer, uid::builtin_uids, world_format::CellId,
    },
    residency::{AssetLifecycleManager, AssetResidencyState},
    scene::AssetStore,
    volume::{FieldDefinition, FieldSource, ProfileField, ProfileGroup, Slot},
};
use std::sync::Arc;

#[test]
fn volume_builtin_groups_resolve_with_or_without_authored_profiles() {
    use crate::{
        binding::NativeProfile,
        environment::render_params::{GlobalRenderSlots, PostProcessSlots},
        scene::components::LightProfile,
    };
    let registry = VolumeRegistry::builtins();
    let street = VolumeSource::Profile(Profile {
        uid: id(2),
        version: 1,
        groups: vec![LightProfile::default().group("Street")],
    });
    let archive = serde_json::to_vec(&registry).unwrap();
    let reopened: VolumeRegistry = serde_json::from_slice(&archive).unwrap();
    for profiles in [&[][..], &[street][..]] {
        let table = reopened.compile(profiles).unwrap();
        PostProcessSlots::new(&table).unwrap();
        GlobalRenderSlots::new(&table).unwrap();
        let light = table.slot::<f32>("Light", "intensity").unwrap();
        if !profiles.is_empty() {
            let other = table.slot::<f32>("Street", "intensity").unwrap();
            assert_ne!(light, other);
        }
    }
}

#[test]
fn volume_post_colors_bind_to_light_without_relaxing_semantic_checks() {
    use crate::{environment::render_params::PostProcessSlots, volume::Operation};

    let table = VolumeRegistry::builtins().compile([]).unwrap();
    let post = PostProcessSlots::new(&table).unwrap();
    let target = crate::scene::components::registry()
        .target("falx.light", "color")
        .unwrap();
    for slot in [post.fog.fog_color, post.fog.exterior_color, post.lens.flare_tint] {
        target
            .check(table.field(slot).unwrap(), Operation::Override)
            .unwrap();
    }
    let mut unrelated = table.field(post.fog.fog_color).unwrap().clone();
    unrelated.semantic = "direction".into();
    assert!(target.check(&unrelated, Operation::Override).is_err());
}

fn id(n: u64) -> AssetUid {
    AssetUid::generate(81, n)
}
fn definition(version: u32, resource: AssetUid) -> VolumeAsset {
    VolumeAsset {
        source: VolumeSource::Definition(Definition::new(
            TypeKey::Dynamic(id(1)),
            version,
            vec![
                FieldDefinition::new("brightness", Value::Float(0.)),
                FieldDefinition::new("mesh", Value::Resource(resource)),
            ],
        )),
        dependencies: BTreeMap::from([(resource, ResourceKind::Mesh)]),
    }
}
fn profile(uid: AssetUid, version: u32, ty: u32) -> VolumeAsset {
    VolumeAsset {
        source: VolumeSource::Profile(Profile {
            uid,
            version,
            groups: vec![ProfileGroup {
                id: "sun".into(),
                type_key: TypeKey::Dynamic(id(1)),
                version: ty,
                fields: vec![ProfileField {
                    key: "brightness".into(),
                    enabled: true,
                    source: FieldSource::Constant(Value::Float(2.)),
                }],
            }],
        }),
        dependencies: BTreeMap::from([(id(1), ResourceKind::VolumeType)]),
    }
}

fn install(store: &AssetStore, mgr: &mut AssetLifecycleManager, asset: VolumeAsset) {
    let uid = asset.source.uid().unwrap();
    let cooked = CookedAsset::Volume(asset);
    let kind = cooked.kind();
    store.upsert_cooked_owned(uid, cooked);
    mgr.on_cpu_ready(
        uid,
        kind,
        store.resident_version(kind, uid).unwrap(),
        store.cpu_bytes_of(kind, uid),
    );
}
fn programs(table: &CompiledTable) -> Result<Slot<f32>> {
    table.slot("sun", "brightness")
}

#[test]
fn volume_tables_share_exact_revisions_and_reject_failed_or_late_replacements() {
    let assets = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let cache = VolumeCache::new(assets.clone(), VolumeRegistry::default());
    let mut a = VolumeLoader::new(cache.clone());
    let mut b = VolumeLoader::new(cache);
    let cube = builtin_uids::cube_mesh();
    let plane = builtin_uids::plane_mesh();
    install(&assets, &mut mgr, definition(1, cube));
    install(&assets, &mut mgr, profile(id(2), 1, 1));
    for world in [&mut a, &mut b] {
        world.prefetch(VolumeOwner::Root, id(2), &mut mgr).unwrap();
        let batch = world.prepare(&mut mgr, programs).unwrap().unwrap();
        assert!(world.commit(batch, &mut mgr, |_| {}));
    }
    assert!(Arc::ptr_eq(
        &a.active().unwrap().table,
        &b.active().unwrap().table
    ));
    let old = a.active().unwrap().programs;
    assert!(
        a.prepare(&mut mgr, |_| panic!("static frame rebuilt"))
            .unwrap()
            .is_none()
    );

    // A definition can arrive before the profile that pins the new layout.
    a.invalidate();
    let bindings = a.prepare(&mut mgr, programs).unwrap().unwrap();
    install(&assets, &mut mgr, definition(2, plane));
    assert!(!a.commit(bindings, &mut mgr, |_| panic!("stale bindings")));
    let error = a.prepare(&mut mgr, programs).unwrap_err().0;
    assert!(
        error.contains(&id(2).to_string()) && error.contains("sun") && error.contains("found 2"),
        "{error}"
    );
    assert_eq!(a.active().unwrap().programs, old);
    assert_eq!(mgr.entry(cube, ResourceKind::Mesh).unwrap().ref_count, 2);
    install(&assets, &mut mgr, profile(id(2), 2, 2));
    let late = a.prepare(&mut mgr, programs).unwrap().unwrap();
    install(&assets, &mut mgr, profile(id(2), 3, 2));
    assert!(!a.commit(late, &mut mgr, |_| panic!("late callback")));
    assert!(
        a.prepare(&mut mgr, |_| Err(Error("bad program".into())))
            .is_err()
    );
    assert_eq!(a.active().unwrap().programs, old);
    a.invalidate();
    let batch = a.prepare(&mut mgr, programs).unwrap().unwrap();
    assert!(!a.commit(late, &mut mgr, |_| panic!()));
    let mut invalidated = 0;
    assert!(a.commit(batch, &mut mgr, |next| {
        invalidated += 1;
        assert_eq!(next.table.profile_version(id(2)), Some(3));
        assert_eq!(next.table.generation(), next.programs.generation());
        assert!(next.table.field(old).is_err());
        assert!(next.resource_ready(plane));
        assert!(!next.resource_ready(cube));
        assert_eq!(next.version(id(2), ResourceKind::VolumeProfile), Some(3));
    }));
    assert_eq!(invalidated, 1);
    assert_eq!(mgr.entry(cube, ResourceKind::Mesh).unwrap().ref_count, 1);
    assert_eq!(b.active().unwrap().table.profile_version(id(2)), Some(1));
    let pending = b.prepare(&mut mgr, programs).unwrap().unwrap();
    b.unload(&VolumeOwner::Root, &mut mgr);
    assert!(!b.commit(pending, &mut mgr, |_| panic!()));
    install(&assets, &mut mgr, profile(id(2), 2, 2));
    assert!(
        a.prepare(&mut mgr, programs)
            .unwrap_err()
            .0
            .contains("stale volume")
    );
    assert_eq!(a.active().unwrap().table.profile_version(id(2)), Some(3));
    a.clear(&mut mgr);
    b.clear(&mut mgr);
    assert!(mgr.entries().all(|e| e.ref_count == 0));
}

#[test]
fn volume_same_version_distinct_uids_and_reused_cell_have_distinct_receipts() {
    let assets = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let mut world = VolumeLoader::new(VolumeCache::new(assets.clone(), VolumeRegistry::default()));
    let owner = VolumeOwner::Cell {
        instance: 1,
        cell: CellId(9),
    };
    install(&assets, &mut mgr, definition(1, builtin_uids::cube_mesh()));
    for uid in [id(2), id(3)] {
        install(&assets, &mut mgr, profile(uid, 1, 1));
    }
    let old = world.prefetch(owner.clone(), id(2), &mut mgr).unwrap();
    let stale = world.prepare(&mut mgr, programs).unwrap().unwrap();
    world.unload(&owner, &mut mgr);
    let new = world.prefetch(owner.clone(), id(3), &mut mgr).unwrap();
    assert_ne!(old, new);
    let batch = world.prepare(&mut mgr, programs).unwrap().unwrap();
    assert!(!world.release(old, &mut mgr));
    assert!(!world.commit(stale, &mut mgr, |_| panic!()));
    assert!(world.commit(batch, &mut mgr, |_| {}));
    let table = world.active().unwrap().table.clone();
    assert_eq!(table.profile_version(id(2)), None);
    assert_eq!(table.profile_version(id(3)), Some(1));
    world.unload(&owner, &mut mgr);
    world.prefetch(owner, id(2), &mut mgr).unwrap();
    let batch = world.prepare(&mut mgr, programs).unwrap().unwrap();
    assert!(world.commit(batch, &mut mgr, |_| {}));
    assert_eq!(
        world.active().unwrap().table.layout_generation(),
        table.layout_generation()
    );
    assert_ne!(
        world.active().unwrap().table.data_revision(),
        table.data_revision()
    );
    assert_eq!(world.active().unwrap().table.profile_version(id(3)), None);
    world.clear(&mut mgr);
}

#[test]
fn volume_wire_validates_identity_and_streams_typed_edges() {
    let data = CookedAsset::Volume(profile(id(2), 1, 1));
    let bytes = data.encode().unwrap();
    assert!(CookedAsset::decode(ResourceKind::VolumeType, &bytes).is_err());
    assert!(
        CookedAsset::decode_auto(&bytes)
            .unwrap()
            .check_uid(id(3))
            .is_err()
    );
    assert!(CookedAsset::decode_auto(&bytes[..bytes.len() - 1]).is_err());
    let mut stream = AsyncAssetStreamer::default();
    stream.enqueue(id(2), Some(ResourceKind::VolumeProfile));
    let (gen1, ticket, uid) = stream.next_batch_with_tickets()[0];
    stream.cancel(uid);
    stream.enqueue(uid, Some(ResourceKind::VolumeProfile));
    let (gen2, next, _) = stream.next_batch_with_tickets()[0];
    assert!(!stream.complete_ticket(gen1, ticket, uid, &data));
    assert!(stream.complete_ticket(gen2, next, uid, &data));
    assert_eq!(stream.next_batch()[0].1, id(1));
}

#[test]
fn volume_weather_retry_and_optional_cells_use_independent_leases() {
    let assets = AssetStore::default();
    let cache = VolumeCache::new(assets.clone(), VolumeRegistry::default());
    let mut world = VolumeLoader::new(cache);
    let mut mgr = AssetLifecycleManager::default();
    let base = world.prefetch(VolumeOwner::Root, id(2), &mut mgr).unwrap();
    let local = VolumeOwner::Cell {
        instance: 41,
        cell: CellId(3),
    };
    let cell = world.prefetch(local.clone(), id(3), &mut mgr).unwrap();
    assert!(!world.required_ready());
    install(&assets, &mut mgr, profile(id(2), 1, 1));
    world.prepare(&mut mgr, programs).unwrap();
    assert_eq!(
        mgr.entry(id(1), ResourceKind::VolumeType)
            .unwrap()
            .ref_count,
        1
    );
    assert!(!world.required_ready());
    install(&assets, &mut mgr, definition(1, builtin_uids::cube_mesh()));
    let batch = world.prepare(&mut mgr, programs).unwrap().unwrap();
    assert!(!world.required_ready());
    assert!(world.commit(batch, &mut mgr, |_| {}));
    assert!(world.required_ready());
    assert_eq!(world.status(base), Some(&VolumeStatus::Ready));
    assert_eq!(world.status(cell), Some(&VolumeStatus::Pending));
    let active = world.active().unwrap();
    assert_eq!(active.table.profile_version(id(3)), None);
    let sources =
        [("root", id(2)), ("local", id(3))].map(|(key, uid)| crate::volume::WeightedSource {
            key,
            weight: 1.,
            default: Some(uid),
            variants: &[],
        });
    let sun = crate::environment::WeatherWeights::new("sun", [("sun", 1.)]).unwrap();
    let result = crate::volume::Evaluator::new(&active.table, &mut Default::default(), 12., &sun)
        .unwrap()
        .with_resources(active.revision.get(), &|id| active.resource_ready(id))
        .evaluate(&active.table.baseline("sun").unwrap(), &sources)
        .unwrap();
    assert_eq!(result.read(active.programs), Some(2.));
    let rain = world
        .prefetch(VolumeOwner::Weather("rain".into()), id(3), &mut mgr)
        .unwrap();
    let kind = ResourceKind::VolumeProfile;
    mgr.on_failed(id(3), kind, "offline".into(), false);
    assert!(world.prepare(&mut mgr, programs).unwrap().is_none());
    assert!(
        matches!(world.status(rain), Some(VolumeStatus::Failed(msg)) if msg.contains("offline"))
    );
    assert!(!world.required_ready());
    assert!(world.retry(rain, &mut mgr));
    assert!(matches!(
        mgr.entry(id(3), kind).unwrap().state,
        AssetResidencyState::Queued { .. }
    ));
    install(&assets, &mut mgr, profile(id(3), 1, 1));
    let batch = world.prepare(&mut mgr, programs).unwrap().unwrap();
    assert!(world.commit(batch, &mut mgr, |_| {}));
    assert!(world.required_ready());
    assert!(
        world
            .active()
            .unwrap()
            .resource_ready(builtin_uids::cube_mesh())
    );
    assert_eq!(mgr.entry(id(3), kind).unwrap().ref_count, 2);
    world.unload(&local, &mut mgr);
    assert_eq!(world.status(cell), None);
    assert_eq!(mgr.entry(id(3), kind).unwrap().ref_count, 1);
    assert!(!world.retry(cell, &mut mgr));
    world.clear(&mut mgr);
    assert!(
        mgr.entries()
            .all(|e| e.ref_count == 0 && e.required_refs == 0 && e.gpu_refs == 0)
    );
}

#[test]
fn volume_root_waits_for_current_gpu_receipt_and_releases_the_closure() {
    use crate::residency::GpuResidencyEvent;
    let assets = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let mut world = VolumeLoader::new(VolumeCache::new(assets.clone(), VolumeRegistry::default()));
    install(&assets, &mut mgr, profile(id(2), 1, 1));
    let mesh = id(8);
    let kind = ResourceKind::Mesh;
    install(&assets, &mut mgr, definition(1, mesh));
    let data = assets.get_mesh_by_uid(builtin_uids::cube_mesh()).unwrap().1;
    assets.upsert_mesh(mesh, data.clone());
    assets.upsert_mesh(mesh, data);
    let ticket = world.prefetch(VolumeOwner::Root, id(2), &mut mgr).unwrap();
    assert!(world.prepare(&mut mgr, programs).unwrap().is_none());
    let entry = mgr.entry(mesh, kind).unwrap();
    assert_eq!((entry.gpu_refs, entry.required_refs), (1, 1));
    assert!(matches!(
        entry.state,
        AssetResidencyState::CpuReady { version: 2 }
    ));
    let ready = |version| GpuResidencyEvent::Ready {
        uid: mesh,
        kind,
        version,
        vram_bytes: 100,
    };
    mgr.on_gpu_event(ready(1));
    assert!(world.prepare(&mut mgr, programs).unwrap().is_none());
    assert!(!world.required_ready());
    mgr.on_gpu_event(ready(2));
    let batch = world.prepare(&mut mgr, programs).unwrap().unwrap();
    assert!(world.commit(batch, &mut mgr, |_| {}));
    assert!(world.required_ready());
    assert_eq!(world.active().unwrap().version(mesh, kind), Some(2));
    world.release(ticket, &mut mgr);
    assert!(mgr.entries().all(|e| e.ref_count == 0 && e.gpu_refs == 0));
}
