//! Checks that a caller with no direct Bevy dependency can use the extracted code.
mod other_system {
    use falx_runtime::foundation::{
        collections::{HashMap, TypeIdHashMap},
        ptr::Ptr,
        tasks::TaskPoolBuilder,
    };
    use falx_runtime::platform::{sync::Arc, time::Instant};
    use std::any::TypeId;

    #[test]
    fn uses_shared_services_without_ecs_imports() {
        let before = Instant::now();
        let mut map = HashMap::<&str, u32>::default();
        map.insert("vertices", 42);
        let map = Arc::new(map);
        let data = map.clone();
        let pool = TaskPoolBuilder::new().num_threads(2).build();
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(pool.thread_num(), 2);
        #[cfg(target_arch = "wasm32")]
        assert_eq!(pool.thread_num(), 1);
        let done = pool.scope(|s| {
            s.spawn(async move { data["vertices"] + 1 });
        });
        assert_eq!(done, [43]);
        let mut by_type = TypeIdHashMap::default();
        by_type.insert(TypeId::of::<u32>(), done[0]);
        assert_eq!(by_type[&TypeId::of::<u32>()], 43);
        let n = &map["vertices"];
        assert_eq!(Ptr::from(n).as_ptr(), std::ptr::from_ref(n).cast::<u8>());
        assert!(Instant::now() >= before);
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native_tasks {
    use falx_runtime::foundation::tasks::TaskPoolBuilder;
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    fn queued_work_can_finish_while_another_task_is_blocked() {
        let pool = TaskPoolBuilder::new().num_threads(2).build();
        assert_eq!(pool.thread_num(), 2);
        let (tx, rx) = mpsc::channel();
        let (release, wait) = mpsc::channel::<()>();
        let first = tx.clone();
        pool.spawn(async move {
            first.send(thread::current().id()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        })
        .detach();
        let a = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        pool.spawn(async move { tx.send(thread::current().id()).unwrap() })
            .detach();
        let b = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        release.send(()).unwrap();
        assert_ne!(a, b);
        assert_ne!(thread::current().id(), a);
        assert_ne!(thread::current().id(), b);
    }
}

mod ecs_consumer {
    use falx_runtime::ecs::{Changed, Component, EcsWorld, Entity};
    use falx_runtime::foundation::{collections::TypeIdHashMap, ptr::Ptr};

    #[derive(Component)]
    struct Weight {
        value: u32,
    }

    #[derive(Component)]
    #[component(storage = "SparseSet")]
    struct Highlight;

    #[derive(falx_runtime::ecs::Bundle)]
    struct SampleBundle {
        weight: Weight,
        highlight: Highlight,
    }

    #[test]
    fn external_bundle_keeps_one_entity_and_two_components() {
        let mut world = EcsWorld::new();
        let id = world
            .spawn(SampleBundle {
                weight: Weight { value: 5 },
                highlight: Highlight,
            })
            .id();
        assert_eq!(world.get::<Weight>(id).unwrap().value, 5);
        assert!(world.get::<Highlight>(id).is_some());
    }

    #[test]
    fn derive_and_detect_real_changes_through_the_runtime() {
        let mut world = EcsWorld::new();
        let id = world.spawn(Weight { value: 1 }).id();
        let mut changed = world.query_filtered::<Entity, Changed<Weight>>();
        world.clear_trackers();
        assert_eq!(changed.iter(&world).count(), 0);
        world.entity_mut(id).insert(Highlight);
        assert!(world.get::<Highlight>(id).is_some());
        world.get_mut::<Weight>(id).unwrap().value = 2;
        assert_eq!(changed.iter(&world).collect::<Vec<_>>(), vec![id]);
        assert_eq!(world.get::<Weight>(id).unwrap().value, 2);
        world.clear_trackers();
        world.entity_mut(id).remove::<Highlight>();
        assert_eq!(changed.iter(&world).count(), 0);
        assert!(world.get::<Highlight>(id).is_none());
    }

    #[test]
    fn lookup_by_component_id_returns_a_foundation_pointer() {
        let mut world = EcsWorld::new();
        let entity = world.spawn(Weight { value: 17 }).id();
        let mut index = TypeIdHashMap::default();
        let key = std::any::TypeId::of::<Weight>();
        index.insert(key, world.component_id::<Weight>().unwrap());

        let ptr: Ptr<'_> = world.get_by_id(entity, index[&key]).unwrap();
        let weight = world.get::<Weight>(entity).unwrap();
        assert_eq!(ptr.as_ptr(), std::ptr::from_ref(weight).cast::<u8>());
    }

    #[test]
    fn exported_macros_resolve_in_project_code() {
        use falx_runtime::ecs::BevyChildren;
        use falx_runtime::ecs::bevy_ecs::{bevy_error, children};
        use falx_runtime::foundation::utils::once;

        let mut world = EcsWorld::new();
        let parent = world.spawn(children![Weight { value: 3 }, Highlight]).id();
        let children = world.get::<BevyChildren>(parent).unwrap();
        assert_eq!(world.get::<Weight>(children[0]).unwrap().value, 3);
        assert!(world.get::<Highlight>(children[1]).is_some());
        let mut calls = 0;
        for _ in 0..2 {
            once!(calls += 1);
        }
        assert_eq!(calls, 1);
        let error = bevy_error!("children: {}", children.len());
        assert!(error.to_string().contains("children: 2"));
    }
}

mod collections_only {
    use falx_runtime::foundation::collections::{
        AlignedVec, BloomFilter, HashMap, HashSet, HashTable, PreHashMap, TypeIdIndexMap,
    };
    use falx_runtime::foundation::hash::{Hashed, fixed_hash_one};

    #[test]
    fn collections_work_without_importing_ecs_or_platform() {
        let mut lookup = HashMap::<u32, ()>::default();
        lookup.insert(7, ());
        let keys = HashSet::from(lookup);
        assert!(keys.contains(&7));
        let mut table = HashTable::new();
        let hash = fixed_hash_one(7_u32);
        table.insert_unique(hash, 7_u32, |key| fixed_hash_one(*key));
        assert_eq!(table.find(hash, |v| *v == 7), Some(&7));
        let mut filter = BloomFilter::<1>::new();
        assert!(!filter.contains(&7_u32));
        filter.insert(&7_u32);
        assert!(filter.contains(&7_u32));
        let mut pre = PreHashMap::default();
        pre.insert(Hashed::new("mesh"), 4);
        assert_eq!(pre.get(&Hashed::new("mesh")), Some(&4));
        let mut types = TypeIdIndexMap::default();
        types.insert(std::any::TypeId::of::<u32>(), 42);
        assert_eq!(types.get_index(0).unwrap().1, &42);
    }

    #[test]
    fn aligned_bytes_survive_growth() {
        let mut bytes = AlignedVec::new(64);
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        bytes.resize(8192, 0);
        assert_eq!((bytes.as_ptr() as usize) % 64, 0);
        assert_eq!(&bytes.as_slice()[..4], &[1, 2, 3, 4]);
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
mod parallel_ecs {
    use falx_runtime::ecs::{Component, EcsWorld, Schedule};
    use falx_runtime::foundation::tasks::{ComputeTaskPool, TaskPoolBuilder};
    use std::sync::{Arc, Condvar, Mutex};
    use std::{thread, time::Duration};

    #[derive(Component)]
    struct Score(u32);

    #[test]
    fn query_before_first_schedule_and_independent_systems_share_compute_workers() {
        let pool = ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
        let mut world = EcsWorld::new();
        world.spawn_batch((0..1024).map(Score));
        world
            .query::<&mut Score>()
            .par_iter_mut(&mut world)
            .for_each(|mut s| s.0 += 1);
        assert_eq!(
            world
                .query::<&Score>()
                .iter(&world)
                .map(|s| s.0)
                .sum::<u32>(),
            1024 * 1025 / 2
        );
        assert!(std::ptr::eq(pool, ComputeTaskPool::get()));

        // A single-threaded executor times out instead of hanging the test.
        let pair = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let record = || {
            let pair = pair.clone();
            move || {
                let (threads, signal) = &*pair;
                let mut seen = threads.lock().unwrap();
                seen.push(thread::current().id());
                signal.notify_all();
                let (seen, _) = signal
                    .wait_timeout_while(seen, Duration::from_secs(3), |v| v.len() < 2)
                    .unwrap();
                assert_eq!(seen.len(), 2);
                assert_ne!(seen[0], seen[1]);
            }
        };
        Schedule::default()
            .add_systems((record(), record()))
            .run(&mut world);
    }
}
