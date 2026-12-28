//! Core value types for Layer 1 asset residency and lifecycle tracking.

use crate::fileloader::uid::{AssetUid, ResourceKind};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
};

/// A required-on-install field. Serialization is deliberately side-effect free.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent, bound = "")]
pub struct HardAssetRef<T>(pub SoftAssetRef<T>);

impl<T> HardAssetRef<T> {
    pub const fn new(uid: AssetUid) -> Self {
        Self(SoftAssetRef::new(uid))
    }
    pub fn uid(&self) -> AssetUid {
        self.0.uid
    }
}

impl<T> Copy for HardAssetRef<T> {}
impl<T> Clone for HardAssetRef<T> {
    fn clone(&self) -> Self {
        *self
    }
}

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

    /// A query cannot enqueue, pin or allocate a slot.
    pub fn status(
        self,
        lifecycle: &super::AssetLifecycleManager,
        kind: ResourceKind,
    ) -> Option<&AssetLifecycleEntry> {
        lifecycle.entry(self.uid, kind)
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
    /// Leases heavy render assets only when the entity is inside an active section and visible.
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
    // Immutable for the lifetime of the UID, including after a device reset.
    pub(crate) builtin: bool,
    pub ref_count: u32,
    pub gpu_refs: u32,
    // Set when the current CPU version is handed to the renderer.
    pub(crate) gpu_submitted: bool,
    // AssetStore keeps monotonically increasing versions across eviction.
    pub(crate) retired_version: u64,
    pub gpu_failure: Option<String>,
    pub required_refs: u32,
    pub pin_count: u32,
    pub state: AssetResidencyState,
    pub cpu_bytes: u64,
    pub gpu_bytes: u64,
    pub last_active_frame: u64,
    pub zero_ref_since_frame: Option<u64>,
    pub required: bool,
}

impl AssetLifecycleEntry {
    pub(super) fn new(uid: AssetUid, kind: ResourceKind, now: u64) -> Self {
        let builtin = crate::fileloader::uid::builtin_uids::is_builtin(uid);
        Self {
            uid,
            kind,
            builtin,
            ref_count: 0,
            gpu_refs: 0,
            gpu_submitted: false,
            retired_version: 0,
            gpu_failure: None,
            required_refs: 0,
            pin_count: 0,
            state: if builtin {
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
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuResidencyEvent {
    Failed {
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
        message: String,
    },
    Ready {
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
        vram_bytes: u64,
    },
    /// A renderer cache removed this specific payload. Its GPU object may
    /// still be in the frame-safe retire queue.
    RemovedVersion {
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
    },
    /// Unversioned invalidation for legacy hosts and explicit device events.
    Evicted { uid: AssetUid, kind: ResourceKind },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleAction {
    RequestLoad {
        /// Correlates the result with this lease request across cancellation and re-entry.
        ticket: u64,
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
