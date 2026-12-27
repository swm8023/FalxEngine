//! Deterministic Layer 1 asset residency & lifecycle management: soft references,
//! ref-counted leases, preload groups, multi-stage residency tracking, Grace TTL,
//! and CPU/VRAM LRU budget eviction. Completely decoupled from scene/world logic.

pub mod budget;
pub mod types;

pub use budget::AssetBudgetConfig;
pub use types::{
    AssetGroupProgress, AssetLease, AssetLifecycleEntry, AssetLoadMode, AssetResidencyState,
    GpuResidencyEvent, HardAssetRef, LifecycleAction, LifecycleStats, SoftAssetRef,
};

use crate::fileloader::uid::{AssetUid, ResourceKind, builtin_uids};
use std::collections::{HashMap, HashSet};

struct LeaseOwner {
    key: (AssetUid, ResourceKind),
    gpu: bool,
    required: bool,
}

struct ActiveAssetGroup {
    leases: Vec<AssetLease>,
    required: bool,
}

pub const DEFAULT_GPU_RETIRE_FRAMES: u64 = 3;

#[derive(Default)]
pub struct AssetLifecycleManager {
    pub budget: AssetBudgetConfig,
    entries: HashMap<(AssetUid, ResourceKind), AssetLifecycleEntry>,
    active_leases: HashMap<u64, LeaseOwner>,
    groups: HashMap<String, ActiveAssetGroup>,
    next_lease_id: u64,
    next_ticket: u64,
    material_revision: u64,
    current_frame: u64,
    pending_actions: Vec<LifecycleAction>,
}

impl AssetLifecycleManager {
    pub fn new(budget: AssetBudgetConfig) -> Self {
        Self {
            budget,
            ..Default::default()
        }
    }

    /// Allows shader consumers to observe changes even when the material is
    /// already in the CPU cache and no new file read is scheduled.
    pub fn material_revision(&self) -> u64 {
        self.material_revision
    }

    pub fn current_frame(&self) -> u64 {
        self.current_frame
    }

    pub fn set_frame(&mut self, frame_id: u64) {
        self.current_frame = frame_id;
    }

    pub fn set_budget(&mut self, budget: AssetBudgetConfig) {
        self.budget = budget;
    }

    fn ensure_entry(&mut self, uid: AssetUid, kind: ResourceKind) -> &mut AssetLifecycleEntry {
        let now = self.current_frame;
        self.entries
            .entry((uid, kind))
            .or_insert_with(|| AssetLifecycleEntry {
                uid,
                kind,
                ref_count: 0,
                gpu_refs: 0,
                gpu_failure: None,
                required_refs: 0,
                pin_count: 0,
                state: if builtin_uids::is_builtin(uid) {
                    AssetResidencyState::GpuReady {
                        version: 1,
                        vram_bytes: 0,
                    }
                } else {
                    AssetResidencyState::Unloaded
                },
                cpu_bytes: 0,
                gpu_bytes: 0,
                last_active_frame: now,
                zero_ref_since_frame: None,
                required: false,
            })
    }

    pub fn acquire_lease(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        priority: u8,
        required: bool,
    ) -> AssetLease {
        self.acquire(uid, kind, priority, required, true)
    }

    /// Sampling and metadata consumers must not cause speculative GPU uploads.
    pub fn acquire_cpu_lease(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        priority: u8,
        required: bool,
    ) -> AssetLease {
        self.acquire(uid, kind, priority, required, false)
    }

