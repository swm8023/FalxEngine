//! Deterministic Layer 1 asset lifecycle management: soft references, ref-counted leases,
//! asset groups, multi-stage residency tracking, Grace TTL, and CPU/VRAM LRU budget eviction.

use crate::fileloader::uid::{AssetUid, ResourceKind, builtin_uids};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
};

/// Typed weak/soft reference to a cooked asset.
/// Preserved for package discovery and analysis without forcing eager startup loading.
pub struct SoftAssetRef<T> {
    pub uid: AssetUid,
    _marker: PhantomData<fn() -> T>,
}

impl<T> SoftAssetRef<T> {
    pub const NIL: Self = Self {
        uid: AssetUid::NIL,
        _marker: PhantomData,
    };

    pub const fn new(uid: AssetUid) -> Self {
        Self {
            uid,
            _marker: PhantomData,
        }
    }

    pub fn is_nil(&self) -> bool {
        self.uid.is_nil()
    }
}

impl<T> Clone for SoftAssetRef<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for SoftAssetRef<T> {}
impl<T> Default for SoftAssetRef<T> {
    fn default() -> Self {
        Self::NIL
    }
}
impl<T> PartialEq for SoftAssetRef<T> {
    fn eq(&self, other: &Self) -> bool {
        self.uid == other.uid
    }
}
impl<T> Eq for SoftAssetRef<T> {}
impl<T> Hash for SoftAssetRef<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.uid.hash(state);
    }
}
impl<T> fmt::Debug for SoftAssetRef<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SoftAssetRef({})", self.uid)
    }
}
impl<T> Serialize for SoftAssetRef<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.uid.serialize(serializer)
    }
}
impl<'de, T> Deserialize<'de> for SoftAssetRef<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::new(AssetUid::deserialize(deserializer)?))
    }
}

