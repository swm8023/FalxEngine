//! Per-World leases and two-phase publication. The shared cache is tied to
//! one AssetStore and one immutable set of native descriptions.
use super::{VolumeAsset, VolumeRegistry};
use crate::{
    fileloader::{
        uid::{AssetUid, ResourceKind as Kind, builtin_uids},
        world_format::CellId,
    },
    foundation::{Error, Result, ensure},
    residency::{AssetLease, AssetLifecycleManager, AssetResidencyState},
    scene::AssetStore,
    volume::CompiledTable,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

type Key = (AssetUid, Kind);
// The store revision distinguishes unsaved edits at the same authoring version.
type TableKey = Vec<(AssetUid, u32, u64)>;

pub struct VolumeCache {
    store: AssetStore,
    registry: VolumeRegistry,
    tables: Mutex<BTreeMap<TableKey, Vec<Weak<CompiledTable>>>>,
}

impl VolumeCache {
    pub fn new(store: AssetStore, registry: VolumeRegistry) -> Arc<Self> {
        Arc::new(Self {
            store,
            registry,
            tables: Mutex::default(),
        })
    }

    fn compile(
        &self,
        inputs: &Inputs,
        previous: Option<&CompiledTable>,
    ) -> Result<Arc<CompiledTable>> {
        let key = inputs
            .assets
            .iter()
            .map(|(&uid, asset)| {
                (
                    uid,
                    asset.source.version(),
                    inputs.versions[&(uid, asset.source.kind())],
                )
            })
            .collect::<TableKey>();
        let mut tables = self.tables.lock().unwrap();
        if let Some(bucket) = tables.get_mut(&key) {
            bucket.retain(|w| w.strong_count() != 0);
            let matched = match previous {
                None => bucket.iter().find_map(Weak::upgrade),
                Some(prev) => bucket
                    .iter()
                    .filter_map(Weak::upgrade)
                    .find(|table| {
                        table.layout_generation() == prev.layout_generation()
                            || !table.layout_matches(prev)
                    }),
            };
            if let Some(table) = matched {
                return Ok(table);
            }
        }
        let table = Arc::new(
            self.registry
                .compile_with_previous(inputs.assets.values().map(|a| &a.source), previous)?,
        );
        for (&uid, asset) in &inputs.assets {
            ensure(
                asset
                    .source
                    .references(&self.registry)
                    .into_iter()
                    .eq(asset.dependencies.keys().copied()),
                &format!(
                    "volume {uid} version {} dependencies do not match the mounted definitions",
                    asset.source.version()
                ),
            )?;
        }
        tables.retain(|_, bucket| {
            bucket.retain(|w| w.strong_count() != 0);
            !bucket.is_empty()
        });
        tables.entry(key).or_default().push(Arc::downgrade(&table));
        Ok(table)
    }
}

/// Use the runtime mount identity for each Cell instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeOwner {
    Root,
    Cell {
        instance: u64,
        cell: CellId,
    },
    Weather(String),
    CellWeather {
        instance: u64,
        cell: CellId,
        key: String,
    },
}