    fn acquire(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        priority: u8,
        required: bool,
        gpu: bool,
    ) -> AssetLease {
        self.next_lease_id = self.next_lease_id.wrapping_add(1).max(1);
        let lease_id = self.next_lease_id;
        let lease = AssetLease {
            lease_id,
            uid,
            kind,
        };
        if uid.is_nil() {
            return lease;
        }
        self.active_leases.insert(
            lease_id,
            LeaseOwner {
                key: (uid, kind),
                gpu,
                required,
            },
        );
        let now = self.current_frame;
        let is_builtin = builtin_uids::is_builtin(uid);
        if kind == ResourceKind::Material && self.entry(uid, kind).is_none_or(|e| e.ref_count == 0)
        {
            self.material_revision = self.material_revision.wrapping_add(1);
        }
        let next_ticket = self.next_ticket.wrapping_add(1).max(1);
        let entry = self.ensure_entry(uid, kind);
        entry.ref_count = entry.ref_count.saturating_add(1);
        entry.last_active_frame = now;
        entry.zero_ref_since_frame = None;
        entry.gpu_refs += u32::from(gpu);
        entry.required_refs += u32::from(required);
        let promoted = required && !entry.required;
        entry.required = entry.required_refs != 0;
        // A promoted queued read remains the same request, even after dispatch.
        if let AssetResidencyState::Queued {
            priority: queued,
            ticket,
        } = &mut entry.state
            && (priority < *queued || promoted)
        {
            *queued = priority.min(*queued);
            let updated = LifecycleAction::RequestLoad {
                ticket: *ticket,
                uid,
                kind,
                priority: *queued,
                required: entry.required,
            };
            if let Some(action) = self.pending_actions.iter_mut().rev().find(|a|
                matches!(a, LifecycleAction::RequestLoad {uid: u, kind: k, ..} if *u == uid && *k == kind)
            ) {
                *action = updated;
            } else {
                self.pending_actions.push(updated);
            }
            return lease;
        }

        let entry_required = entry.required;
        let needs_load = !is_builtin
            && matches!(
                entry.state,
                AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
            )
            || (!is_builtin
                && entry.ref_count == 1
                && matches!(entry.state, AssetResidencyState::Failed { .. }));
        if needs_load {
            entry.state = AssetResidencyState::Queued {
                priority,
                ticket: next_ticket,
            };
            self.next_ticket = next_ticket;
            self.pending_actions.push(LifecycleAction::RequestLoad {
                ticket: next_ticket,
                uid,
                kind,
                priority,
                required: entry_required,
            });
        }
        lease
    }

    /// Re-queues an already-leased asset whose GPU/CPU residency was evicted externally.
    pub fn retry_failed(&mut self, uid: AssetUid, kind: ResourceKind) {
        if let Some(entry) = self.entries.get_mut(&(uid, kind)) {
            entry.gpu_failure = None;
            if matches!(entry.state, AssetResidencyState::Failed { .. }) {
                entry.state = AssetResidencyState::Unloaded;
                self.request_reload(uid, kind, 0);
            }
        }
    }

    pub fn request_reload(&mut self, uid: AssetUid, kind: ResourceKind, priority: u8) {
        if uid.is_nil() || builtin_uids::is_builtin(uid) {
            return;
        }
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        if matches!(
            entry.state,
            AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
        ) {
            let required = entry.required;
            let next_ticket = self.next_ticket.wrapping_add(1).max(1);
            entry.state = AssetResidencyState::Queued {
                priority,
                ticket: next_ticket,
            };
            self.next_ticket = next_ticket;
            self.pending_actions.push(LifecycleAction::RequestLoad {
                ticket: next_ticket,
                uid,
                kind,
                priority,
                required,
            });
        }
    }

    pub fn release_lease(&mut self, lease: AssetLease) {
        let Some(LeaseOwner {
            key: (uid, kind),
            gpu,
            required,
        }) = self.active_leases.remove(&lease.lease_id)
        else {
            return;
        };
        let now = self.current_frame;
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        entry.ref_count = entry.ref_count.saturating_sub(1);
        if kind == ResourceKind::Material && entry.ref_count == 0 {
            self.material_revision = self.material_revision.wrapping_add(1);
        }
        entry.gpu_refs -= u32::from(gpu);
        entry.required_refs -= u32::from(required);
        entry.required = entry.required_refs != 0;
        if let AssetResidencyState::Failed { required, .. } = &mut entry.state {
            *required = entry.required;
        }
        entry.last_active_frame = now;
        if entry.ref_count == 0 && entry.pin_count == 0 {
            entry.zero_ref_since_frame = Some(now);
            if entry.state.is_in_flight() {
                entry.state = AssetResidencyState::Unloaded;
                self.pending_actions
                    .push(LifecycleAction::CancelLoad { uid, kind });
            }
        }
    }