#[derive(
    crate::ecs::Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AssetLoadMode {
    /// Leases heavy render assets only when the entity is inside an active streaming box and visible.
    #[default]
    Auto,
    /// Leases heavy render assets as soon as the owning section is mounted, even when hidden.
    AlwaysResident,
    /// Leases heavy render assets only when explicitly requested via `AssetGroup` or gameplay API.
    OnDemand,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AssetResidencyState {
    #[default]
    Unloaded,
    Queued {
        priority: u8,
        ticket: u64,
    },
    Fetching {
        ticket: u64,
    },
    Decoded,
    CpuReady {
        version: u64,
    },
    GpuReady {
        version: u64,
        vram_bytes: u64,
    },
    Evicting {
        retire_after_frame: u64,
    },
    Failed {
        message: String,
        required: bool,
    },
}

impl AssetResidencyState {
    pub fn is_cpu_ready(&self) -> bool {
        matches!(self, Self::CpuReady { .. } | Self::GpuReady { .. })
    }

    pub fn is_gpu_ready(&self) -> bool {
        matches!(self, Self::GpuReady { .. })
    }

    pub fn is_in_flight(&self) -> bool {
        matches!(self, Self::Queued { .. } | Self::Fetching { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AssetLease {
    pub lease_id: u64,
    pub uid: AssetUid,
    pub kind: ResourceKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetLifecycleEntry {
    pub uid: AssetUid,
    pub kind: ResourceKind,
    pub ref_count: u32,
    pub pin_count: u32,
    pub state: AssetResidencyState,
    pub cpu_bytes: u64,
    pub gpu_bytes: u64,
    pub last_active_frame: u64,
    pub zero_ref_since_frame: Option<u64>,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetBudgetConfig {
    pub soft_vram_bytes: u64,
    pub hard_vram_bytes: u64,
    pub soft_cpu_bytes: u64,
    pub hard_cpu_bytes: u64,
    pub grace_ttl_frames: u64,
    pub max_evictions_per_frame: usize,
}

impl Default for AssetBudgetConfig {
    fn default() -> Self {
        Self::pc_default()
    }
}

impl AssetBudgetConfig {
    pub const fn pc_default() -> Self {
        Self {
            soft_vram_bytes: 1536 * 1024 * 1024,
            hard_vram_bytes: 2048 * 1024 * 1024,
            soft_cpu_bytes: 1024 * 1024 * 1024,
            hard_cpu_bytes: 1536 * 1024 * 1024,
            grace_ttl_frames: 300,
            max_evictions_per_frame: 8,
        }
    }

    pub const fn web_default() -> Self {
        Self {
            soft_vram_bytes: 512 * 1024 * 1024,
            hard_vram_bytes: 768 * 1024 * 1024,
            soft_cpu_bytes: 256 * 1024 * 1024,
            hard_cpu_bytes: 384 * 1024 * 1024,
            grace_ttl_frames: 300,
            max_evictions_per_frame: 8,
        }
    }

    pub const fn android_default() -> Self {
        Self {
            soft_vram_bytes: 384 * 1024 * 1024,
            hard_vram_bytes: 512 * 1024 * 1024,
            soft_cpu_bytes: 256 * 1024 * 1024,
            hard_cpu_bytes: 384 * 1024 * 1024,
            grace_ttl_frames: 180,
            max_evictions_per_frame: 6,
        }
    }

    pub fn validate(&self) -> crate::foundation::Result<()> {
        crate::foundation::ensure(
            self.soft_vram_bytes <= self.hard_vram_bytes,
            "soft_vram_bytes must not exceed hard_vram_bytes",
        )?;
        crate::foundation::ensure(
            self.soft_cpu_bytes <= self.hard_cpu_bytes,
            "soft_cpu_bytes must not exceed hard_cpu_bytes",
        )?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuResidencyEvent {
    Ready {
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
        vram_bytes: u64,
    },
    Evicted {
        uid: AssetUid,
        kind: ResourceKind,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleAction {
    RequestLoad {
        uid: AssetUid,
        kind: ResourceKind,
        priority: u8,
        required: bool,
    },
    CancelLoad {
        uid: AssetUid,
        kind: ResourceKind,
    },
    EvictAsset {
        uid: AssetUid,
        kind: ResourceKind,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssetGroupProgress {
    pub total: usize,
    pub cpu_ready: usize,
    pub gpu_ready: usize,
    pub failed: usize,
    pub required_failed: usize,
}

impl AssetGroupProgress {
    pub fn is_cpu_ready(&self) -> bool {
        self.total == self.cpu_ready && self.required_failed == 0
    }

    pub fn is_gpu_ready(&self) -> bool {
        self.total == self.gpu_ready && self.required_failed == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LifecycleStats {
    pub total_entries: usize,
    pub active_leases: usize,
    pub cpu_bytes: u64,
    pub vram_bytes: u64,
    pub grace_count: usize,
    pub failed_count: usize,
    pub required_failed_count: usize,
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
    active_leases: HashMap<u64, (AssetUid, ResourceKind)>,
    groups: HashMap<String, ActiveAssetGroup>,
    next_lease_id: u64,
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
        self.active_leases.insert(lease_id, (uid, kind));
        let now = self.current_frame;
        let is_builtin = builtin_uids::is_builtin(uid);
        let entry = self.ensure_entry(uid, kind);
        entry.ref_count = entry.ref_count.saturating_add(1);
        entry.last_active_frame = now;
        entry.zero_ref_since_frame = None;
        entry.required |= required;

        let entry_required = entry.required;
        let needs_load = !is_builtin
            && matches!(
                entry.state,
                AssetResidencyState::Unloaded
                    | AssetResidencyState::Evicting { .. }
                    | AssetResidencyState::Failed { .. }
            );
        if needs_load {
            entry.state = AssetResidencyState::Queued {
                priority,
                ticket: 0,
            };
            self.pending_actions.push(LifecycleAction::RequestLoad {
                uid,
                kind,
                priority,
                required: entry_required,
            });
        }
        lease
    }

    /// Re-queues an already-leased asset whose GPU/CPU residency was evicted externally.
    pub fn request_reload(&mut self, uid: AssetUid, kind: ResourceKind, priority: u8) {
        if uid.is_nil() || builtin_uids::is_builtin(uid) {
            return;
        }
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        if matches!(
            entry.state,
            AssetResidencyState::Unloaded
                | AssetResidencyState::Evicting { .. }
                | AssetResidencyState::Failed { .. }
        ) {
            let required = entry.required;
            entry.state = AssetResidencyState::Queued {
                priority,
                ticket: 0,
            };
            self.pending_actions.push(LifecycleAction::RequestLoad {
                uid,
                kind,
                priority,
                required,
            });
        }
    }

    pub fn release_lease(&mut self, lease: AssetLease) {
        let Some((uid, kind)) = self.active_leases.remove(&lease.lease_id) else {
            return;
        };
        let now = self.current_frame;
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        entry.ref_count = entry.ref_count.saturating_sub(1);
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
        let key = name.into();
        self.release_group(&key);
        let mut seen = HashSet::new();
        let mut leases = Vec::with_capacity(assets.len());
        for &(uid, kind) in assets {
            if uid.is_nil() || !seen.insert((uid, kind)) {
                continue;
            }
            leases.push(self.acquire_lease(uid, kind, priority, required));
        }
        self.groups
            .insert(key, ActiveAssetGroup { leases, required });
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
                if entry.state.is_gpu_ready() {
                    out.gpu_ready += 1;
                }
                if let AssetResidencyState::Failed { required, .. } = &entry.state {
                    out.failed += 1;
                    if *required || group.required {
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
    /// CPU-resident in `store` but have not yet reached `GpuReady`, so the renderer can stage
    /// GPU uploads ahead of atomic Proxy/LOD swaps.
    pub fn pending_gpu_uploads(
        &self,
        store: &crate::scene::AssetStore,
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
            if entry.ref_count == 0 && entry.pin_count == 0 {
                continue;
            }
            if entry.state.is_gpu_ready()
                || matches!(
                    entry.state,
                    AssetResidencyState::Evicting { .. } | AssetResidencyState::Failed { .. }
                )
            {
                continue;
            }
            if store.is_resident(kind, uid) {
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

    pub fn on_cpu_ready(&mut self, uid: AssetUid, kind: ResourceKind, version: u64, cpu_bytes: u64) {
        let now = self.current_frame;
        let entry = self.ensure_entry(uid, kind);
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

    pub fn on_failed(&mut self, uid: AssetUid, kind: ResourceKind, message: String, required: bool) {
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

    fn evictable_candidates(&self) -> Vec<((AssetUid, ResourceKind), u64, u64, u64, u64)> {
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
            out.push((
                key,
                entry.last_active_frame,
                zero_since,
                entry.cpu_bytes,
                entry.gpu_bytes,
            ));
        }
        // Strict LRU order: oldest last_active_frame first, tie-break by zero_since then UID.
        out.sort_by_key(|&(key, last_active, zero_since, _, _)| (last_active, zero_since, key));
        out
    }

    /// Evaluates Grace TTL and Soft/Hard CPU & VRAM LRU budgets for `frame_id`.
    /// Returns evicted `(AssetUid, ResourceKind)` pairs and enqueues matching `LifecycleAction::EvictAsset`.
    pub fn pump_evictions(&mut self, frame_id: u64) -> Vec<(AssetUid, ResourceKind)> {
        self.current_frame = frame_id;
        let mut total_cpu: u64 = self.entries.values().map(|e| e.cpu_bytes).sum();
        let mut total_vram: u64 = self.entries.values().map(|e| e.gpu_bytes).sum();

        let candidates = self.evictable_candidates();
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
            let over_hard = total_vram > self.budget.hard_vram_bytes
                || total_cpu > self.budget.hard_cpu_bytes;
            let over_soft = total_vram > self.budget.soft_vram_bytes
                || total_cpu > self.budget.soft_cpu_bytes;
            let ttl_expired = frame_id.saturating_sub(zero_since) >= self.budget.grace_ttl_frames;

            if over_hard || over_soft || ttl_expired {
                if self.apply_eviction(key, frame_id) {
                    total_cpu = total_cpu.saturating_sub(cpu_b);
                    total_vram = total_vram.saturating_sub(gpu_b);
                    evicted.push(key);
                }
            }
        }
        evicted
    }

    /// Immediately evicts all unreferenced, unpinned, non-builtin assets (e.g. on `load_scene`).
    pub fn evict_unused_now(&mut self, frame_id: u64) -> Vec<(AssetUid, ResourceKind)> {
        self.current_frame = frame_id;
        let candidates = self.evictable_candidates();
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
            if let AssetResidencyState::Failed { required, .. } = &entry.state {
                out.failed_count += 1;
                if *required {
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

        // Releasing only one of two leases keeps ref_count == 1 (never evicted).
        mgr.release_lease(la1);
        assert_eq!(mgr.entry(a, ResourceKind::Texture).unwrap().ref_count, 1);
        assert!(mgr.pump_evictions(5).is_empty());

        // Release a at frame 5, then b at frame 6. Total VRAM = 240 > hard_vram (150),
        // so hard-budget LRU evicts oldest zero-ref asset `a` first without waiting TTL.
        mgr.set_frame(5);
        mgr.release_lease(la2);
        mgr.set_frame(6);
        mgr.release_lease(lb);
        let evicted = mgr.pump_evictions(7);
        assert_eq!(evicted.first(), Some(&(a, ResourceKind::Texture)));
        assert!(!evicted.contains(&(c, ResourceKind::Texture)));

        // Releasing remaining lease on c and waiting past grace TTL evicts c too.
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

        // Releasing group cancels in-flight queued texture.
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
