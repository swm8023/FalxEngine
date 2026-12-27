//! Maintain the eviction order as ownership and payloads change. Neither the
//! number of loaded assets nor the size of the TTL backlog is a frame budget.
use super::{
    AssetBudgetConfig, AssetLifecycleEntry, AssetResidencyState, AssetUid, IdMap, ResourceKind,
};
use std::collections::BTreeSet;

type Key = (AssetUid, ResourceKind);
type Candidate = (u64, u64, Key);

#[derive(Default)]
pub(super) struct EvictionQueue {
    cpu: u128,
    gpu: u128,
    // Last use, start of grace period, deterministic tie breaker. An asset
    // receiving a late upload can have two different timestamps.
    idle: BTreeSet<Candidate>,
    // A lower bound. Reacquiring an asset can leave it too early, never late.
    earliest: Option<u64>,
}

fn candidate(e: &AssetLifecycleEntry) -> Option<Candidate> {
    if e.ref_count != 0
        || e.pin_count != 0
        || e.builtin
        || matches!(
            e.state,
            AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
        )
    {
        return None;
    }
    Some((
        e.last_active_frame,
        e.zero_ref_since_frame.unwrap_or(e.last_active_frame),
        (e.uid, e.kind),
    ))
}

impl EvictionQueue {
    fn insert(&mut self, item: Candidate) {
        self.earliest = Some(self.earliest.map_or(item.1, |old| old.min(item.1)));
        self.idle.insert(item);
    }

    // The common acquire/release paths do not change the byte counters.
    pub fn acquire(&mut self, entry: &AssetLifecycleEntry) {
        if let Some(item) = candidate(entry) {
            self.idle.remove(&item);
        }
    }

    pub fn release(&mut self, entry: &AssetLifecycleEntry) {
        if let Some(item) = candidate(entry) {
            self.insert(item);
        }
    }

    pub fn update<T>(
        &mut self,
        entry: &mut AssetLifecycleEntry,
        edit: impl FnOnce(&mut AssetLifecycleEntry) -> T,
    ) -> T {
        let before = candidate(entry);
        let (cpu, gpu) = (entry.cpu_bytes, entry.gpu_bytes);
        let result = edit(entry);
        self.cpu = self.cpu - u128::from(cpu) + u128::from(entry.cpu_bytes);
        self.gpu = self.gpu - u128::from(gpu) + u128::from(entry.gpu_bytes);
        let after = candidate(entry);
        if before != after {
            if let Some(item) = before {
                self.idle.remove(&item);
            }
            if let Some(item) = after {
                self.insert(item);
            }
        }
        result
    }

    pub fn select(
        &mut self,
        entries: &IdMap<Key, AssetLifecycleEntry>,
        frame: u64,
        budget: AssetBudgetConfig,
    ) -> Vec<Key> {
        let cpu_limit = u128::from(budget.soft_cpu_bytes.min(budget.hard_cpu_bytes));
        let gpu_limit = u128::from(budget.soft_vram_bytes.min(budget.hard_vram_bytes));
        let expired = |since| frame.saturating_sub(since) >= budget.grace_ttl_frames;
        let (mut cpu, mut gpu) = (self.cpu, self.gpu);
        let mut out = Vec::new();
        if self.idle.is_empty()
            || (cpu <= cpu_limit && gpu <= gpu_limit && !self.earliest.is_some_and(expired))
        {
            return out;
        }
        let mut next: Option<u64> = None;
        for &(_, since, key) in &self.idle {
            if cpu <= cpu_limit && gpu <= gpu_limit && !expired(since) {
                next = Some(next.map_or(since, |old| old.min(since)));
                continue;
            }
            let entry = &entries[&key];
            cpu -= u128::from(entry.cpu_bytes);
            gpu -= u128::from(entry.gpu_bytes);
            out.push(key);
            // Zero means unlimited. Keep the conservative bound if there
            // are more candidates than we can process on this tick.
            if out.len() == budget.max_evictions_per_frame {
                return out;
            }
        }
        self.earliest = next;
        out
    }

    pub fn all(&self) -> Vec<Key> {
        self.idle.iter().map(|&(_, _, key)| key).collect()
    }
}