    pub fn pin_asset(&mut self, uid: AssetUid, kind: ResourceKind) {
        if uid.is_nil() {
            return;
        }
        let now = self.current_frame;
        let entry = self.ensure_entry(uid, kind);
        entry.pin_count = entry.pin_count.saturating_add(1);
        entry.last_active_frame = now;
        entry.zero_ref_since_frame = None;
    }

    pub fn unpin_asset(&mut self, uid: AssetUid, kind: ResourceKind) {
        let now = self.current_frame;
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        entry.pin_count = entry.pin_count.saturating_sub(1);
        entry.last_active_frame = now;
        if entry.ref_count == 0 && entry.pin_count == 0 {
            entry.zero_ref_since_frame = Some(now);
        }
    }

    pub fn preload_group(
        &mut self,
        name: impl Into<String>,
        assets: &[(AssetUid, ResourceKind)],
        priority: u8,
        required: bool,
    ) {
        self.set_group(name.into(), assets, priority, required, true);
    }

    pub fn preload_cpu_group(
        &mut self,
        name: impl Into<String>,
        assets: &[(AssetUid, ResourceKind)],
        priority: u8,
        required: bool,
    ) {
        self.set_group(name.into(), assets, priority, required, false);
    }

    fn set_group(
        &mut self,
        key: String,
        assets: &[(AssetUid, ResourceKind)],
        priority: u8,
        required: bool,
        gpu: bool,
    ) {
        // Retain common reads while replacing a group. Never cancel a shared in-flight file.
        let mut seen = HashSet::new();
        let mut leases = Vec::with_capacity(assets.len());
        for &(uid, kind) in assets {
            if uid.is_nil() || !seen.insert((uid, kind)) {
                continue;
            }
            let upload = gpu
                && matches!(
                    kind,
                    ResourceKind::Mesh | ResourceKind::Texture | ResourceKind::Ibl
                );
            leases.push(self.acquire(uid, kind, priority, required, upload));
        }
        if let Some(old) = self
            .groups
            .insert(key, ActiveAssetGroup { leases, required })
        {
            for lease in old.leases {
                self.release_lease(lease);
            }
        }
    }

    pub fn release_group(&mut self, name: &str) {
        let Some(group) = self.groups.remove(name) else {
            return;
        };
        for lease in group.leases {
            self.release_lease(lease);
        }
    }

    pub fn group_progress(&self, name: &str) -> AssetGroupProgress {
        let Some(group) = self.groups.get(name) else {
            return AssetGroupProgress::default();
        };
        let mut out = AssetGroupProgress {
            total: group.leases.len(),
            ..Default::default()
        };
        for lease in &group.leases {
            if let Some(entry) = self.entries.get(&(lease.uid, lease.kind)) {
                if entry.state.is_cpu_ready() {
                    out.cpu_ready += 1;
                }
                let gpu = self
                    .active_leases
                    .get(&lease.lease_id)
                    .is_some_and(|l| l.gpu);
                if entry.state.is_gpu_ready() || (!gpu && entry.state.is_cpu_ready()) {
                    out.gpu_ready += 1;
                }
                if matches!(entry.state, AssetResidencyState::Failed { .. })
                    || (gpu && entry.gpu_failure.is_some())
                {
                    out.failed += 1;
                    if group.required {
                        out.required_failed += 1;
                    }
                }
            }
        }
        out
    }

    pub fn is_group_gpu_ready(&self, name: &str) -> bool {
        self.group_progress(name).is_gpu_ready()
    }

    pub fn is_gpu_ready(&self, uid: AssetUid, kind: ResourceKind) -> bool {
        if uid.is_nil() || builtin_uids::is_builtin(uid) {
            return true;
        }
        self.entries
            .get(&(uid, kind))
            .is_some_and(|e| e.state.is_gpu_ready())
    }

