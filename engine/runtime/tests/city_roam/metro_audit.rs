//! Untimed oracle for the committed ECS or RenderScene cut. No streaming intent, group
//! latch or aggregate primitive count can substitute for per-location coverage.
use super::*;
use falx_runtime::ecs::Entity;
use std::collections::{BTreeMap, HashMap};

#[derive(Default)]
struct Block {
    proxy: bool,
    slots: [u64; 4],
}

impl Block {
    fn cover(&mut self) {
        assert!(
            !self.proxy && self.slots == [0; 4],
            "proxy overlaps another representation"
        );
        self.proxy = true;
    }

    fn add(&mut self, slot: usize) {
        let mask = 1 << (slot % 64);
        let word = &mut self.slots[slot / 64];
        assert!(
            !self.proxy && *word & mask == 0,
            "duplicate building or overlapping proxy"
        );
        *word |= mask;
    }

    fn complete(&self) -> bool {
        self.proxy || self.slots == [u64::MAX; 4]
    }
}

#[derive(Default)]
pub struct Audit {
    cut: Vec<Block>,
    previous: HashMap<Entity, f32>,
    cars: HashMap<Entity, f32>,
    frames: usize,
    peak_cells: usize,
    peak_detail: usize,
    peak_cars: usize,
    peak_moving: usize,
    peak_block_proxies: usize,
    peak_lods: [usize; 4],
    deferred_frames: usize,
    oversized: usize,
    mounted: usize,
    warmup: usize,
    peak_wait: usize,
    activity: BTreeMap<&'static str, Vec<(usize, usize)>>,
}

// Derive occupancy from final world matrices, independently of manifest IDs.
fn address(x: f32, z: f32) -> (u32, u32, u32) {
    assert!(
        (0.0..WIDTH).contains(&x) && (0.0..WIDTH).contains(&z),
        "outside city at {x},{z}"
    );
    let (x, z) = (x as u32, z as u32);
    let level = x / 256 + z / 256 * SIDE;
    let local = x / 32 % SIDE + (z / 32 % SIDE) * SIDE;
    let slot = x % 32 / 2 + (z % 32 / 2) * GRID;
    (level, level * PER_LEVEL + local, slot)
}

impl Audit {
    /// Returns true once the cold-start skyline is present. Every subsequent
    /// frame must pass, including the very first frame at a teleport target.
    pub fn observe(&mut self, app: &Application, step: &Step) -> bool {
        let shown = app.render_scenes[&WORLD]
            .primitives
            .iter()
            .filter(|p| p.desc.visible)
            .map(|p| {
                assert!(p.bounds_valid);
                let pos = p.model.w_axis;
                (p.entity, p.desc.mesh.uid, pos.x, pos.z)
            });
        self.observe_cut(app, step, shown)
    }

    pub fn observe_ecs(&mut self, app: &Application, step: &Step) -> bool {
        use falx_runtime::scene::{Visibility, WorldTransform, streaming::lod_cut::MeshBinding};
        assert!(
            app.render_scenes
                .values()
                .all(|s| s.primitives.is_empty() && s.transforms.is_empty())
        );
        assert!(app.worlds[&WORLD].needs_full_sync);
        let ecs = &app.worlds[&WORLD].ecs;
        let mut query = ecs.try_query::<(
            Entity,
            &WorldTransform,
            Option<&MeshRenderer>,
            Option<&falx_runtime::scene::CompactMeshRenderer>,
            Option<&MeshBinding>,
            Option<&LodCutNode>,
            Option<&Visibility>,
        )>();
        let shown = query.iter_mut().flat_map(|q| q.iter(ecs)).filter_map(
            |(e, transform, renderer, compact, binding, node, visibility)| {
                if visibility.is_some_and(|v| !v.0) || !demand::active(ecs, e) {
                    return None;
                }
                if renderer.is_none() && compact.is_none() {
                    return None;
                }
                assert_ne!(renderer.is_some(), compact.is_some());
                let uid = match binding {
                    Some(b) => b.mesh_uid()?,
                    None if node.is_none() => renderer?.mesh.uid,
                    None => return None,
                };
                if let Some(model) = compact {
                    let models = ecs.resource::<falx_runtime::scene::MeshDescriptors>();
                    let key = models.key(model.handle()).unwrap();
                    assert_eq!(key.platform.as_ref(), "pc");
                    if uid.0[0] == BUILDING {
                        let index = u32::from_le_bytes(uid.0[1..5].try_into().unwrap());
                        let k = index % TYPES;
                        let lod = index / TYPES;
                        assert_eq!(key.uid, super::uid(BUILDING, k));
                        assert_eq!(node.unwrap().active_lod, Some(lod as u8));
                        let wall = if lod == 3 && k.is_multiple_of(2) {
                            32 + k % 8
                        } else {
                            k % 32
                        };
                        let materials = binding.unwrap().materials();
                        assert_eq!(materials[0], Some(super::uid(MATERIAL, wall)));
                        if lod != 3 {
                            assert_eq!(materials[1], Some(super::uid(MATERIAL, 40)));
                        }
                    }
                }
                let pos = transform.model.w_axis;
                Some((e, uid, pos.x, pos.z))
            },
        );
        self.observe_cut(app, step, shown)
    }

