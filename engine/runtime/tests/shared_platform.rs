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

mod utilities {
    use falx_runtime::foundation::utils::{
        DebugName, OnDrop, define_atomic_id, memory_size::MemorySize,
    };
    use std::{borrow::Cow, cell::Cell, num::NonZeroU32};

    define_atomic_id!(MeshId);
    define_atomic_id!(ImageId);

    #[test]
    fn ids_are_nonzero_and_count_per_type() {
        let first = NonZeroU32::from(MeshId::new());
        assert_eq!(first, NonZeroU32::from(ImageId::new()));
        assert_ne!(MeshId::from(first), MeshId::new());
    }

    #[test]
    fn memory_display_uses_binary_units() {
        for (bytes, label) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.00 KiB"),
            (1536, "1.50 KiB"),
            (1 << 20, "1.00 MiB"),
            (1 << 30, "1.00 GiB"),
            (1 << 40, "1.00 TiB"),
        ] {
            assert_eq!(MemorySize(bytes).to_string(), label);
        }
    }

    #[test]
    fn debug_names_follow_the_monitor_feature() {
        const NAME: DebugName = DebugName::borrowed("mesh");
        let name = DebugName::owned("mesh".into());
        assert_eq!(NAME, name);
        let mut built = false;
        let formatted = DebugName::from_fn(|| {
            built = true;
            "mesh".into()
        });
        assert_eq!(built, cfg!(feature = "ecs-monitor"));
        assert_eq!(formatted, NAME);
        assert_eq!(
            DebugName::type_name_of_val(&42_u32),
            DebugName::type_name::<u32>()
        );
        let text: Cow<'static, str> = name.into();
        #[cfg(feature = "ecs-monitor")]
        {
            assert_eq!(NAME.as_string(), "mesh");
            assert!(matches!(text, Cow::Owned(_)));
        }
        #[cfg(not(feature = "ecs-monitor"))]
        {
            assert_eq!(size_of::<DebugName>(), 0);
            assert!(text.contains("ecs-monitor"));
        }
    }

    #[test]
    fn cleanup_runs_once_unless_forgotten() {
        let count = Cell::new(0);
        let cleanup = || count.set(count.get() + 1);
        drop(OnDrop::new(cleanup));
        std::mem::forget(OnDrop::new(cleanup));
        assert_eq!(count.get(), 1);
        #[cfg(panic = "unwind")]
        {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = OnDrop::new(cleanup);
                panic!("drop during unwind");
            }));
            assert!(result.is_err());
            assert_eq!(count.get(), 2);
        }
    }
}

mod hashing {
    use falx_runtime::foundation::hash::{Hashed, NoOpHash, PassHash, fixed_hash_one};
    use std::hash::{BuildHasher, Hasher};

    #[test]
    fn prehashed_keys_refresh_after_mutation() {
        let mut key = Hashed::<String>::new("mesh".into());
        let original = key.clone();
        key.mutate(|s| s.push_str(".bin"));
        assert_eq!(original.hash(), fixed_hash_one("mesh"));
        assert_eq!(key.hash(), fixed_hash_one("mesh.bin"));
        assert_eq!(PassHash.hash_one(&key), key.hash());
    }

    #[test]
    fn type_id_hasher_accepts_bytes_and_prehashed_words() {
        let mut state = NoOpHash.build_hasher();
        state.write_u64(1 << 56);
        state.write(&[1, 2]);
        assert_eq!(state.finish(), 0x0202);
        state.write_u64(u64::MAX);
        assert_eq!(state.finish(), u64::MAX);
    }

    #[test]
    #[should_panic(expected = "can only hash u64")]
    fn prehashed_keys_reject_raw_bytes() {
        PassHash.build_hasher().write(b"mesh");
    }
}

