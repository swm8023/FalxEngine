//! Conservative filters for the hot selection loop. A hit still goes through
//! the normal policy, resource version and ownership checks.
use super::*;

/// The distance comparisons used by selection are all of the form d <= t.
/// Keeping the open lower / closed upper bounds preserves ties exactly, even
/// with overlapping preload and hysteresis bands or nonuniform tier spacing.
#[derive(Component, Default)]
pub(crate) struct LodWindow {
    lower: f32,
    upper: f32,
    force_entry: bool,
    pub visible: bool,
}

impl LodWindow {
    pub fn record(&mut self, node: &LodCutNode, d: f32, force_entry: bool, visible: bool) {
        self.visible = visible;
        self.force_entry = force_entry;
        self.lower = f32::NEG_INFINITY;
        self.upper = f32::INFINITY;
        if node.represents_group.is_some() || node.metric != LodMetric::Distance || d.is_nan() {
            self.lower = f32::INFINITY;
            return;
        }
        let mut bound = |t: f32| {
            if d <= t {
                self.upper = self.upper.min(t);
            } else {
                self.lower = self.lower.max(t);
            }
        };
        bound(node.max_range);
        for tier in node.tiers.iter() {
            bound(tier.enter_threshold);
            bound(tier.exit_threshold);
            bound(tier.enter_threshold + tier.preload_margin);
        }
    }

    pub fn contains(&self, d: f32, force_entry: bool) -> bool {
        self.force_entry == force_entry && self.lower < d && d <= self.upper
    }
}

// A mesh-only notification is common on a moving frame. Test four compact
// keys before dereferencing every Arc and probing the exact UID map. Collisions
// only cost an extra lookup. An outgoing mesh can still be bound during a swap.
#[derive(Default)]
pub(super) struct MeshChanges(Vec<u64>);

fn fingerprint(id: AssetUid) -> u16 {
    let value = u128::from_le_bytes(id.0);
    let folded = value as u64 ^ (value >> 64) as u64;
    (folded.wrapping_mul(0x9e3779b97f4a7c15) >> 48) as u16
}

impl MeshChanges {
    pub fn reset(&mut self, keys: impl Iterator<Item = AssetUid>) {
        self.0.resize(1024, 0);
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
        for (i, mesh) in tiers
            .iter()
            .map(|(_, p)| p.mesh)
            .chain(outgoing.map(|p| p.mesh))
            .enumerate()
        {
            if i >= keys.len() {
                return Self([0; 4]);
            }
            let key = fingerprint(mesh);
            if i == 0 {
                keys.fill(key);
            } else {
                keys[i] = key;
            }
        }
        Self(keys)
    }

    pub fn intersects(&self, changed: &MeshChanges) -> bool {
        self.0 == [0; 4]
            || self
                .0
                .iter()
                .any(|&i| changed.0[usize::from(i) / 64] & (1 << (i % 64)) != 0)
    }
}