    fn observe_cut(
        &mut self,
        app: &Application,
        step: &Step,
        shown: impl Iterator<Item = (Entity, AssetUid, f32, f32)>,
    ) -> bool {
        let phase = step.phase;
        let world = &app.worlds[&WORLD];
        let mut mounted = 0;
        let mut rows = 0;
        let mut active_rows = 0;
        for cell in world.mounted_cells() {
            let expected = match cell.local_id {
                CellId::PERSISTENT => 1,
                // Cook uses a stable hashed file ID. Source 2 is the first block proxy.
                _ if cell.source_id_to_entity.contains_key(&2) => PER_LEVEL,
                _ => {
                    mounted += 1;
                    PER_BLOCK
                }
            };
            rows += expected;
            if cell.active {
                active_rows += expected;
            }
            assert_eq!(
                cell.source_id_to_entity.len(),
                expected as usize,
                "{phase}: partial file"
            );
        }
        if let Some(state) = world.streaming_state() {
            let stats = state.mount_stats;
            if stats.mounted_entities > state.mount_budget.max_entities_per_frame
                && state.mount_budget.max_entities_per_frame > 0
            {
                assert_eq!(
                    (
                        stats.mounted_cells,
                        stats.mounted_entities,
                        stats.oversized_cells
                    ),
                    (1, PER_BLOCK as usize, 1)
                );
            }
            self.deferred_frames += usize::from(stats.deferred_cells > 0);
            self.peak_wait = self.peak_wait.max(stats.deferred_cells);
            self.oversized += stats.oversized_cells;
            self.mounted += stats.mounted_cells;
        }
        self.cut.clear();
        self.cut.resize_with(CELLS as usize, Block::default);
        self.cars.clear();
        let (mut districts, mut blocks, mut moving) = (0, 0, 0);
        let mut lods = [0_usize; 4];
        for (entity, uid, x, z) in shown {
            assert!(app.lifecycle.is_gpu_ready(uid, ResourceKind::Mesh));
            let tag = uid.0[0];
            let id = u32::from_le_bytes(uid.0[1..5].try_into().unwrap());
            let (level, block, slot) = address(x, z);
            match tag {
                DISTRICT_MESH => {
                    assert_eq!(id, level);
                    districts += 1;
                    let from = (level * PER_LEVEL) as usize;
                    for b in &mut self.cut[from..from + PER_LEVEL as usize] {
                        b.cover();
                    }
                }
                BLOCK_MESH => {
                    assert_eq!(id, block);
                    blocks += 1;
                    self.cut[block as usize].cover();
                }
                BUILDING => {
                    assert_eq!(id % TYPES, variant(block, slot));
                    self.cut[block as usize].add(slot as usize);
                    lods[(id / TYPES) as usize] += 1;
                }
                CAR => {
                    let source = world.ecs.get::<PersistentId>(entity).unwrap().0 - RECORD_BASE;
                    assert_eq!(
                        source / PER_BLOCK,
                        block % PER_LEVEL,
                        "vehicle left its Cell"
                    );
                    assert_eq!(id, (source % PER_BLOCK - BUILDINGS) % SIDE);
                    assert!(self.cars.insert(entity, x).is_none());
                    if let Some(&last) = self.previous.get(&entity) {
                        assert_ne!(last, x, "{phase}: stationary vehicle");
                        moving += 1;
                    }
                }
                _ => panic!("unexpected geometry {uid:?}"),
            }
        }
        let cars = self.cars.len();
        for old in self.previous.keys() {
            if !self.cars.contains_key(old) {
                assert!(
                    !world.ecs.entities().contains(*old),
                    "{phase}: vehicle survived unload"
                );
            }
        }
        std::mem::swap(&mut self.previous, &mut self.cars);
        assert!(
            cars <= mounted * TRAFFIC as usize,
            "{phase}: orphan traffic"
        );
        if self.frames == 0 && phase == "skyline" && !step.checkpoint && districts < LEVELS as usize
        {
            self.warmup += 1;
            return false;
        }
        for (index, b) in self.cut.iter().enumerate() {
            assert!(
                b.complete(),
                "{phase} frame {}: gap at block {index}, district={} local={} slots={:x?}",
                self.frames,
                index / PER_LEVEL as usize,
                index % PER_LEVEL as usize,
                b.slots
            );
        }
        let fine = lods.iter().sum::<usize>() / BUILDINGS as usize;
        self.activity.entry(phase).or_default().push((moving, fine));
        assert_eq!(
            districts * PER_LEVEL as usize + blocks + fine,
            CELLS as usize
        );
        self.frames += 1;
        self.peak_detail = self.peak_detail.max(fine);
        self.peak_block_proxies = self.peak_block_proxies.max(blocks);
        self.peak_cars = self.peak_cars.max(cars);
        self.peak_moving = self.peak_moving.max(moving);
        self.peak_cells = self.peak_cells.max(mounted);
        for (peak, count) in self.peak_lods.iter_mut().zip(lods) {
            *peak = (*peak).max(count);
        }
        if step.checkpoint {
            use falx_runtime::scene::{
                CompactMeshRenderer, MeshDescriptors, streaming::lod_cut::GroupResidencyTable,
            };
            let ecs = &world.ecs;
            let groups = &ecs.resource::<GroupResidencyTable>().states;
            assert_eq!(groups.len(), (CELLS + LEVELS) as usize);
            let split = groups.iter().filter(|g| g.is_split).count();
            if let Some(mut q) = ecs.try_query::<&CompactMeshRenderer>() {
                let count = q.iter(ecs).count();
                if count > 0 {
                    assert_eq!(count, rows as usize);
                    let models = ecs.resource::<MeshDescriptors>();
                    println!(
                        "compact/{phase} rows={count} definitions={} overrides={} {:?}",
                        models.len(),
                        models.override_count(),
                        models.memory()
                    );
                }
            }
            println!(
                "{phase}: rows={rows} active={active_rows} groups={} split={split} districts={districts} blocks={blocks} fine={fine} mounted={mounted} lods={lods:?} cars={cars} moving={moving}",
                groups.len()
            );
            if matches!(phase, "skyline" | "depart") {
                assert_eq!((districts, mounted, cars), (LEVELS as usize, 0, 0));
            } else {
                assert!(districts > 0 && blocks > 0 && fine > 0);
                assert!(lods.iter().all(|&n| n > 0));
                assert_eq!(moving, mounted * TRAFFIC as usize);
                assert!(demand::scene_progress(&world.ecs, &app.lifecycle).is_gpu_ready());
            }
        }
        true
    }

    pub fn report(&self) {
        assert!(self.frames > 0 && self.peak_detail < CELLS as usize / 2);
        assert!(self.peak_moving > 4096);
        for (phase, samples) in &self.activity {
            let range = |mut values: Vec<usize>| {
                values.sort_unstable();
                [
                    values[0],
                    values[(values.len() - 1) / 2],
                    values[values.len() - 1],
                ]
            };
            let cars = range(samples.iter().map(|v| v.0).collect());
            let fine = range(samples.iter().map(|v| v.1).collect());
            println!("activity/{phase}: moving(min/median/max)={cars:?} fine={fine:?}");
        }
        println!(
            "warmup={} complete_frames={} peak_mounted={} peak_fine={} peak_block_proxies={} car_peak={} moving_peak={} peak_lods={:?} mounts={} oversized={} deferred_frames={} max_deferred={}",
            self.warmup,
            self.frames,
            self.peak_cells,
            self.peak_detail,
            self.peak_block_proxies,
            self.peak_cars,
            self.peak_moving,
            self.peak_lods,
            self.mounted,
            self.oversized,
            self.deferred_frames,
            self.peak_wait
        );
    }
}
