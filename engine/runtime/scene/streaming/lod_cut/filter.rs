//! Conservative filters for the hot selection loop. A hit still goes through
//! the normal policy, resource version and ownership checks.
use super::*;
use crate::ecs::Tick;

/// Keep the dense membership test for moving LODs. Fixed renderers can be
/// visited directly when only a handful of inputs changed (no asset events).
#[derive(Default)]
pub(super) struct ChangedInputs {
    bits: fixedbitset::FixedBitSet,
    pub lod: Vec<Entity>,
    pub fixed: Vec<Entity>,
}

impl ChangedInputs {
    pub fn clear(&mut self) {
        self.bits.clear();
        self.lod.clear();
        self.fixed.clear();
    }

    pub fn contains(&self, entity: Entity) -> bool {
        self.bits.contains(entity.index_u32() as usize)
    }

    pub fn insert(&mut self, entity: Entity, lod: bool) {
        if !self.contains(entity) {
            self.bits.grow_and_insert(entity.index_u32() as usize);
            if lod {
                self.lod.push(entity);
            } else {
                self.fixed.push(entity);
            }
        }
    }
}

/// Reduce a run of adjacent change ticks without fetching any payloads.
/// Use Tick's own wraparound rules for both the block and individual rows.
#[inline]
pub(super) fn any_changed(ticks: &[Tick], last: Tick, this: Tick) -> bool {
    ticks
        .iter()
        .fold(false, |any, t| any | t.is_newer_than(last, this))
}

/// Most columns are absent or unchanged. Only map dirty blocks back to
/// entities, preserving the ECS table's order even across several columns.
pub(super) fn collect_input_ticks(
    changed: &mut ChangedInputs,
    entities: &[Entity],
    lod: bool,
    columns: &[Option<&[Tick]>],
    last: Tick,
    this: Tick,
) {
    const BLOCK: usize = 64;
    for start in (0..entities.len()).step_by(BLOCK) {
        let end = (start + BLOCK).min(entities.len());
        let mut mask = 0_u64;
        for column in columns.iter().flatten() {
            let ticks = &column[start..end];
            if !any_changed(ticks, last, this) {
                continue;
            }
            for (i, tick) in ticks.iter().enumerate() {
                mask |= u64::from(tick.is_newer_than(last, this)) << i;
            }
            if mask.count_ones() as usize == ticks.len() {
                break;
            }
        }
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            changed.insert(entities[start + i], lod);
            mask &= mask - 1;
        }
    }
}

/// The distance comparisons used by selection are all of the form d <= t.
/// Keeping the open lower / closed upper bounds preserves ties exactly, even
/// with overlapping preload and hysteresis bands or nonuniform tier spacing.
#[derive(Component, Default, Clone, Copy, Debug)]
#[repr(C)]
pub struct LodState {
    lower: f32,
    upper: f32,
    active: u8,
    target: u8,
    prefetch: u8,
    flags: u8,
}

const ACTIVE: u8 = 1;
const TARGET: u8 = 2;
const PREFETCH: u8 = 4;
const OUTSIDE: u8 = 8;
const FORCE: u8 = 16;
const VISIBLE: u8 = 32;
const MODE: u8 = 6;

impl LodState {
    // A validity bit per tier leaves all 256 tier ordinals available.
    pub fn active_lod(&self) -> Option<u8> {
        self.has(ACTIVE).then_some(self.active)
    }
    pub fn target_lod(&self) -> Option<u8> {
        self.has(TARGET).then_some(self.target)
    }
    pub fn prefetch(&self) -> Option<u8> {
        self.has(PREFETCH).then_some(self.prefetch)
    }
    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
    fn set(&mut self, bit: u8, enabled: bool) {
        self.flags = (self.flags & !bit) | if enabled { bit } else { 0 };
    }
    pub(super) fn set_active(&mut self, value: Option<u8>) {
        if self.active_lod() != value {
            self.active = value.unwrap_or_default();
            self.set(ACTIVE, value.is_some());
            // Hysteresis depends on what was actually committed.
            self.lower = f32::INFINITY;
        }
    }
    pub(in crate::scene) fn set_target(&mut self, value: Option<u8>) {
        self.target = value.unwrap_or_default();
        self.set(TARGET, value.is_some());
    }
    pub(super) fn set_prefetch(&mut self, value: Option<u8>) {
        self.prefetch = value.unwrap_or_default();
        self.set(PREFETCH, value.is_some());
    }
    pub(super) fn visible(&self) -> bool {
        self.has(VISIBLE)
    }
    pub(super) fn demand(&self) -> Option<AssetLoadMode> {
        match self.flags >> MODE {
            1 => Some(AssetLoadMode::Auto),
            2 => Some(AssetLoadMode::OnDemand),
            3 => Some(AssetLoadMode::AlwaysResident),
            _ => None,
        }
    }
    pub(super) fn gates(&mut self, visible: bool, demand: Option<AssetLoadMode>) {
        self.set(VISIBLE, visible);
        let mode = match demand {
            None => 0,
            Some(AssetLoadMode::Auto) => 1,
            Some(AssetLoadMode::OnDemand) => 2,
            Some(AssetLoadMode::AlwaysResident) => 3,
        };
        self.flags = (self.flags & ((1 << MODE) - 1)) | (mode << MODE);
    }