    /// Lists actively leased GPU-backed assets (`Mesh`/`Texture`/`Ibl`) that are already
    /// CPU-resident (checked via `is_cpu_resident`) but have not yet reached `GpuReady`,
    /// so the renderer can stage GPU uploads ahead of atomic LOD/HLOD swaps.
    pub fn pending_gpu_uploads(
        &self,
        is_cpu_resident: impl Fn(ResourceKind, AssetUid) -> bool,
    ) -> Vec<(AssetUid, ResourceKind)> {
        let mut out = Vec::new();
        for (&(uid, kind), entry) in &self.entries {
            if uid.is_nil() || builtin_uids::is_builtin(uid) {
                continue;
            }
            if !matches!(
                kind,
                ResourceKind::Mesh | ResourceKind::Texture | ResourceKind::Ibl
            ) {
                continue;
            }
            if entry.gpu_refs == 0 && entry.pin_count == 0 {
                continue;
            }
            if entry.gpu_failure.is_some()
                || entry.state.is_gpu_ready()
                || matches!(
                    entry.state,
                    AssetResidencyState::Evicting { .. } | AssetResidencyState::Failed { .. }
                )
            {
                continue;
            }
            if is_cpu_resident(kind, uid) {
                out.push((uid, kind));
            }
        }
        out
    }

    pub fn is_cpu_or_gpu_ready(&self, uid: AssetUid, kind: ResourceKind) -> bool {
        if uid.is_nil() || builtin_uids::is_builtin(uid) {
            return true;
        }
        self.entries
            .get(&(uid, kind))
            .is_some_and(|e| e.state.is_cpu_ready())
    }

    pub fn on_queued(&mut self, uid: AssetUid, kind: ResourceKind, priority: u8, ticket: u64) {
        let entry = self.ensure_entry(uid, kind);
        entry.state = AssetResidencyState::Queued { priority, ticket };
    }

    pub fn on_fetching(&mut self, uid: AssetUid, kind: ResourceKind, ticket: u64) {
        let entry = self.ensure_entry(uid, kind);
        entry.state = AssetResidencyState::Fetching { ticket };
    }

    pub fn on_decoded(&mut self, uid: AssetUid, kind: ResourceKind) {
        let entry = self.ensure_entry(uid, kind);
        entry.state = AssetResidencyState::Decoded;
    }

    pub fn on_cpu_ready(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
        cpu_bytes: u64,
    ) {
        if kind == ResourceKind::Material && self.entry(uid, kind).is_some_and(|e| {
            e.ref_count > 0
                && !matches!(e.state, AssetResidencyState::CpuReady { version: v } if v == version)
        }) {
            self.material_revision = self.material_revision.wrapping_add(1);
        }
        let now = self.current_frame;
        let entry = self.ensure_entry(uid, kind);
        if !matches!(entry.state, AssetResidencyState::CpuReady { version: cv } if cv == version) {
            entry.gpu_failure = None;
        }
        entry.cpu_bytes = cpu_bytes;
        entry.last_active_frame = now;
        if !matches!(
            entry.state,
            AssetResidencyState::GpuReady { version: gv, .. } if gv >= version
        ) {
            entry.state = AssetResidencyState::CpuReady { version };
        }
        if entry.ref_count == 0 && entry.pin_count == 0 && entry.zero_ref_since_frame.is_none() {
            entry.zero_ref_since_frame = Some(now);
        }
    }

    pub fn on_gpu_event(&mut self, event: GpuResidencyEvent) {
        let now = self.current_frame;
        match event {
            GpuResidencyEvent::Ready {
                uid,
                kind,
                version,
                vram_bytes,
            } => {
                let entry = self.ensure_entry(uid, kind);
                if matches!(entry.state, AssetResidencyState::CpuReady {version: cv} | AssetResidencyState::GpuReady {version: cv, ..} if cv > version)
                {
                    return;
                }
                entry.gpu_failure = None;
                entry.gpu_bytes = vram_bytes;
                entry.last_active_frame = now;
                entry.state = AssetResidencyState::GpuReady {
                    version,
                    vram_bytes,
                };
                if entry.ref_count == 0
                    && entry.pin_count == 0
                    && entry.zero_ref_since_frame.is_none()
                {
                    entry.zero_ref_since_frame = Some(now);
                }
            }
            GpuResidencyEvent::Failed { uid, kind, message } => {
                let entry = self.ensure_entry(uid, kind);
                entry.gpu_failure = Some(message);
            }
            GpuResidencyEvent::Evicted { uid, kind } => {
                if let Some(entry) = self.entries.get_mut(&(uid, kind)) {
                    entry.gpu_bytes = 0;
                    if matches!(
                        entry.state,
                        AssetResidencyState::Evicting { .. } | AssetResidencyState::GpuReady { .. }
                    ) {
                        entry.state = AssetResidencyState::Unloaded;
                    }
                }
            }
        }
    }

