//! Deterministic Layer 1 asset residency & lifecycle management: soft references,
//! ref-counted leases, preload groups, multi-stage residency tracking, Grace TTL,
//! and CPU/VRAM LRU budget eviction. Completely decoupled from scene/world logic.

pub mod budget;
mod eviction;
pub mod types;

pub use budget::AssetBudgetConfig;
pub use types::{
    AssetGroupProgress, AssetLease, AssetLifecycleEntry, AssetLoadMode, AssetResidencyState,
    GpuResidencyEvent, HardAssetRef, LifecycleAction, LifecycleStats, SoftAssetRef,
};

use crate::fileloader::uid::{AssetUid, ResourceKind, builtin_uids};
use crate::foundation::collections::{HashMap as IdMap, HashSet as IdSet};
use slotmap::{DefaultKey, Key, KeyData, SlotMap};
use std::collections::{HashMap, HashSet, VecDeque};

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

#[derive(Default, crate::ecs::Resource)]
pub struct AssetLifecycleManager {
    pub budget: AssetBudgetConfig,
    entries: IdMap<(AssetUid, ResourceKind), AssetLifecycleEntry>,
    // Dense recycled slots keep mass Cell teardown off the hash table. The
    // generation in each receipt makes releasing an old copy a no-op.
    active_leases: SlotMap<DefaultKey, LeaseOwner>,
    groups: HashMap<String, ActiveAssetGroup>,
    next_ticket: u64,
    material_revision: u64,
    readiness_revision: u64,
    recent_changes: VecDeque<(AssetUid, ResourceKind)>,
    upload_candidates: IdSet<(AssetUid, ResourceKind)>,
    eviction: eviction::EvictionQueue,
    // A queued upload may be skipped because its CPU payload was already
    // evicted. In that case there is no GPU object to acknowledge removal.
    retirements: VecDeque<(u64, AssetUid, ResourceKind)>,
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

    pub fn readiness_revision(&self) -> u64 {
        self.readiness_revision
    }