mod collections_only {
    use falx_runtime::foundation::collections::{
        AlignedVec, BloomFilter, HashMap, HashSet, HashTable, PreHashMap, TypeIdIndexMap,
    };
    use falx_runtime::foundation::hash::{FixedHasher, Hashed, fixed_hash_one};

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
        let key = Hashed::new("mesh");
        pre.entry_ref(&key).or_insert(4);
        assert_eq!(*pre.entry_ref(&key).or_insert(5), 4);
        let mut types = TypeIdIndexMap::default();
        types.insert(std::any::TypeId::of::<u32>(), 42);
        assert_eq!(types.get_index(0).unwrap().1, &42);
    }

    #[test]
    fn fixed_maps_keep_borrowed_lookup_and_owned_iteration() {
        let mut map = HashMap::<String, u32>::with_capacity(2);
        let _: &FixedHasher = map.hasher();
        map.entry_ref("mesh").or_insert(2);
        map.insert("sky".into(), 5);
        for (_, value) in &mut map {
            *value *= 2;
        }
        assert_eq!(map["mesh"], 4);
        assert_eq!(map.raw_entry().from_key("sky").unwrap().1, &10);
        assert_eq!(map.clone().into_values().sum::<u32>(), 14);
        let mut keys: HashSet<_> = map.into_keys().collect();
        keys -= &HashSet::from(["sky".to_owned()]);
        assert_eq!(keys, HashSet::from(["mesh".to_owned()]));
    }

    #[test]
    fn bloom_check_insert_hashes_once_and_preserves_membership() {
        use std::{
            cell::Cell,
            hash::{Hash, Hasher},
        };
        struct Key(Cell<u32>);
        impl Hash for Key {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.0.set(self.0.get() + 1);
                state.write_u32(42);
            }
        }
        let key = Key(Cell::new(0));
        let mut filter = BloomFilter::<8, 2>::new();
        assert!(!filter.check_insert(&key));
        assert_eq!(key.0.get(), 1);
        assert!(filter.check_insert(&key));
        assert_eq!(key.0.get(), 2);
    }

    #[test]
    fn bloom_collisions_can_report_a_match_for_a_new_key() {
        let mut filter = BloomFilter::<1, 3>::new();
        let mut collisions = 0;
        for id in 0..65 {
            let before = filter.contains(&id);
            assert_eq!(filter.check_insert(&id), before);
            collisions += usize::from(before);
        }
        assert!(collisions > 0);
        assert!((0..65).all(|id| filter.contains(&id)));
    }

    #[test]
    #[should_panic(expected = "at least one probe")]
    fn bloom_rejects_zero_probes() {
        let _ = BloomFilter::<1, 0>::new();
    }

    #[test]
    fn aligned_bytes_survive_growth_and_reallocation() {
        for align in [1, 8, 64, 256, 4096] {
            let mut bytes = AlignedVec::new(align);
            assert_eq!(bytes.as_ptr() as usize % align, 0);
            bytes.reserve_exact(4);
            assert_eq!(bytes.capacity(), 4);
            bytes.extend_from_slice(&[1, 2, 3, 4]);
            bytes.resize(8192, 0);
            assert_eq!(bytes.as_ptr() as usize % align, 0);
            assert_eq!(bytes[8191], 0);
            bytes.resize(4, 0);
            bytes.shrink_to_fit();
            assert_eq!(bytes.as_ptr() as usize % align, 0);
            let copy = bytes.clone();
            bytes.clear();
            bytes.shrink_to_fit();
            assert_eq!(bytes.capacity(), 0);
            assert_eq!(copy.alignment(), align);
            assert_eq!(copy.as_slice(), &[1, 2, 3, 4]);
            bytes.push(7);
            assert_eq!(bytes.as_ptr() as usize % align, 0);
            assert_eq!(bytes.pop(), Some(7));
        }
    }

    #[test]
    #[should_panic]
    fn aligned_bytes_reject_non_power_of_two_alignment() {
        let _ = AlignedVec::new(3);
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
mod parallel_ecs {
    use falx_runtime::ecs::bevy_ecs::system::ParallelCommands;
    use falx_runtime::ecs::{Component, EcsWorld, Query, Schedule};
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

        Schedule::default()
            .add_systems(|scores: Query<&Score>, commands: ParallelCommands| {
                scores.par_iter().for_each(|s| {
                    commands.command_scope(|mut cmd| {
                        cmd.spawn(Score(s.0));
                    });
                });
            })
            .run(&mut world);
        assert_eq!(world.query::<&Score>().iter(&world).count(), 2048);
    }
}
