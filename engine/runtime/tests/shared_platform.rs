//! Checks that a caller with no direct Bevy dependency can use the extracted code.
mod other_system {
    use falx_runtime::foundation::{
        collections::{HashMap, TypeIdHashMap},
        ptr::Ptr,
        tasks::TaskPool,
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
        let pool = TaskPool::new();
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
    fn ecs_uses_the_same_foundation_types() {
        let id = 17_u32;
        let ptr: falx_runtime::ecs::bevy_ecs::ptr::Ptr<'_> = Ptr::from(&id);
        assert_eq!(ptr.as_ptr(), std::ptr::from_ref(&id).cast::<u8>());
        let mut index: falx_runtime::ecs::bevy_ecs::utils::TypeIdHashMap<u32> =
            TypeIdHashMap::default();
        index.insert(std::any::TypeId::of::<Weight>(), 42);
        assert_eq!(index.len(), 1);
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