    /// Non-destructive per-consumer cursor. A scene that slept through a
    /// device reset or more than one history window must recheck its bindings.
    pub fn changes_since(
        &self,
        revision: u64,
    ) -> Option<impl Iterator<Item = (AssetUid, ResourceKind)> + '_> {
        let count = usize::try_from(self.readiness_revision.wrapping_sub(revision)).ok()?;
        let start = self.recent_changes.len().checked_sub(count)?;
        Some(self.recent_changes.range(start..).copied())
    }

    fn changed_asset(&mut self, uid: AssetUid, kind: ResourceKind) {
        const HISTORY: usize = 2048;
        if self.recent_changes.len() == HISTORY {
            self.recent_changes.pop_front();
        }
        self.recent_changes.push_back((uid, kind));
        self.readiness_revision = self.readiness_revision.wrapping_add(1);
    }

    fn invalidate_all(&mut self) {
        self.recent_changes.clear();
        self.readiness_revision = self.readiness_revision.wrapping_add(1);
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

    fn update_entry<T>(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        edit: impl FnOnce(&mut AssetLifecycleEntry) -> T,
    ) -> T {
        let now = self.current_frame;
        let entry = self
            .entries
            .entry((uid, kind))
            .or_insert_with(|| AssetLifecycleEntry::new(uid, kind, now));
        self.eviction.update(entry, edit)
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
        let key = if uid.is_nil() {
            DefaultKey::null()
        } else {
            self.active_leases.insert(LeaseOwner {
                key: (uid, kind),
                gpu,
                required,
            })
        };
        let lease = AssetLease {
            lease_id: key.data().as_ffi(),
            uid,
            kind,
        };
        if uid.is_nil() {
            return lease;
        }
        let now = self.current_frame;
        let entry = self
            .entries
            .entry((uid, kind))
            .or_insert_with(|| AssetLifecycleEntry::new(uid, kind, now));
        if entry.ref_count == 0 {
            self.eviction.acquire(entry);
            if kind == ResourceKind::Material {
                self.material_revision = self.material_revision.wrapping_add(1);
            }
        }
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

        let needs_load = !entry.builtin
            && (matches!(
                entry.state,
                AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
            ) || (entry.ref_count == 1
                && matches!(entry.state, AssetResidencyState::Failed { .. })));
        if needs_load {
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
                required: entry.required,
            });
        }
        if gpu && entry.gpu_refs == 1 {
            Self::update_upload(&mut self.upload_candidates, entry);
        }
        lease
    }

    /// Re-queues an already-leased asset whose GPU/CPU residency was evicted externally.
    pub fn retry_failed(&mut self, uid: AssetUid, kind: ResourceKind) {
        if let Some(entry) = self.entries.get_mut(&(uid, kind)) {
            let gpu_retry = entry.gpu_failure.take().is_some();
            if gpu_retry {
                entry.gpu_submitted = false;
            }
            if matches!(entry.state, AssetResidencyState::Failed { .. }) {
                self.eviction.acquire(entry);
                entry.state = AssetResidencyState::Unloaded;
                self.request_reload(uid, kind, 0);
            }
            self.changed_asset(uid, kind);
            self.refresh_upload(uid, kind);
        }
    }

    pub fn request_reload(&mut self, uid: AssetUid, kind: ResourceKind, priority: u8) {
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        if !entry.builtin
            && !uid.is_nil()
            && matches!(
                entry.state,
                AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
            )
        {
            let required = entry.required;
            let next_ticket = self.next_ticket.wrapping_add(1).max(1);
            entry.state = AssetResidencyState::Queued {
                priority,
                ticket: next_ticket,
            };
            self.eviction.release(entry);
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
        }) = self
            .active_leases
            .remove(KeyData::from_ffi(lease.lease_id).into())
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
        if gpu && entry.gpu_refs == 0 && entry.pin_count == 0 && !self.upload_candidates.is_empty()
        {
            self.upload_candidates.remove(&(uid, kind));
        }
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
            self.eviction.release(entry);
        }
    }

    pub fn pin_asset(&mut self, uid: AssetUid, kind: ResourceKind) {
        if uid.is_nil() {
            return;
        }
        let now = self.current_frame;
        self.update_entry(uid, kind, |entry| {
            entry.pin_count = entry.pin_count.saturating_add(1);
            entry.last_active_frame = now;
            entry.zero_ref_since_frame = None;
        });
        self.refresh_upload(uid, kind);
    }

    pub fn unpin_asset(&mut self, uid: AssetUid, kind: ResourceKind) {
        let now = self.current_frame;
        let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
            return;
        };
        self.eviction.update(entry, |entry| {
            if entry.pin_count == 0 {
                return;
            }
            entry.pin_count -= 1;
            entry.last_active_frame = now;
            if entry.ref_count == 0 && entry.pin_count == 0 {
                entry.zero_ref_since_frame = Some(now);
                if entry.state.is_in_flight() {
                    entry.state = AssetResidencyState::Unloaded;
                    self.pending_actions
                        .push(LifecycleAction::CancelLoad { uid, kind });
                }
            }
        });
        self.refresh_upload(uid, kind);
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
                    .get(KeyData::from_ffi(lease.lease_id).into())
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
        uid.is_nil()
            || self.entry(uid, kind).map_or_else(
                || builtin_uids::is_builtin(uid),
                |e| e.builtin || e.state.is_gpu_ready(),
            )
    }

    fn refresh_upload(&mut self, uid: AssetUid, kind: ResourceKind) {
        if let Some(entry) = self.entries.get(&(uid, kind)) {
            Self::update_upload(&mut self.upload_candidates, entry);
        }
    }

    fn update_upload(
        candidates: &mut IdSet<(AssetUid, ResourceKind)>,
        entry: &AssetLifecycleEntry,
    ) {
        if !matches!(
            entry.kind,
            ResourceKind::Mesh | ResourceKind::Texture | ResourceKind::Ibl
        ) || entry.uid.is_nil()
            || entry.builtin
        {
            return;
        }
        let key = (entry.uid, entry.kind);
        if (entry.gpu_refs > 0 || entry.pin_count > 0)
            && !entry.gpu_submitted
            && entry.gpu_failure.is_none()
            && matches!(entry.state, AssetResidencyState::CpuReady { .. })
        {
            candidates.insert(key);
        } else if !candidates.is_empty() {
            candidates.remove(&key);
        }
    }

    /// Consume each version once. A failed host-side handoff must call
    /// `cancel_gpu_uploads`; GPU receipts and replacement CPU versions re-arm it.
    pub fn pending_gpu_uploads(
        &mut self,
        is_cpu_resident: impl Fn(ResourceKind, AssetUid) -> bool,
    ) -> Vec<(AssetUid, ResourceKind)> {
        if self.upload_candidates.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.upload_candidates.len());
        self.upload_candidates.retain(|&(uid, kind)| {
            if !is_cpu_resident(kind, uid) {
                return true;
            }
            let entry = self.entries.get_mut(&(uid, kind)).unwrap();
            entry.gpu_submitted = true;
            out.push((uid, kind));
            false
        });
        out.sort_unstable();
        out
    }

    pub fn cancel_gpu_uploads(&mut self, batch: &[(AssetUid, ResourceKind)]) {
        for &(uid, kind) in batch {
            if let Some(e) = self.entries.get_mut(&(uid, kind)) {
                e.gpu_submitted = false;
                self.refresh_upload(uid, kind);
            }
        }
    }

    /// Device replacement is rare. Invalidate GPU-only state, keeping decoded
    /// versions so that leased assets can be restored without another read.
    pub(crate) fn reset_gpu_residency(
        &mut self,
        has_payload: impl Fn(ResourceKind, AssetUid) -> bool,
    ) {
        let mut restore = Vec::new();
        for (&key, e) in &mut self.entries {
            if e.builtin
                || !matches!(
                    key.1,
                    ResourceKind::Mesh | ResourceKind::Texture | ResourceKind::Ibl
                )
            {
                continue;
            }
            self.eviction.update(e, |e| {
                if let AssetResidencyState::GpuReady { version, .. } = e.state {
                    e.state = AssetResidencyState::CpuReady { version };
                }
                e.gpu_submitted = false;
                e.gpu_failure = None;
                e.gpu_bytes = 0;
                if let AssetResidencyState::CpuReady { version } = e.state
                    && !has_payload(key.1, key.0)
                {
                    e.retired_version = e.retired_version.max(version);
                    e.state = AssetResidencyState::Unloaded;
                    e.cpu_bytes = 0;
                    self.upload_candidates.remove(&key);
                }
                if e.ref_count > 0 || e.pin_count > 0 {
                    restore.push(key);
                }
            });
        }
        for (uid, kind) in restore {
            self.request_reload(uid, kind, 0);
            self.refresh_upload(uid, kind);
        }
        self.invalidate_all();
    }

    pub fn is_cpu_or_gpu_ready(&self, uid: AssetUid, kind: ResourceKind) -> bool {
        uid.is_nil()
            || self.entry(uid, kind).map_or_else(
                || builtin_uids::is_builtin(uid),
                |e| e.builtin || e.state.is_cpu_ready(),
            )
    }

    pub fn on_queued(&mut self, uid: AssetUid, kind: ResourceKind, priority: u8, ticket: u64) {
        self.update_entry(uid, kind, |entry| {
            entry.state = AssetResidencyState::Queued { priority, ticket }
        });
    }

    pub fn on_fetching(&mut self, uid: AssetUid, kind: ResourceKind, ticket: u64) {
        self.update_entry(uid, kind, |entry| {
            entry.state = AssetResidencyState::Fetching { ticket }
        });
    }

    pub fn on_decoded(&mut self, uid: AssetUid, kind: ResourceKind) {
        self.update_entry(uid, kind, |entry| {
            entry.state = AssetResidencyState::Decoded
        });
    }

    pub fn on_cpu_ready(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
        cpu_bytes: u64,
    ) {
        let now = self.current_frame;
        let changed = self.update_entry(uid, kind, |entry| {
            if entry.retired_version != 0 && version <= entry.retired_version {
                return false;
            }
            if matches!(entry.state, AssetResidencyState::CpuReady {version: v} |
                AssetResidencyState::GpuReady {version: v, ..} if v > version)
            {
                return false;
            }
            entry.cpu_bytes = cpu_bytes;
            entry.last_active_frame = now;
            if entry.ref_count == 0 && entry.pin_count == 0 {
                entry.zero_ref_since_frame.get_or_insert(now);
            }
            if matches!(entry.state, AssetResidencyState::CpuReady {version: v} |
                AssetResidencyState::GpuReady {version: v, ..} if v == version)
            {
                return false;
            }
            entry.gpu_failure = None;
            entry.gpu_submitted = false;
            entry.state = AssetResidencyState::CpuReady { version };
            true
        });
        if changed {
            if kind == ResourceKind::Material && self.entries[&(uid, kind)].ref_count > 0 {
                self.material_revision = self.material_revision.wrapping_add(1);
            }
            self.changed_asset(uid, kind);
            self.refresh_upload(uid, kind);
        }
    }

    pub fn on_gpu_event(&mut self, event: GpuResidencyEvent) {
        let now = self.current_frame;
        let (uid, kind) = match &event {
            GpuResidencyEvent::Ready { uid, kind, .. }
            | GpuResidencyEvent::Failed { uid, kind, .. }
            | GpuResidencyEvent::RemovedVersion { uid, kind, .. }
            | GpuResidencyEvent::Evicted { uid, kind } => (*uid, *kind),
        };
        // A lease can re-enter Queued before an old GPU receipt arrives.
        // In that window there is no current CPU version to compare against.
        if let GpuResidencyEvent::Ready { version, .. } | GpuResidencyEvent::Failed { version, .. } =
            &event
            && self
                .entries
                .get(&(uid, kind))
                .is_some_and(|e| e.retired_version != 0 && *version <= e.retired_version)
        {
            return;
        }
        match event {
            GpuResidencyEvent::Ready {
                uid,
                kind,
                version,
                vram_bytes,
            } => {
                let accepted = self.update_entry(uid, kind, |entry| {
                if matches!(entry.state, AssetResidencyState::CpuReady {version: cv} | AssetResidencyState::GpuReady {version: cv, ..} if cv > version)
                {
                    return false;
                }
                if matches!(entry.state, AssetResidencyState::Evicting { .. }) {
                    return false;
                }
                entry.gpu_submitted = false;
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
                    true
                });
                if !accepted {
                    return;
                }
                self.upload_candidates.remove(&(uid, kind));
            }
            GpuResidencyEvent::Failed {
                uid,
                kind,
                version,
                message,
            } => {
                // A delayed error must not invalidate a newer upload or a
                // successful receipt. Direct uploads can also precede CPU ready.
                let Some(entry) = self.entries.get_mut(&(uid, kind)) else {
                    return;
                };
                if matches!(
                    entry.state,
                    AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
                ) || matches!(entry.state, AssetResidencyState::CpuReady { version: current } if current > version)
                    || matches!(entry.state, AssetResidencyState::GpuReady { version: current, .. } if current >= version)
                {
                    return;
                }
                entry.gpu_failure = Some(message);
                entry.gpu_submitted = false;
                self.upload_candidates.remove(&(uid, kind));
            }
            GpuResidencyEvent::Evicted { .. } | GpuResidencyEvent::RemovedVersion { .. } => {
                if let Some(entry) = self.entries.get_mut(&(uid, kind)) {
                    if let GpuResidencyEvent::RemovedVersion { version, .. } = event {
                        match entry.state {
                            AssetResidencyState::GpuReady {
                                version: current, ..
                            } if current == version => {}
                            AssetResidencyState::Evicting { .. }
                                if version == entry.retired_version => {}
                            _ => return,
                        }
                    }
                    self.eviction.update(entry, |entry| {
                        entry.gpu_bytes = 0;
                        match entry.state {
                            AssetResidencyState::GpuReady { version, .. } => {
                                entry.state = AssetResidencyState::CpuReady { version };
                                Self::update_upload(&mut self.upload_candidates, entry);
                            }
                            AssetResidencyState::Evicting { .. } => {
                                entry.state = AssetResidencyState::Unloaded
                            }
                            _ => {}
                        }
                    });
                }
            }
        }
        self.changed_asset(uid, kind);
    }

    /// A terminal failure must reach the lease that initiated the read, even
    /// when an editor only received a UID and a platform error.
    pub fn fail_read(&mut self, uid: AssetUid, message: String) {
        self.invalidate_all();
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
        self.update_entry(uid, kind, |entry| {
            entry.required |= required;
            entry.gpu_submitted = false;
            entry.state = AssetResidencyState::Failed {
                message,
                required: entry.required,
            };
        });
        self.upload_candidates.remove(&(uid, kind));
        self.changed_asset(uid, kind);
    }

    /// A host can discard a map before replacing its World. Keep the old
    /// owners' receipts valid, but never let a new lease reuse a missing file.
    /// The next acquisition drives IO. Closing a session must not start a read.
    pub(crate) fn retire_cached_payload(&mut self, uid: AssetUid, kind: ResourceKind) {
        if self
            .entry(uid, kind)
            .is_some_and(|entry| !entry.builtin && entry.state.is_cpu_ready())
        {
            self.apply_evictions(&[(uid, kind)], self.current_frame);
        }
    }

    fn apply_evictions(&mut self, keys: &[(AssetUid, ResourceKind)], frame_id: u64) {
        for &key in keys {
            let entry = self.entries.get_mut(&key).expect("indexed residency");
            self.upload_candidates.remove(&key);
            self.eviction.update(entry, |entry| {
                if let AssetResidencyState::CpuReady { version }
                | AssetResidencyState::GpuReady { version, .. } = entry.state
                {
                    entry.retired_version = entry.retired_version.max(version);
                }
                let had_gpu =
                    entry.gpu_submitted || entry.gpu_bytes > 0 || entry.state.is_gpu_ready();
                entry.gpu_submitted = false;
                entry.gpu_failure = None;
                entry.cpu_bytes = 0;
                entry.gpu_bytes = 0;
                entry.zero_ref_since_frame = None;
                entry.required = entry.required_refs != 0;
                entry.state = if had_gpu {
                    AssetResidencyState::Evicting {
                        retire_after_frame: frame_id.saturating_add(DEFAULT_GPU_RETIRE_FRAMES),
                    }
                } else {
                    AssetResidencyState::Unloaded
                };
            });
            if let AssetResidencyState::Evicting { retire_after_frame } = entry.state {
                self.retirements
                    .push_back((retire_after_frame, key.0, key.1));
            }
            self.changed_asset(key.0, key.1);
            self.pending_actions.push(LifecycleAction::EvictAsset {
                uid: key.0,
                kind: key.1,
            });
        }
    }

    /// Select expired or over-budget assets in deterministic LRU order.
    pub fn pump_evictions(&mut self, frame_id: u64) -> Vec<(AssetUid, ResourceKind)> {
        self.current_frame = frame_id;
        // This settles only logical state. Actual GPU resources are owned by
        // the renderer's frame-safe queue. Never touch a reacquired entry.
        while let Some(&(deadline, uid, kind)) = self.retirements.front() {
            if deadline > frame_id {
                break;
            }
            self.retirements.pop_front();
            if let Some(entry) = self.entries.get_mut(&(uid, kind))
                && matches!(entry.state, AssetResidencyState::Evicting { retire_after_frame } if retire_after_frame == deadline)
            {
                entry.state = AssetResidencyState::Unloaded;
            }
        }
        let evicted = self.eviction.select(&self.entries, frame_id, self.budget);
        self.apply_evictions(&evicted, frame_id);
        evicted
    }

    /// Immediately evicts all unreferenced, unpinned, non-builtin assets (e.g. on `load_scene`).
    pub fn evict_unused_now(&mut self, frame_id: u64) -> Vec<(AssetUid, ResourceKind)> {
        self.current_frame = frame_id;
        let evicted = self.eviction.all();
        self.apply_evictions(&evicted, frame_id);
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
                && !entry.builtin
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
    fn change_window_is_independent_per_world_and_invalidates_on_overflow() {
        let mut mgr = AssetLifecycleManager::default();
        let key = (
            AssetUid::deterministic("test", "history"),
            ResourceKind::Mesh,
        );
        let revision = mgr.readiness_revision();
        mgr.on_cpu_ready(key.0, key.1, 1, 16);
        for _ in 0..2 {
            assert_eq!(
                mgr.changes_since(revision).unwrap().collect::<Vec<_>>(),
                [key]
            );
        }
        let latest = mgr.readiness_revision();
        mgr.on_cpu_ready(key.0, key.1, 1, 16);
        assert_eq!(mgr.changes_since(latest).unwrap().count(), 0);
        for version in 2..=2049 {
            mgr.on_cpu_ready(key.0, key.1, version, 16);
        }
        assert!(mgr.changes_since(revision).is_none());
        assert_eq!(mgr.changes_since(latest).unwrap().count(), 2048);
        let latest = mgr.readiness_revision();
        mgr.reset_gpu_residency(|_, _| true);
        assert!(mgr.changes_since(latest).is_none());
    }

    #[test]
    fn pending_uploads_are_consumed_until_receipt_or_version_change() {
        let uid = AssetUid::deterministic("test", "upload");
        let kind = ResourceKind::Texture;
        let mut mgr = AssetLifecycleManager::default();
        let a = mgr.acquire_lease(uid, kind, 1, true);
        mgr.on_cpu_ready(uid, kind, 1, 64);
        assert_eq!(mgr.pending_gpu_uploads(|_, _| true), [(uid, kind)]);
        let b = mgr.acquire_lease(uid, kind, 1, true);
        mgr.release_lease(a);
        mgr.on_cpu_ready(uid, kind, 1, 64);
        assert!(mgr.pending_gpu_uploads(|_, _| true).is_empty());
        mgr.on_cpu_ready(uid, kind, 2, 64);
        assert_eq!(mgr.pending_gpu_uploads(|_, _| true), [(uid, kind)]);
        let ready = |version| GpuResidencyEvent::Ready {
            uid,
            kind,
            version,
            vram_bytes: 32,
        };
        mgr.on_gpu_event(ready(1));
        assert!(!mgr.is_gpu_ready(uid, kind));
        assert!(
            mgr.pending_gpu_uploads(|_, _| panic!("still in flight"))
                .is_empty()
        );
        mgr.on_gpu_event(ready(2));
        assert!(mgr.is_gpu_ready(uid, kind));
        mgr.on_gpu_event(GpuResidencyEvent::Evicted { uid, kind });
        assert_eq!(mgr.pending_gpu_uploads(|_, _| true), [(uid, kind)]);
        mgr.release_lease(b);
        assert!(mgr.pending_gpu_uploads(|_, _| true).is_empty());
    }

    #[test]
    fn device_reset_reuses_decoded_mesh_and_refetches_discarded_pixels_once() {
        let mut mgr = AssetLifecycleManager::default();
        let mesh = (AssetUid::deterministic("reset", "mesh"), ResourceKind::Mesh);
        let image = (
            AssetUid::deterministic("reset", "image"),
            ResourceKind::Texture,
        );
        for (uid, kind) in [mesh, image] {
            mgr.acquire_lease(uid, kind, 1, true);
            mgr.on_cpu_ready(uid, kind, 1, 128);
            mgr.on_gpu_event(GpuResidencyEvent::Ready {
                uid,
                kind,
                version: 1,
                vram_bytes: 128,
            });
        }
        mgr.drain_actions();
        mgr.reset_gpu_residency(|_, uid| uid == mesh.0);
        assert!(
            matches!(&mgr.drain_actions()[..], [LifecycleAction::RequestLoad{uid,..}] if *uid == image.0)
        );
        let batch = mgr.pending_gpu_uploads(|_, _| true);
        assert_eq!(batch, [mesh]);
        mgr.cancel_gpu_uploads(&batch);
        assert_eq!(mgr.pending_gpu_uploads(|_, _| true), [mesh]);
        assert!(mgr.pending_gpu_uploads(|_, _| true).is_empty());
    }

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
            version: 1,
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
    fn material_revision_tracks_first_and_last_owner_and_cpu_replacement() {
        let mut mgr = AssetLifecycleManager::default();
        let uid = AssetUid::deterministic("test", "shared-material");
        let kind = ResourceKind::Material;
        mgr.on_cpu_ready(uid, kind, 1, 32);
        let a = mgr.acquire_cpu_lease(uid, kind, 1, false);
        let b = mgr.acquire_cpu_lease(uid, kind, 1, false);
        assert_eq!(mgr.material_revision(), 1);
        mgr.on_cpu_ready(uid, kind, 2, 32);
        mgr.release_lease(a);
        assert_eq!(mgr.material_revision(), 2);
        mgr.release_lease(b);
        assert_eq!(mgr.material_revision(), 3);
        assert!(mgr.drain_actions().is_empty());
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
            version: 1,
            message: "obsolete upload".into(),
        });
        assert_eq!(mgr.group_progress("draw").required_failed, 0);
        assert_eq!(mgr.pending_gpu_uploads(|_, _| true).len(), 1);
        mgr.on_gpu_event(GpuResidencyEvent::Failed {
            uid,
            kind: ResourceKind::Mesh,
            version: 2,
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
    fn stale_and_empty_receipts_cannot_release_reused_slots() {
        let mut mgr = AssetLifecycleManager::default();
        let a = AssetUid::deterministic("test", "recycled-geometry");
        let kind = ResourceKind::Mesh;
        let first = mgr.acquire_cpu_lease(a, kind, 1, false);
        mgr.release_lease(first);
        let second = mgr.acquire_lease(a, kind, 1, true);
        let empty = mgr.acquire_lease(AssetUid::NIL, kind, 1, true);
        mgr.release_lease(first);
        mgr.release_lease(empty);
        assert_ne!(first.lease_id, second.lease_id);
        let entry = mgr.entry(a, kind).unwrap();
        assert_eq!(
            (entry.ref_count, entry.gpu_refs, entry.required_refs),
            (1, 1, 1)
        );
        mgr.release_lease(second);
        assert_eq!(mgr.stats().active_leases, 0);
    }

    #[test]
    fn eviction_matches_full_lru_scan_across_residency_transitions() {
        let mut mgr = AssetLifecycleManager::default();
        let ids: Vec<_> = (0..57)
            .map(|i| AssetUid::deterministic("lru", &i.to_string()))
            .collect();
        let kind = ResourceKind::Texture;
        let mut leases = vec![None; ids.len()];
        let mut pinned = vec![false; ids.len()];
        let mut rng = 7_u32;
        for frame in 0..280 {
            mgr.set_frame(frame);
            if frame == 111 {
                mgr.reset_gpu_residency(|_, id| id.0[0] & 1 == 0);
            }
            for _ in 0..21 {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let i = rng as usize % ids.len();
                let uid = ids[i];
                match rng >> 29 {
                    0 => {
                        if let Some(token) = leases[i].take() {
                            mgr.release_lease(token);
                        } else {
                            leases[i] = Some(mgr.acquire_lease(uid, kind, 2, false));
                        }
                    }
                    1 => {
                        if pinned[i] {
                            mgr.unpin_asset(uid, kind);
                        } else {
                            mgr.pin_asset(uid, kind);
                        }
                        pinned[i] = !pinned[i];
                    }
                    2 => mgr.on_gpu_event(GpuResidencyEvent::Evicted { uid, kind }),
                    3 => mgr.on_gpu_event(GpuResidencyEvent::Ready {
                        uid,
                        kind,
                        version: frame,
                        vram_bytes: 11 + (rng % 30) as u64,
                    }),
                    4 => mgr.on_failed(uid, kind, "missing".into(), false),
                    5 => mgr.retry_failed(uid, kind),
                    _ => mgr.on_cpu_ready(uid, kind, frame, 1 + (rng % 32) as u64),
                }
            }
            let budget = AssetBudgetConfig {
                soft_cpu_bytes: if frame % 9 == 0 { 390 } else { 4096 },
                hard_cpu_bytes: 4096,
                soft_vram_bytes: if frame % 11 == 0 { 160 } else { 4096 },
                hard_vram_bytes: 4096,
                grace_ttl_frames: frame % 19,
                max_evictions_per_frame: (frame % 5) as usize,
            };
            mgr.set_budget(budget);
            let mut rows: Vec<_> = mgr
                .entries()
                .filter(|e| {
                    e.ref_count == 0
                        && e.pin_count == 0
                        && !e.builtin
                        && !matches!(
                            e.state,
                            AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
                        )
                })
                .collect();
            let since =
                |e: &AssetLifecycleEntry| e.zero_ref_since_frame.unwrap_or(e.last_active_frame);
            rows.sort_by_key(|e| (e.last_active_frame, since(e), e.uid, e.kind));
            let mut cpu: u64 = mgr.entries().map(|e| e.cpu_bytes).sum();
            let mut gpu: u64 = mgr.entries().map(|e| e.gpu_bytes).sum();
            let mut expected = Vec::new();
            for e in rows {
                if cpu > budget.soft_cpu_bytes
                    || gpu > budget.soft_vram_bytes
                    || frame.saturating_sub(since(e)) >= budget.grace_ttl_frames
                {
                    expected.push((e.uid, e.kind));
                    cpu -= e.cpu_bytes;
                    gpu -= e.gpu_bytes;
                    if expected.len() == budget.max_evictions_per_frame {
                        break;
                    }
                }
            }
            assert_eq!(mgr.pump_evictions(frame), expected, "frame {frame}");
            mgr.drain_actions();
        }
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