impl VolumeOwner {
    fn required(&self) -> bool {
        matches!(self, Self::Root | Self::Weather(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VolumeTicket(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeRevision(u64);

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeStatus {
    Pending,
    Ready,
    Failed(String),
}

#[derive(Default)]
struct Inputs {
    versions: BTreeMap<Key, u64>,
    assets: BTreeMap<AssetUid, Arc<VolumeAsset>>,
}

impl Inputs {
    fn merge(&mut self, other: &Self) -> Result<()> {
        for (&key, &revision) in &other.versions {
            if self
                .versions
                .insert(key, revision)
                .is_some_and(|old| old != revision)
            {
                return Err(Error(format!(
                    "inconsistent volume dependency revisions for {}",
                    key.0
                )));
            }
        }
        self.assets.extend(
            other
                .assets
                .iter()
                .map(|(&uid, asset)| (uid, asset.clone())),
        );
        Ok(())
    }
}

fn gpu(kind: Kind) -> bool {
    matches!(kind, Kind::Mesh | Kind::Texture | Kind::Ibl)
}

fn lease(
    store: &AssetStore,
    mgr: &mut AssetLifecycleManager,
    owner: &VolumeOwner,
    (uid, kind): Key,
) -> AssetLease {
    if !mgr.is_cpu_or_gpu_ready(uid, kind)
        && let Some(version) = store.resident_version(kind, uid)
    {
        mgr.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
    }
    let priority = u8::from(!owner.required());
    // Only the boot profile uses the launcher's required-file policy.
    // The World can retry a failed transition while keeping the old weather.
    let required = *owner == VolumeOwner::Root;
    if gpu(kind) {
        mgr.acquire_lease(uid, kind, priority, required)
    } else {
        mgr.acquire_cpu_lease(uid, kind, priority, required)
    }
}

fn ready_version(store: &AssetStore, mgr: &AssetLifecycleManager, (uid, kind): Key) -> Option<u64> {
    let entry = mgr.entry(uid, kind)?;
    let version = match entry.state {
        AssetResidencyState::GpuReady { version, .. } if entry.gpu_failure.is_none() => version,
        AssetResidencyState::CpuReady { version } if !gpu(kind) => version,
        _ => return None,
    };
    (builtin_uids::is_builtin(uid) || store.resident_version(kind, uid) == Some(version))
        .then_some(version)
}

struct Request {
    owner: VolumeOwner,
    profile: AssetUid,
    leases: BTreeMap<Key, AssetLease>,
    status: VolumeStatus,
    // Retain the last good closure until the replacement commits. This also
    // keeps its old resource handles alive if a reload fails halfway through.
    published: Option<Inputs>,
}

impl Request {
    fn poll(
        &mut self,
        store: &AssetStore,
        mgr: &mut AssetLifecycleManager,
    ) -> Result<Option<Inputs>> {
        let mut inputs = Inputs::default();
        let mut seen = BTreeSet::new();
        let mut queue = vec![(self.profile, Kind::VolumeProfile)];
        let mut failure = None;
        while let Some(key @ (uid, kind)) = queue.pop() {
            if !seen.insert(key) {
                continue;
            }
            if uid.is_nil() {
                return Err(Error(format!(
                    "profile {} has a nil dependency",
                    self.profile
                )));
            }
            self.leases
                .entry(key)
                .or_insert_with(|| lease(store, mgr, &self.owner, key));
            let entry = mgr.entry(uid, kind).unwrap();
            if let Some(error) = match &entry.state {
                AssetResidencyState::Failed { message, .. } => Some(message),
                _ => entry.gpu_failure.as_ref(),
            } {
                failure = Some(format!(
                    "profile {} dependency {uid} ({kind:?}): {error}",
                    self.profile
                ));
                continue;
            }
            if let Some(version) = ready_version(store, mgr, key) {
                inputs.versions.insert(key, version);
            } else if kind != Kind::Mesh || !entry.state.is_cpu_ready() {
                continue;
            }
            match kind {
                Kind::VolumeType | Kind::VolumeProfile => {
                    let Some((rev, asset)) = store.volume_by_uid(uid, kind) else {
                        return Ok(None);
                    };
                    if inputs.versions.get(&key) != Some(&rev) {
                        return Ok(None);
                    }
                    asset.validate()?;
                    if let Some(old) = self.published.as_ref().and_then(|set| set.assets.get(&uid))
                    {
                        ensure(
                            asset.source.version() >= old.source.version(),
                            &format!(
                                "stale volume {uid} version {}, active {}",
                                asset.source.version(),
                                old.source.version()
                            ),
                        )?;
                    }
                    queue.extend(asset.dependencies.iter().map(|(&id, &k)| (id, k)));
                    inputs.assets.insert(uid, asset);
                }
                Kind::Mesh => {
                    if let Some((_, mesh)) = store.get_mesh_by_uid(uid) {
                        queue.extend(
                            mesh.dependencies()
                                .into_iter()
                                .map(|id| (id, Kind::Material)),
                        );
                    }
                }
                Kind::Material => {
                    if let Some((_, mat)) = store.get_material_by_uid(uid) {
                        queue.extend(mat.dependencies().into_iter().map(|id| (id, Kind::Texture)));
                    }
                }
                Kind::AnimationGraph => {
                    if let Some((_, graph)) = store.get_animation_graph_by_uid(uid) {
                        queue.extend(graph.assets());
                    }
                }
                Kind::UiLayout => {
                    if let Some((_, ui)) = store.get_ui_layout_by_uid(uid) {
                        queue.extend(
                            ui.font_dependencies()
                                .into_iter()
                                .map(|id| (id, Kind::Font)),
                        );
                        queue.extend(
                            ui.texture_dependencies()
                                .into_iter()
                                .map(|id| (id, Kind::Texture)),
                        );
                    }
                }
                _ => {}
            }
        }
        self.leases.retain(|key, &mut held| {
            if seen.contains(key)
                || self
                    .published
                    .as_ref()
                    .is_some_and(|old| old.versions.contains_key(key))
            {
                return true;
            }
            mgr.release_lease(held);
            false
        });
        self.status = if let Some(message) = failure {
            VolumeStatus::Failed(message)
        } else if self
            .published
            .as_ref()
            .is_some_and(|old| old.versions == inputs.versions)
            && seen.len() == inputs.versions.len()
        {
            VolumeStatus::Ready
        } else {
            VolumeStatus::Pending
        };
        Ok((seen.len() == inputs.versions.len()).then_some(inputs))
    }

    fn publish(&mut self, inputs: Inputs, mgr: &mut AssetLifecycleManager) {
        self.leases.retain(|key, &mut held| {
            if inputs.versions.contains_key(key) {
                return true;
            }
            mgr.release_lease(held);
            false
        });
        self.published = Some(inputs);
        self.status = VolumeStatus::Ready;
    }
}

/// Programs are built from this exact table. Slot addresses are never
/// installed separately from the matching definitions and resource versions.
pub struct VolumeGeneration<P> {
    pub revision: VolumeRevision,
    pub table: Arc<CompiledTable>,
    pub programs: P,
    versions: BTreeMap<Key, u64>,
}

impl<P> VolumeGeneration<P> {
    pub fn version(&self, uid: AssetUid, kind: Kind) -> Option<u64> {
        self.versions.get(&(uid, kind)).copied()
    }

    /// Used by Evaluator::with_resources for this committed snapshot.
    pub fn resource_ready(&self, uid: AssetUid) -> bool {
        self.versions
            .range((uid, Kind::Scene)..)
            .next()
            .is_some_and(|(key, _)| key.0 == uid)
    }
}

impl VolumeRevision {
    pub fn get(self) -> u64 {
        self.0
    }
}

struct Pending<P> {
    generation: VolumeGeneration<P>,
    updates: BTreeMap<VolumeTicket, Inputs>,
}

/// One per World. Share the VolumeCache across Worlds using the same asset
/// store and native types. Call clear before dropping the owning World.
pub struct VolumeLoader<P> {
    cache: Arc<VolumeCache>,
    requests: BTreeMap<VolumeTicket, Request>,
    active: Option<VolumeGeneration<P>>,
    pending: Option<Pending<P>>,
    observed: Option<u64>,
    rebuild: bool,
}

impl<P> VolumeLoader<P> {
    pub fn new(cache: Arc<VolumeCache>) -> Self {
        Self {
            cache,
            requests: BTreeMap::new(),
            active: None,
            pending: None,
            observed: None,
            rebuild: true,
        }
    }

    pub fn active(&self) -> Option<&VolumeGeneration<P>> {
        self.active.as_ref()
    }

    pub fn status(&self, ticket: VolumeTicket) -> Option<&VolumeStatus> {
        self.requests.get(&ticket).map(|r| &r.status)
    }

    /// Root and target weather must have crossed the frame boundary. Local
    /// requests can still be pending, in which case the evaluator inherits lower values.
    pub fn required_ready(&self) -> bool {
        self.active.is_some()
            && !self.rebuild
            && self
                .requests
                .values()
                .all(|r| !r.owner.required() || r.status == VolumeStatus::Ready)
    }

    fn changed(&mut self) {
        self.pending = None;
        self.observed = None;
    }

    /// Rebuild dependent programs after a binding/layout change, even when
    /// the immutable table can be reused.
    pub fn invalidate(&mut self) {
        self.changed();
        self.rebuild = true;
    }

    pub fn replace_registry(&mut self, registry: VolumeRegistry) {
        self.cache = VolumeCache::new(self.cache.store.clone(), registry);
        self.invalidate();
    }

    pub fn prefetch(
        &mut self,
        owner: VolumeOwner,
        profile: AssetUid,
        mgr: &mut AssetLifecycleManager,
    ) -> Result<VolumeTicket> {
        ensure(!profile.is_nil(), "nil volume profile")?;
        let key = (profile, Kind::VolumeProfile);
        let held = lease(&self.cache.store, mgr, &owner, key);
        let ticket = VolumeTicket(next_id());
        self.requests.insert(
            ticket,
            Request {
                owner,
                profile,
                leases: BTreeMap::from([(key, held)]),
                published: None,
                status: VolumeStatus::Pending,
            },
        );
        self.changed();
        Ok(ticket)
    }

    pub fn retry(&mut self, ticket: VolumeTicket, mgr: &mut AssetLifecycleManager) -> bool {
        let Some(r) = self.requests.get_mut(&ticket) else {
            return false;
        };
        for &(uid, kind) in r.leases.keys() {
            mgr.retry_failed(uid, kind);
        }
        r.status = VolumeStatus::Pending;
        self.changed();
        true
    }

    pub fn release(&mut self, ticket: VolumeTicket, mgr: &mut AssetLifecycleManager) -> bool {
        let Some(request) = self.requests.remove(&ticket) else {
            return false;
        };
        for held in request.leases.into_values() {
            mgr.release_lease(held);
        }
        self.changed();
        true
    }

    pub fn unload(&mut self, owner: &VolumeOwner, mgr: &mut AssetLifecycleManager) {
        let tickets = self
            .requests
            .iter()
            .filter_map(|(&id, r)| {
                let child = match (owner, &r.owner) {
                    (
                        VolumeOwner::Cell { instance, cell },
                        VolumeOwner::CellWeather {
                            instance: i,
                            cell: c,
                            ..
                        },
                    ) => instance == i && cell == c,
                    (VolumeOwner::Weather(w), VolumeOwner::CellWeather { key, .. }) => w == key,
                    _ => false,
                };
                (r.owner == *owner || child).then_some(id)
            })
            .collect::<Vec<_>>();
        for id in tickets {
            self.release(id, mgr);
        }
    }

    pub fn clear(&mut self, mgr: &mut AssetLifecycleManager) {
        for request in std::mem::take(&mut self.requests).into_values() {
            for held in request.leases.into_values() {
                mgr.release_lease(held);
            }
        }
        self.active = None;
        self.invalidate();
    }

    fn dependencies_changed(&self, mgr: &AssetLifecycleManager) -> bool {
        let Some(rev) = self.observed else {
            return true;
        };
        mgr.changes_since(rev).is_none_or(|mut changes| {
            changes.any(|key| self.requests.values().any(|r| r.leases.contains_key(&key)))
        })
    }

    /// Resolve complete closures and stage a single coherent replacement.
    /// An incomplete local profile contributes nothing on first load. On
    /// reload, its previous immutable inputs remain available to other owners.
    pub fn prepare(
        &mut self,
        mgr: &mut AssetLifecycleManager,
        build: impl FnOnce(&CompiledTable) -> Result<P>,
    ) -> Result<Option<VolumeRevision>> {
        if !self.dependencies_changed(mgr) {
            self.observed = Some(mgr.readiness_revision());
            return Ok(self.pending.as_ref().map(|p| p.generation.revision));
        }
        self.pending = None;
        let mut inputs = Inputs::default();
        let mut updates = BTreeMap::new();
        let mut waiting_for_root = false;
        for (&id, request) in &mut self.requests {
            let current = request.poll(&self.cache.store, mgr).inspect_err(|e| {
                request.status = VolumeStatus::Failed(e.0.clone());
            })?;
            if let Some(next) = current {
                inputs.merge(&next)?;
                if request.status != VolumeStatus::Ready {
                    updates.insert(id, next);
                }
            } else if let Some(old) = &request.published {
                inputs.merge(old)?;
            } else if request.owner == VolumeOwner::Root {
                waiting_for_root = true;
            }
        }
        self.observed = Some(mgr.readiness_revision());
        if waiting_for_root && self.active.is_none() {
            return Ok(None);
        }
        if !self.rebuild
            && updates.is_empty()
            && self
                .active
                .as_ref()
                .is_some_and(|a| a.versions == inputs.versions)
        {
            return Ok(None);
        }
        let previous = self.active.as_ref().map(|a| a.table.as_ref());
        let (table, programs) = self
            .cache
            .compile(&inputs, previous)
            .and_then(|table| build(&table).map(|programs| (table, programs)))
            .inspect_err(|e| {
                for id in updates.keys() {
                    self.requests.get_mut(id).unwrap().status = VolumeStatus::Failed(e.0.clone());
                }
            })?;
        let revision = VolumeRevision(next_id());
        self.pending = Some(Pending {
            generation: VolumeGeneration {
                revision,
                table,
                programs,
                versions: inputs.versions,
            },
            updates,
        });
        Ok(Some(revision))
    }

    /// Call only at the frame boundary. Reject stale callbacks before
    /// touching the active programs or releasing any prior dependency.
    pub fn commit(
        &mut self,
        revision: VolumeRevision,
        mgr: &mut AssetLifecycleManager,
        invalidate: impl FnOnce(&VolumeGeneration<P>),
    ) -> bool {
        if self
            .pending
            .as_ref()
            .is_none_or(|p| p.generation.revision != revision)
        {
            return false;
        }
        let next = self.pending.take().unwrap();
        if self.dependencies_changed(mgr)
            || next.updates.values().any(|set| {
                set.versions
                    .iter()
                    .any(|(&key, &v)| ready_version(&self.cache.store, mgr, key) != Some(v))
            })
        {
            self.changed();
            return false;
        }
        for (ticket, inputs) in next.updates {
            self.requests.get_mut(&ticket).unwrap().publish(inputs, mgr);
        }
        self.rebuild = false;
        self.active = Some(next.generation);
        invalidate(self.active.as_ref().unwrap());
        true
    }
}