    pub(super) fn hit(&self, value: f32, outside: bool, force: bool) -> bool {
        self.has(OUTSIDE) == outside && self.contains(value, force)
    }

    /// Compare the unscaled range gate separately. Folding it into a rounded
    /// scaled boundary can alias the first out-of-range sample with the last
    /// in-range one.
    pub(super) fn record_rule(
        &mut self,
        rule: &rules::LodRule,
        value: f32,
        outside: bool,
        force: bool,
        proxy: bool,
    ) {
        self.set(OUTSIDE, outside);
        self.set(FORCE, force);
        self.lower = f32::NEG_INFINITY;
        self.upper = f32::INFINITY;
        if proxy || rule.metric != LodMetric::Distance || value.is_nan() {
            self.lower = f32::INFINITY;
            return;
        }
        for b in rule.bands.iter() {
            for t in [b.enter, b.exit, b.preload] {
                self.bound(value, t);
            }
        }
    }

    #[inline]
    fn bound(&mut self, d: f32, t: f32) {
        if d <= t {
            self.upper = self.upper.min(t);
        } else {
            self.lower = self.lower.max(t);
        }
    }

    pub(super) fn contains(&self, d: f32, force_entry: bool) -> bool {
        self.has(FORCE) == force_entry && self.lower < d && d <= self.upper
    }
}

/// Reverse lookups for the commit pass. The nodes still own all group data.
/// Batch removals (including reparenting) before additions so reused entity
/// slots and remove/reinsert in one frame cannot leave a stale membership.
#[derive(Default)]
pub(super) struct GroupMembers {
    by_group: HashMap<u32, Vec<Entity>>,
    removed: fixedbitset::FixedBitSet,
    pending: Vec<(u32, Entity)>,
}

impl GroupMembers {
    pub fn remove(&mut self, entity: Entity) {
        self.removed.grow_and_insert(entity.index_u32() as usize);
    }

    pub fn add(&mut self, entity: Entity, parent: Option<u32>, proxy: Option<u32>) {
        for id in [parent, proxy].into_iter().flatten() {
            self.pending.push((id, entity));
        }
    }

    pub fn finish(&mut self) {
        if !self.removed.is_clear() {
            self.by_group.retain(|_, entries| {
                entries.retain(|e| !self.removed.contains(e.index_u32() as usize));
                !entries.is_empty()
            });
            self.removed.clear();
        }
        for (id, entity) in self.pending.drain(..) {
            self.by_group.entry(id).or_default().push(entity);
        }
    }

    pub fn get(&self, id: u32) -> &[Entity] {
        self.by_group.get(&id).map_or(&[], Vec::as_slice)
    }
}

// A mesh-only notification is common on a moving frame. Test four compact
// keys before dereferencing every Arc and probing the exact UID map. Collisions
// only cost an extra lookup. An outgoing mesh can still be bound during a swap.
#[derive(Default)]
pub(super) struct MeshChanges(Vec<u64>);
const MASK_WORDS: usize = (u16::MAX as usize + 1) / u64::BITS as usize;

fn fingerprint(id: AssetUid) -> u16 {
    let value = u128::from_le_bytes(id.0);
    let folded = value as u64 ^ (value >> 64) as u64;
    // Reserve zero for unused slots. A collision only triggers an exact check.
    ((folded.wrapping_mul(0x9e3779b97f4a7c15) >> 48) as u16).max(1)
}

impl MeshChanges {
    pub fn reset(&mut self, keys: impl Iterator<Item = AssetUid>) {
        self.0.resize(MASK_WORDS, 0);
        self.0.fill(0);
        for key in keys {
            let i = usize::from(fingerprint(key));
            self.0[i / 64] |= 1 << (i % 64);
        }
    }
}

pub(super) struct MeshKeys([u16; 4]);

impl MeshKeys {
    pub fn new(tiers: &PreparedTiers, outgoing: Option<&PreparedMesh>) -> Self {
        let mut keys = [0; 4];
        let mut count = 0;
        for mesh in tiers
            .iter()
            .map(|(_, p)| p.mesh)
            .chain(outgoing.map(|p| p.mesh))
        {
            let key = fingerprint(mesh);
            if keys.contains(&key) {
                continue;
            }
            if count == keys.len() {
                return Self([0; 4]);
            }
            keys[count] = key;
            count += 1;
        }
        Self(keys)
    }

    pub fn intersects(&self, changed: &MeshChanges) -> bool {
        // Zero is never set in the change mask. Probe the four slots
        // without a variable-length scan or a bounds check per key.
        let Some(bits) = changed.0.first_chunk::<MASK_WORDS>() else {
            return true;
        };
        self.0[0] == 0
            || self
                .0
                .into_iter()
                .any(|i| bits[usize::from(i) / 64] & (1 << (i % 64)) != 0)
    }
}