    /// A terminal failure must reach the lease that initiated the read, even
    /// when an editor only received a UID and a platform error.
    pub fn fail_read(&mut self, uid: AssetUid, message: String) {
        for entry in self
            .entries
            .values_mut()
            .filter(|e| e.uid == uid && e.state.is_in_flight())
        {
            entry.state = AssetResidencyState::Failed {
                message: message.clone(),
                required: entry.required,
            };
        }
    }

    pub fn on_failed(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        message: String,
        required: bool,
    ) {
        let entry = self.ensure_entry(uid, kind);
        entry.required |= required;
        entry.state = AssetResidencyState::Failed {
            message,
            required: entry.required,
        };
    }

    fn apply_eviction(&mut self, key: (AssetUid, ResourceKind), frame_id: u64) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        let had_gpu = entry.gpu_bytes > 0 || entry.state.is_gpu_ready();
        entry.gpu_failure = None;
        entry.cpu_bytes = 0;
        entry.gpu_bytes = 0;
        entry.zero_ref_since_frame = None;
        entry.required = false;
        entry.state = if had_gpu {
            AssetResidencyState::Evicting {
                retire_after_frame: frame_id.saturating_add(DEFAULT_GPU_RETIRE_FRAMES),
            }
        } else {
            AssetResidencyState::Unloaded
        };
        self.pending_actions.push(LifecycleAction::EvictAsset {
            uid: key.0,
            kind: key.1,
        });
        true
    }

    #[allow(clippy::type_complexity)]
    fn evictable_candidates(
        &self,
        all: bool,
    ) -> Vec<((AssetUid, ResourceKind), u64, u64, u64, u64)> {
        let mut out = Vec::new();
        for (&key, entry) in &self.entries {
            if entry.ref_count > 0 || entry.pin_count > 0 || builtin_uids::is_builtin(key.0) {
                continue;
            }
            if matches!(
                entry.state,
                AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
            ) {
                continue;
            }
            let zero_since = entry
                .zero_ref_since_frame
                .unwrap_or(entry.last_active_frame);
            if !all && self.current_frame.saturating_sub(zero_since) < self.budget.grace_ttl_frames
            {
                continue;
            }
            out.push((
                key,
                entry.last_active_frame,
                zero_since,
                entry.cpu_bytes,
                entry.gpu_bytes,
            ));
        }
        out.sort_by_key(|&(key, last_active, zero_since, _, _)| (last_active, zero_since, key));
        out
    }

    /// Evaluates Grace TTL and Soft/Hard CPU & VRAM LRU budgets for `frame_id`.
    /// Returns evicted `(AssetUid, ResourceKind)` pairs and enqueues matching `LifecycleAction::EvictAsset`.
    pub fn pump_evictions(&mut self, frame_id: u64) -> Vec<(AssetUid, ResourceKind)> {
        self.current_frame = frame_id;
        let (mut total_cpu, mut total_vram) =
            self.entries.values().fold((0u64, 0u64), |(cpu, gpu), e| {
                (cpu + e.cpu_bytes, gpu + e.gpu_bytes)
            });
        // Under budget, unexpired entries cannot be evicted on this pass.
        // Avoid allocating and sorting the full grace-period population.
        let pressure = total_cpu > self.budget.soft_cpu_bytes.min(self.budget.hard_cpu_bytes)
            || total_vram > self.budget.soft_vram_bytes.min(self.budget.hard_vram_bytes);
        let candidates = self.evictable_candidates(pressure);
        if candidates.is_empty() {
            return Vec::new();
        }

        let max_per_frame = if self.budget.max_evictions_per_frame == 0 {
            usize::MAX
        } else {
            self.budget.max_evictions_per_frame
        };
        let mut evicted = Vec::new();

        for (key, _last_active, zero_since, cpu_b, gpu_b) in candidates {
            if evicted.len() >= max_per_frame {
                break;
            }
            let over_hard =
                total_vram > self.budget.hard_vram_bytes || total_cpu > self.budget.hard_cpu_bytes;
            let over_soft =
                total_vram > self.budget.soft_vram_bytes || total_cpu > self.budget.soft_cpu_bytes;
            let ttl_expired = frame_id.saturating_sub(zero_since) >= self.budget.grace_ttl_frames;

            if (over_hard || over_soft || ttl_expired) && self.apply_eviction(key, frame_id) {
                total_cpu = total_cpu.saturating_sub(cpu_b);
                total_vram = total_vram.saturating_sub(gpu_b);
                evicted.push(key);
            }
        }
        evicted
    }

    /// Immediately evicts all unreferenced, unpinned, non-builtin assets (e.g. on `load_scene`).
    pub fn evict_unused_now(&mut self, frame_id: u64) -> Vec<(AssetUid, ResourceKind)> {
        self.current_frame = frame_id;
        let candidates = self.evictable_candidates(true);
        let mut evicted = Vec::with_capacity(candidates.len());
        for (key, _, _, _, _) in candidates {
            if self.apply_eviction(key, frame_id) {
                evicted.push(key);
            }
        }
        evicted
    }

    pub fn drain_actions(&mut self) -> Vec<LifecycleAction> {
        std::mem::take(&mut self.pending_actions)
    }

    pub fn entry(&self, uid: AssetUid, kind: ResourceKind) -> Option<&AssetLifecycleEntry> {
        self.entries.get(&(uid, kind))
    }

    pub fn entries(&self) -> impl Iterator<Item = &AssetLifecycleEntry> {
        self.entries.values()
    }

    pub fn stats(&self) -> LifecycleStats {
        let mut out = LifecycleStats {
            total_entries: self.entries.len(),
            active_leases: self.active_leases.len(),
            ..Default::default()
        };
        for entry in self.entries.values() {
            out.cpu_bytes = out.cpu_bytes.saturating_add(entry.cpu_bytes);
            out.vram_bytes = out.vram_bytes.saturating_add(entry.gpu_bytes);
            if entry.ref_count == 0
                && entry.pin_count == 0
                && !builtin_uids::is_builtin(entry.uid)
                && !matches!(
                    entry.state,
                    AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
                )
            {
                out.grace_count += 1;
            }
            if matches!(entry.state, AssetResidencyState::Failed { .. })
                || (entry.gpu_refs > 0 && entry.gpu_failure.is_some())
            {
                out.failed_count += 1;
                if entry.required {
                    out.required_failed_count += 1;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{cooked::MeshAsset, uid::builtin_uids};

    #[test]
    fn cpu_sampling_alone_never_stages_geometry() {
        let uid = AssetUid::deterministic("test", "rig");
        let mut mgr = AssetLifecycleManager::default();
        let cpu = mgr.acquire_cpu_lease(uid, ResourceKind::Mesh, 1, true);
        mgr.on_cpu_ready(uid, ResourceKind::Mesh, 1, 32);
        assert!(mgr.pending_gpu_uploads(|_, _| true).is_empty());
        let gpu = mgr.acquire_lease(uid, ResourceKind::Mesh, 0, false);
        assert_eq!(
            mgr.pending_gpu_uploads(|_, _| true),
            vec![(uid, ResourceKind::Mesh)]
        );
        mgr.on_gpu_event(GpuResidencyEvent::Failed {
            uid,
            kind: ResourceKind::Mesh,
            message: "upload".into(),
        });
        assert!(mgr.pending_gpu_uploads(|_, _| true).is_empty());
        assert!(mgr.is_cpu_or_gpu_ready(uid, ResourceKind::Mesh));
        mgr.retry_failed(uid, ResourceKind::Mesh);
        assert_eq!(mgr.pending_gpu_uploads(|_, _| true).len(), 1);
        mgr.release_lease(gpu);
        assert!(mgr.pending_gpu_uploads(|_, _| true).is_empty());
        assert!(mgr.is_cpu_or_gpu_ready(uid, ResourceKind::Mesh));
        mgr.release_lease(cpu);
    }

    #[test]
    fn shared_failure_and_release_are_per_owner() {
        let mut mgr = AssetLifecycleManager::default();
        let key = (AssetUid::deterministic("test", "/hero"), ResourceKind::Mesh);
        mgr.preload_group("optional", &[key], 3, false);
        mgr.preload_group("needed", &[key], 0, true);
        assert_eq!(
            mgr.drain_actions(),
            vec![LifecycleAction::RequestLoad {
                ticket: 1,
                uid: key.0,
                kind: key.1,
                priority: 0,
                required: true,
            }]
        );
        mgr.on_failed(key.0, key.1, "offline".into(), true);
        assert_eq!(mgr.group_progress("optional").required_failed, 0);
        assert_eq!(mgr.group_progress("needed").required_failed, 1);
        mgr.release_group("needed");
        assert!(!mgr.entry(key.0, key.1).unwrap().required);
        mgr.preload_group("optional", &[key], 3, false);
        assert!(mgr.drain_actions().is_empty());
    }

    #[test]
    fn one_file_can_supply_cpu_and_fail_a_gpu_operation_independently() {
        let mut mgr = AssetLifecycleManager::default();
        let uid = AssetUid::deterministic("test", "pose");
        let data = [(uid, ResourceKind::Mesh)];
        let soft = SoftAssetRef::<MeshAsset>::new(uid);
        assert!(soft.status(&mgr, ResourceKind::Mesh).is_none());
        assert_eq!(mgr.entries().count(), 0);
        mgr.preload_cpu_group("pose", &data, 1, true);
        mgr.preload_group("draw", &data, 1, true);
        mgr.on_cpu_ready(uid, ResourceKind::Mesh, 2, 64);
        mgr.on_gpu_event(GpuResidencyEvent::Ready {
            uid,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 64,
        });
        assert!(!mgr.is_gpu_ready(uid, ResourceKind::Mesh));
        mgr.on_gpu_event(GpuResidencyEvent::Failed {
            uid,
            kind: ResourceKind::Mesh,
            message: "upload".into(),
        });
        assert!(mgr.group_progress("pose").is_cpu_ready());
        assert_eq!(mgr.group_progress("draw").required_failed, 1);
        mgr.release_group("draw");
        assert_eq!(soft.status(&mgr, ResourceKind::Mesh).unwrap().ref_count, 1);
    }

    #[test]
    fn soft_asset_ref_roundtrips_as_canonical_uid() {
        let uid = AssetUid::deterministic("test", "/assets/meshes/pillar");
        let soft: SoftAssetRef<MeshAsset> = SoftAssetRef::new(uid);
        let json = serde_json::to_string(&soft).unwrap();
        assert_eq!(json, format!("\"{}\"", uid.to_canonical()));
        let decoded: SoftAssetRef<MeshAsset> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, soft);
    }

    #[test]
    fn lease_ref_counting_grace_ttl_and_lru_budget_eviction() {
        let mut mgr = AssetLifecycleManager::new(AssetBudgetConfig {
            soft_vram_bytes: 100,
            hard_vram_bytes: 150,
            soft_cpu_bytes: 200,
            hard_cpu_bytes: 300,
            grace_ttl_frames: 10,
            max_evictions_per_frame: 4,
        });

        let a = AssetUid::deterministic("test", "/assets/tex/a");
        let b = AssetUid::deterministic("test", "/assets/tex/b");
        let c = AssetUid::deterministic("test", "/assets/tex/c");

        let la1 = mgr.acquire_lease(a, ResourceKind::Texture, 2, false);
        let la2 = mgr.acquire_lease(a, ResourceKind::Texture, 2, false);
        let lb = mgr.acquire_lease(b, ResourceKind::Texture, 2, false);
        let lc = mgr.acquire_lease(c, ResourceKind::Texture, 2, false);
        assert_ne!(la1.lease_id, la2.lease_id);
        assert_eq!(mgr.entry(a, ResourceKind::Texture).unwrap().ref_count, 2);

        mgr.on_cpu_ready(a, ResourceKind::Texture, 1, 20);
        mgr.on_gpu_event(GpuResidencyEvent::Ready {
            uid: a,
            kind: ResourceKind::Texture,
            version: 1,
            vram_bytes: 80,
        });
        mgr.on_cpu_ready(b, ResourceKind::Texture, 1, 20);
        mgr.on_gpu_event(GpuResidencyEvent::Ready {
            uid: b,
            kind: ResourceKind::Texture,
            version: 1,
            vram_bytes: 80,
        });
        mgr.on_cpu_ready(c, ResourceKind::Texture, 1, 20);
        mgr.on_gpu_event(GpuResidencyEvent::Ready {
            uid: c,
            kind: ResourceKind::Texture,
            version: 1,
            vram_bytes: 80,
        });

        mgr.release_lease(la1);
        assert_eq!(mgr.entry(a, ResourceKind::Texture).unwrap().ref_count, 1);
        assert!(mgr.pump_evictions(5).is_empty());

        mgr.set_frame(5);
        mgr.release_lease(la2);
        mgr.set_frame(6);
        mgr.release_lease(lb);
        let evicted = mgr.pump_evictions(7);
        assert_eq!(evicted.first(), Some(&(a, ResourceKind::Texture)));
        assert!(!evicted.contains(&(c, ResourceKind::Texture)));

        mgr.release_lease(lc);
        let evicted_ttl = mgr.pump_evictions(30);
        assert!(evicted_ttl.contains(&(c, ResourceKind::Texture)));
    }

    #[test]
    fn cancelling_inflight_on_zero_ref_and_required_failure_blocks_group_ready() {
        let mut mgr = AssetLifecycleManager::default();
        let req_uid = AssetUid::deterministic("test", "/assets/meshes/hero");
        let opt_uid = AssetUid::deterministic("test", "/assets/tex/detail");

        mgr.preload_group(
            "level_1",
            &[
                (req_uid, ResourceKind::Mesh),
                (opt_uid, ResourceKind::Texture),
            ],
            1,
            true,
        );
        let actions = mgr.drain_actions();
        assert_eq!(actions.len(), 2);

        mgr.on_queued(opt_uid, ResourceKind::Texture, 1, 10);
        mgr.on_failed(req_uid, ResourceKind::Mesh, "missing file".into(), true);
        let prog = mgr.group_progress("level_1");
        assert_eq!(prog.required_failed, 1);
        assert!(!prog.is_cpu_ready());
        assert!(!prog.is_gpu_ready());

        mgr.release_group("level_1");
        let cancel_actions = mgr.drain_actions();
        assert!(cancel_actions.contains(&LifecycleAction::CancelLoad {
            uid: opt_uid,
            kind: ResourceKind::Texture,
        }));
    }

    #[test]
    fn evict_unused_now_skips_pinned_and_builtins() {
        let mut mgr = AssetLifecycleManager::default();
        let builtin = builtin_uids::cube_mesh();
        let pinned = AssetUid::deterministic("test", "/assets/meshes/pinned");
        let temp = AssetUid::deterministic("test", "/assets/meshes/temp");

        let lb = mgr.acquire_lease(builtin, ResourceKind::Mesh, 0, true);
        let lp = mgr.acquire_lease(pinned, ResourceKind::Mesh, 1, false);
        let lt = mgr.acquire_lease(temp, ResourceKind::Mesh, 1, false);
        mgr.pin_asset(pinned, ResourceKind::Mesh);
        for u in [builtin, pinned, temp] {
            mgr.on_cpu_ready(u, ResourceKind::Mesh, 1, 64);
            mgr.on_gpu_event(GpuResidencyEvent::Ready {
                uid: u,
                kind: ResourceKind::Mesh,
                version: 1,
                vram_bytes: 128,
            });
        }
        mgr.release_lease(lb);
        mgr.release_lease(lp);
        mgr.release_lease(lt);

        let evicted = mgr.evict_unused_now(10);
        assert_eq!(evicted, vec![(temp, ResourceKind::Mesh)]);
    }
}
