//! Resolve only the slots present on selected meshes. Cache immutable dependency
//! graphs across entities, while keeping lease ownership with the consumer.
use super::*;
use crate::ecs::{Changed, Or, system::Local};
use crate::residency::AssetResidencyState;

#[derive(Default)]
pub(super) struct BindingInputs<'a> {
    authored: Option<&'a Arc<[MaterialOverride]>>,
    gameplay: &'a [MaterialOverride],
    // Compact models already resolved the palette in draw order.
    resolved: bool,
}

impl BindingInputs<'_> {
    fn slots(&self) -> &[MaterialOverride] {
        self.authored.map(|s| s.as_ref()).unwrap_or_default()
    }

    pub(super) fn resolve(
        &self,
        store: &AssetStore,
        mesh: AssetUid,
        palette: &[Option<AssetUid>],
        lod: u8,
    ) -> PreparedMesh {
        let geometry = store.get_mesh_by_uid(mesh);
        let materials = if self.resolved {
            palette.to_vec()
        } else {
            // A procedural geometry owns its slot names. Ignore any missing slots.
            geometry
                .as_ref()
                .map(|(_, m)| m.resolved_materials(self.slots(), self.gameplay, lod))
                .unwrap_or_default()
        };
        let mut assets = Vec::with_capacity(1 + materials.len());
        let mut versions = SmallVec::new();
        if !mesh.is_nil() {
            assets.push((mesh, ResourceKind::Mesh));
            versions.push(geometry.map_or(0, |(v, _)| v));
        }
        for &uid in materials.iter().flatten() {
            if assets.contains(&(uid, ResourceKind::Material)) {
                continue;
            }
            assets.push((uid, ResourceKind::Material));
            let data = store.get_material_by_uid(uid);
            versions.push(data.as_ref().map_or(0, |(v, _)| *v));
            if let Some((_, material)) = data {
                // Resolved materials already include their parent's parameters.
                // Material::dependencies also lists the parent, which isn't a texture.
                for &texture in material.textures.values().flatten() {
                    if !texture.is_nil() && !assets.contains(&(texture, ResourceKind::Texture)) {
                        assets.push((texture, ResourceKind::Texture));
                    }
                }
            }
        }
        PreparedMesh {
            mesh,
            resolved: self.resolved,
            authored: self.authored.cloned(),
            gameplay: self.gameplay.into(),
            lod,
            materials,
            assets,
            versions,
        }
    }
}

impl PreparedMesh {
    fn matches_inputs(
        &self,
        input: &BindingInputs<'_>,
        mesh: AssetUid,
        palette: &[Option<AssetUid>],
    ) -> bool {
        self.mesh == mesh
            && self.resolved == input.resolved
            && (!self.resolved || self.materials == palette)
            && self.authored.as_ref() == input.authored
            && self.gameplay.as_ref() == input.gameplay
    }

    fn versions_match(
        &self,
        store: &AssetStore,
        meshes_changed: bool,
        materials_changed: bool,
    ) -> bool {
        // Mesh streaming commonly advances only the geometry generation.
        // The mesh, when present, always owns the first version.
        if meshes_changed
            && !self.mesh.is_nil()
            && store
                .resident_version(ResourceKind::Mesh, self.mesh)
                .unwrap_or(0)
                != self.versions[0]
        {
            return false;
        }
        if !materials_changed {
            return true;
        }
        self.assets
            .iter()
            .filter(|(_, kind)| *kind == ResourceKind::Material)
            .zip(self.versions.iter().skip(usize::from(!self.mesh.is_nil())))
            .all(|(&(uid, kind), &v)| store.resident_version(kind, uid).unwrap_or(0) == v)
    }

    pub(super) fn ready(&self, lifecycle: &AssetLifecycleManager) -> bool {
        !self.mesh.is_nil()
            && self.assets.iter().all(|&(uid, kind)| match kind {
                ResourceKind::Material => lifecycle.is_cpu_or_gpu_ready(uid, kind),
                _ => lifecycle.is_gpu_ready(uid, kind),
            })
    }

    /// Check each dependency once. A CPU delivery satisfies material demand
    /// immediately, but cannot implicitly complete a mesh or texture upload.
    fn ready_or_refresh(
        &self,
        priority: u8,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) -> bool {
        let mut ready = !self.mesh.is_nil();
        for &(uid, kind) in &self.assets {
            let entry = lifecycle.entry(uid, kind);
            if let Some(entry) = entry {
                if entry.builtin || uid.is_nil() {
                    continue;
                }
                if entry.state.is_cpu_ready() {
                    ready &= kind == ResourceKind::Material || entry.state.is_gpu_ready();
                    continue;
                }
            } else if uid.is_nil() || crate::fileloader::uid::builtin_uids::is_builtin(uid) {
                continue;
            }
            if let Some(version) = store.resident_version(kind, uid) {
                lifecycle.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
                ready &= kind == ResourceKind::Material;
            } else {
                // A missing entry will be queued by the first lease. In-flight
                // and failed reads still accept CPU deliveries above.
                if entry.is_some_and(|e| {
                    matches!(
                        e.state,
                        AssetResidencyState::Unloaded | AssetResidencyState::Evicting { .. }
                    )
                }) {
                    lifecycle.request_reload(uid, kind, priority);
                }
                ready = false;
            }
        }
        ready
    }
}

// Every checked graph stays alive in its Job until commit. During this pass
// only CPU deliveries can advance readiness, and the first requester refreshes
// every dependency and holds its leases. Never cache across system runs.
struct DemandPass<'a> {
    store: &'a AssetStore,
    checked: &'a mut HashMap<usize, bool>,
}

impl DemandPass<'_> {
    fn check(
        &mut self,
        graph: &Arc<PreparedMesh>,
        priority: u8,
        lifecycle: &mut AssetLifecycleManager,
    ) -> bool {
        *self
            .checked
            .entry(Arc::as_ptr(graph) as usize)
            .or_insert_with(|| graph.ready_or_refresh(priority, self.store, lifecycle))
    }
}

fn hash_slots(slots: &[MaterialOverride], key: &mut DefaultHasher<'_>) {
    slots.len().hash(key);
    for item in slots {
        item.slot.hash(key);
        item.material.hash(key);
        item.lod.hash(key);
    }
}

struct MaterialPool<'a> {
    store: &'a AssetStore,
    generations: BindingCursor,
    graphs: &'a mut HashMap<u64, (Weak<PreparedMesh>, u64, u64)>,
}

impl MaterialPool<'_> {
    fn resolve(
        &mut self,
        input: &BindingInputs<'_>,
        mesh: AssetUid,
        palette: &[Option<AssetUid>],
        lod: u8,
        stats: &mut BindingStats,
    ) -> Arc<PreparedMesh> {
        let mut key = FixedHasher.build_hasher();
        mesh.hash(&mut key);
        input.resolved.hash(&mut key);
        palette.hash(&mut key);
        input.authored.map(Arc::as_ptr).hash(&mut key);
        hash_slots(input.gameplay, &mut key);
        let by_lod = input
            .slots()
            .iter()
            .chain(input.gameplay)
            .any(|value| value.lod.is_some());
        // Ordinary slots shared across several tiers have no LOD discriminator.
        let lod = if by_lod { lod } else { 0 };
        lod.hash(&mut key);
        let key = key.finish();
        let mesh_generation = self.generations.meshes;
        let material_generation = self.generations.materials;
        // Hashes select candidates only. Verify every input before sharing.
        let slot = self
            .graphs
            .entry(key)
            .or_insert_with(|| (Weak::new(), 0, 0));
        let (cached, meshes, materials) = &mut *slot;
        if let Some(graph) = cached.upgrade()
            && graph.lod == lod
            && graph.matches_inputs(input, mesh, palette)
            && ((*meshes == mesh_generation && *materials == material_generation)
                || graph.versions_match(
                    self.store,
                    *meshes != mesh_generation,
                    *materials != material_generation,
                ))
        {
            *meshes = mesh_generation;
            *materials = material_generation;
            return graph;
        }
        stats.materials_rebuilt += 1;
        let graph = Arc::new(input.resolve(self.store, mesh, palette, lod));
        *slot = (Arc::downgrade(&graph), mesh_generation, material_generation);
        graph
    }
}

fn leases_match(
    leases: &[AssetLease],
    desired: &[AssetKey],
    retained: Option<&PreparedMesh>,
) -> bool {
    // Keys are unique within a graph and within a tier's lease list.
    if leases.len() < desired.len() || (retained.is_none() && leases.len() != desired.len()) {
        return false;
    }
    // The usual case is an unchanged ordered list with no pending swap.
    if leases.len() == desired.len()
        && leases
            .iter()
            .zip(desired)
            .all(|(l, k)| (l.uid, l.kind) == *k)
    {
        return true;
    }
    desired
        .iter()
        .all(|k| leases.iter().any(|l| (l.uid, l.kind) == *k))
        && leases.iter().all(|l| {
            let key = (l.uid, l.kind);
            desired.contains(&key) || retained.is_some_and(|p| p.assets.contains(&key))
        })
}

fn acquire_asset(
    (uid, kind): AssetKey,
    priority: u8,
    lifecycle: &mut AssetLifecycleManager,
) -> AssetLease {
    if kind == ResourceKind::Material {
        lifecycle.acquire_cpu_lease(uid, kind, priority, false)
    } else {
        lifecycle.acquire_lease(uid, kind, priority, false)
    }
}

fn new_leases(
    desired: &[AssetKey],
    priority: u8,
    lifecycle: &mut AssetLifecycleManager,
    stats: &mut BindingStats,
) -> Vec<AssetLease> {
    stats.leases_acquired += desired.len();
    desired
        .iter()
        .map(|&key| acquire_asset(key, priority, lifecycle))
        .collect()
}

fn extend_leases(
    leases: &mut Vec<AssetLease>,
    desired: &[AssetKey],
    priority: u8,
    lifecycle: &mut AssetLifecycleManager,
    stats: &mut BindingStats,
) {
    // PreparedMesh::assets is already unique. Only compare against receipts
    // from the previous graph, never against the batch we just appended.
    let original = leases.len();
    for &(uid, kind) in desired {
        if !leases[..original]
            .iter()
            .any(|l| l.uid == uid && l.kind == kind)
        {
            stats.leases_acquired += 1;
            leases.push(acquire_asset((uid, kind), priority, lifecycle));
        }
    }
}

fn trim_leases(
    leases: &mut Vec<AssetLease>,
    desired: &[AssetKey],
    retained: Option<&PreparedMesh>,
    lifecycle: &mut AssetLifecycleManager,
    stats: &mut BindingStats,
) {
    leases.retain(|lease| {
        let key = (lease.uid, lease.kind);
        if desired.contains(&key) || retained.is_some_and(|b| b.assets.contains(&key)) {
            true
        } else {
            stats.leases_released += 1;
            lifecycle.release_lease(*lease);
            false
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn sync_tier_leases(
    node: &mut Mut<'_, LodLeases>,
    state: &LodState,
    job: &Job,
    targets: &mut super::super::demand::TargetChanges,
    previous: Option<&PreparedMesh>,
    pass: &mut DemandPass<'_>,
    lifecycle: &mut AssetLifecycleManager,
    stats: &mut BindingStats,
) -> (Option<bool>, Option<bool>) {
    let desired = job.desired.as_slice();
    let resolved = if job.manual {
        &[][..]
    } else {
        job.tiers.as_slice()
    };
    let mut target_ready = None;
    let mut entry_ready = None;
    for ((i, prepared), &(_, priority)) in resolved.iter().zip(desired) {
        let ready = pass.check(prepared, priority, lifecycle);
        if *i == job.entry {
            entry_ready = Some(ready);
        }
        if state.target_lod() == Some(*i) {
            target_ready = Some(ready);
        }
    }
    if node.leased_lods.is_empty() {
        for ((idx, graph), &(_, priority)) in resolved.iter().zip(desired) {
            if !graph.assets.is_empty() {
                let leases = new_leases(&graph.assets, priority, lifecycle, stats);
                node.leased_lods.push((*idx, leases));
            }
        }
        targets.after(node, state.target_lod());
        return (target_ready, entry_ready);
    }
    let awaiting = target_ready == Some(false);
    let active = state.active_lod();
    let keys = |idx| {
        resolved
            .iter()
            .find(|(i, _)| *i == idx)
            .map_or(&[][..], |(_, p)| p.assets.as_slice())
    };
    let retained = |idx| previous.filter(|_| awaiting && active == Some(idx));
    // Entry and prefetch tiers often survive a target switch unchanged.
    // Classify them once, including an outgoing tier held for a pending swap.
    let mut settled = SmallVec::<[u8; 4]>::new();
    for (idx, leases) in &node.leased_lods {
        if leases_match(leases, keys(*idx), retained(*idx)) {
            settled.push(*idx);
        }
    }
    let needs_trim = settled.len() != node.leased_lods.len();
    // Selection already recorded the old target when changing tiers. At the
    // same tier, a prefetch, upload or fallback may leave its keys unchanged.
    let update_target = job.retargeted
        || state
            .target_lod()
            .is_some_and(|idx| !settled.contains(&idx));
    if update_target && !job.retargeted {
        targets.before(node, state.target_lod());
    }

    // A ready target can take the outgoing tier's receipts and buffer. Keep
    // common materials/textures alive even when the two slot orders differ.
    // Never take from an entry, prefetch or fallback that is still wanted.
    let mut retired = SmallVec::<[AssetLease; 2]>::new();
    if needs_trim
        && target_ready == Some(true)
        && let Some(next) = state.target_lod()
        && !node.leased_lods.iter().any(|&(idx, _)| idx == next)
        && let Some(slot) = node.leased_lods.iter().position(|(idx, _)| {
            Some(*idx) == active && keys(*idx).is_empty() && retained(*idx).is_none()
        })
    {
        let desired = keys(next);
        let (idx, leases) = &mut node.leased_lods[slot];
        *idx = next;
        leases.retain(|lease| {
            if desired.contains(&(lease.uid, lease.kind)) {
                true
            } else {
                retired.push(*lease);
                false
            }
        });
    }

    // Acquire before releasing so a shared dependency never drops to zero.
    for ((idx, prepared), &(_, priority)) in resolved.iter().zip(desired) {
        if prepared.assets.is_empty() || settled.contains(idx) {
            continue;
        }
        if let Some(slot) = node.leased_lods.iter().position(|(i, _)| i == idx) {
            extend_leases(
                &mut node.leased_lods[slot].1,
                &prepared.assets,
                priority,
                lifecycle,
                stats,
            );
        } else {
            settled.push(*idx);
            let leases = new_leases(&prepared.assets, priority, lifecycle, stats);
            node.leased_lods.push((*idx, leases));
        }
    }
    if needs_trim {
        stats.leases_released += retired.len();
        for lease in retired {
            lifecycle.release_lease(lease);
        }
        node.leased_lods.retain(|(idx, leases)| {
            if !settled.contains(idx) {
                trim_leases(leases, keys(*idx), retained(*idx), lifecycle, stats);
            }
            !leases.is_empty()
        });
    }
    if update_target {
        targets.after(node, state.target_lod());
    }
    (target_ready, entry_ready)
}

fn report_ready(
    node: &mut Mut<LodLeases>,
    parent: Option<u32>,
    proxy: Option<u32>,
    groups: &mut GroupResidencyTable,
    ready: bool,
) {
    if let Some(id) = parent
        && node.reported_ready_as_child != ready
        && let Some(group) = groups.get_mut(id)
    {
        node.reported_ready_as_child = ready;
        group.ready_children = if ready {
            group.ready_children.saturating_add(1)
        } else {
            group.ready_children.saturating_sub(1)
        };
    }
    if let Some(id) = proxy
        && let Some(group) = groups.get_mut(id)
    {
        if node.reported_ready_as_proxy != ready {
            node.reported_ready_as_proxy = ready;
        }
        group.self_ready = ready;
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn material_demand(
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    store: Res<AssetStore>,
    mut lifecycle: ResMut<AssetLifecycleManager>,
    mut groups: Option<ResMut<GroupResidencyTable>>,
    descriptors: Option<Res<MeshDescriptors>>,
    mut checked: Local<HashMap<usize, bool>>,
    mut commands: Commands,
    activity: super::super::Activity,
    mut renderers: Query<(
        Option<&MeshRenderer>,
        Option<(
            &mut LodLeases,
            &LodState,
            Option<&HlodMember>,
            Option<&HlodProxy>,
        )>,
        Option<&InstanceMaterialOverrides>,
        Option<&MeshBinding>,
        Option<&mut CachedBindings>,
        Option<&mut EntityAssetLeases>,
    )>,
) {
    let work = &mut *work;
    let lifecycle = &mut *lifecycle;
    let stats = &mut *stats;
    checked.clear();
    let mut pass = DemandPass {
        store: &store,
        checked: &mut checked,
    };
    if work.detached.groups_changed() {
        work.detached.update_groups(groups.as_deref_mut());
    }
    let mut pool = MaterialPool {
        store: &store,
        generations: work.generations,
        graphs: &mut work.graphs,
    };
    // A renderer may be removed without despawning its owner. Release only
    // this consumer. Cell teardown has already drained despawned entities.
    for &entity in &work.removed {
        if let Ok((None, None, _, binding, cache, holder)) = renderers.get_mut(entity)
            && (holder.is_some() || cache.is_some() || binding.is_some())
        {
            if let Some(mut holder) = holder {
                trim_leases(&mut holder.leases, &[], None, lifecycle, stats);
            }
            commands
                .entity(entity)
                .remove::<(EntityAssetLeases, CachedBindings, MeshBinding)>();
        }
    }
    for job in &mut work.jobs {
        let Ok((renderer, mut node, gameplay, previous, cache, holder)) =
            renderers.get_mut(job.entity)
        else {
            continue;
        };
        let previous = previous.and_then(|p| p.0.as_deref());
        let cached = !job.tiers.is_empty() && job.meshes.is_empty();
        let missing = cache.is_none();
        if !cached {
            let table = descriptors.as_deref();
            let input = BindingInputs {
                resolved: false,
                authored: renderer.and_then(|r| table?.list(r)),
                gameplay: gameplay.map(|a| a.0.as_slice()).unwrap_or_default(),
            };
            for (&(idx, _), &mesh) in job.desired.iter().zip(&job.meshes) {
                // Only a complete mesh-only journal with unchanged renderer
                // inputs can reuse siblings of a newly delivered tier.
                let reuse = match job.reuse_tiers {
                    TierReuse::All => true,
                    TierReuse::None => false,
                    TierReuse::UnchangedMeshes => {
                        work.changed_assets.get(&(mesh, ResourceKind::Mesh))
                            != Some(&Invalidation::Payload)
                    }
                };
                if reuse
                    && let Some(graph) = cache.as_ref().and_then(|c| {
                        c.tiers
                            .iter()
                            .find(|(i, graph)| *i == idx && graph.mesh == mesh)
                    })
                {
                    job.tiers.push(graph.clone());
                    continue;
                }
                if let Some(renderer) = renderer
                    && table.is_some_and(|d| !d.geometry_only(renderer.handle()))
                {
                    // A model's explicit empty exception must survive the render
                    // queue's fallback to the geometry's default material.
                    let mut palette = SmallVec::<[Option<AssetUid>; 4]>::new();
                    let draw = descriptors
                        .as_deref()
                        .and_then(|table| table.resolve(renderer, idx, input.gameplay).ok());
                    let geometry = if let Some(draw) = draw {
                        palette.extend(draw.ranges.into_iter().map(|r| {
                            Some(r.material.unwrap_or_else(
                                crate::fileloader::uid::builtin_uids::default_material,
                            ))
                        }));
                        draw.geometry
                    } else {
                        AssetUid::NIL
                    };
                    let resolved = BindingInputs {
                        resolved: true,
                        ..Default::default()
                    };
                    let graph = pool.resolve(&resolved, geometry, &palette, idx, stats);
                    job.tiers.push((idx, graph));
                    continue;
                }
                let graph = pool.resolve(&input, mesh, &[], idx, stats);
                job.tiers.push((idx, graph));
            }
            if let Some(mut cache) = cache {
                if job.tiers.is_empty() && activity.active(job.entity) {
                    commands.entity(job.entity).remove::<CachedBindings>();
                } else if cache.tiers.len() != job.tiers.len()
                    || !cache
                        .tiers
                        .iter()
                        .zip(&job.tiers)
                        .all(|((i, p), (j, q))| i == j && Arc::ptr_eq(p, q))
                {
                    cache.tiers.clone_from(&job.tiers);
                    cache.meshes = MeshKeys::new(&job.tiers, previous);
                }
            }
        }
        let add_cache = missing && !job.tiers.is_empty();
        let create_cache = || CachedBindings {
            tiers: job.tiers.clone(),
            meshes: MeshKeys::new(&job.tiers, previous),
        };
        if let Some((node, state, member, rep)) = node.as_mut() {
            let parent = member.map(|m| m.0);
            let proxy = rep.map(|m| m.0);
            let (ready, entry_ready) = sync_tier_leases(
                node,
                state,
                job,
                &mut work.targets,
                previous,
                &mut pass,
                lifecycle,
                stats,
            );
            job.checked = ready.map(|ready| (lifecycle.readiness_revision(), ready));
            if (proxy.is_some() || parent.is_some())
                && let Some(groups) = groups.as_mut()
            {
                let ready = entry_ready.unwrap_or_else(|| {
                    job.manual
                        && job
                            .tiers
                            .iter()
                            .any(|(idx, p)| *idx == job.entry && p.ready(lifecycle))
                });
                if (parent.is_some() && node.reported_ready_as_child != ready)
                    || proxy.is_some_and(|id| {
                        node.reported_ready_as_proxy != ready
                            || groups.get(id).is_some_and(|g| g.self_ready != ready)
                    })
                {
                    report_ready(node, parent, proxy, groups, ready);
                }
            }
            if holder.is_none() {
                if add_cache {
                    commands.entity(job.entity).insert(create_cache());
                }
                continue;
            }
        }

        // OnDemand display may consume another owner's ready graph, but must
        // never acquire an implicit lease. A promoted LOD also drops fixed leases.
        let request = job.tiers.first().filter(|_| !job.manual && node.is_none());
        let desired = request.map_or(&[][..], |(_, p)| p.assets.as_slice());
        let priority = job.desired.first().map_or(PRIORITY_NORMAL, |p| p.1);
        let ready = request.map(|(_, p)| pass.check(p, priority, lifecycle));
        if node.is_none() {
            job.checked = ready.map(|ready| (lifecycle.readiness_revision(), ready));
        }
        if let Some(mut holder) = holder {
            // A fixed holder can be edited independently of the renderer.
            // Validate its keys before deciding whether the outgoing graph
            // needs a second readiness check.
            if !leases_match(&holder.leases, desired, None) {
                let retained = previous
                    .filter(|p| ready == Some(false) && !desired.is_empty() && p.ready(lifecycle));
                if retained.is_none() || !leases_match(&holder.leases, desired, retained) {
                    if !holder.is_changed() {
                        work.targets.before_fixed(&holder);
                    }
                    extend_leases(&mut holder.leases, desired, priority, lifecycle, stats);
                    trim_leases(&mut holder.leases, desired, retained, lifecycle, stats);
                }
            }
            // Suspend ownership in place. Policy changes while active and
            // actual component removal still retire obsolete storage.
            if holder.leases.is_empty() && (node.is_some() || activity.active(job.entity)) {
                commands.entity(job.entity).remove::<EntityAssetLeases>();
            }
        } else if !desired.is_empty() {
            let leases = new_leases(desired, priority, lifecycle, stats);
            let holder = EntityAssetLeases { leases };
            if add_cache {
                commands.entity(job.entity).insert((create_cache(), holder));
            } else {
                commands.entity(job.entity).insert(holder);
            }
            continue;
        }
        if add_cache {
            commands.entity(job.entity).insert(create_cache());
        }
    }
    // A component removal may also promote a tiered renderer to fixed demand.
    // Hold its old references until the replacement ownership is installed.
    stats.leases_released += work.detached.release(lifecycle);
}

#[derive(crate::ecs::system::SystemParam)]
pub(super) struct ChartChanges<'w, 's> {
    edited: Query<
        'w,
        's,
        Entity,
        (
            With<Lightmap>,
            Or<(
                Changed<Lightmap>,
                Changed<WorldTransform>,
                Changed<CachedBindings>,
                Changed<MeshRenderer>,
                Changed<AssetLoadMode>,
                Changed<StreamingActivity>,
            )>,
        ),
    >,
    charts: RemovedComponents<'w, 's, Lightmap>,
    transforms: RemovedComponents<'w, 's, WorldTransform>,
    caches: RemovedComponents<'w, 's, CachedBindings>,
    receipts: RemovedComponents<'w, 's, LightmapLease>,
    dirty: Local<'s, Vec<Entity>>,
}

/// Resolve only changed receivers. A shadow-only pass doesn't sample charts.
/// A late texture upload needs the distinct UID, not another receiver walk.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(super) fn lightmap_demand(
    mut work: ResMut<BindingWork>,
    store: Res<AssetStore>,
    mut lifecycle: ResMut<AssetLifecycleManager>,
    mut stats: ResMut<BindingStats>,
    mut commands: Commands,
    mut changes: ChartChanges,
    mut receivers: Query<
        (
            Entity,
            Option<(&Lightmap, &MeshRenderer, &CachedBindings)>,
            Option<&WorldTransform>,
            Option<&AssetLoadMode>,
            Option<&StreamingActivity>,
            Option<&mut LightmapLease>,
        ),
        crate::ecs::Or<(With<Lightmap>, With<LightmapLease>)>,
    >,
) {
    let kind = ResourceKind::Texture;
    let work = &mut *work;
    let dirty = &mut *changes.dirty;
    dirty.clear();
    if work.refresh || receivers.is_empty() {
        changes.charts.clear();
        changes.transforms.clear();
        changes.caches.clear();
        changes.receipts.clear();
    } else {
        let affected = |e: &Entity| receivers.contains(*e);
        dirty.extend(changes.charts.read().filter(affected));
        dirty.extend(changes.transforms.read().filter(affected));
        dirty.extend(changes.caches.read().filter(affected));
        dirty.extend(changes.receipts.read().filter(affected));
        dirty.extend(work.removed.iter().copied().filter(affected));
        dirty.extend(&changes.edited);
        dirty.sort_unstable();
        dirty.dedup();
    }
    let (mut all, mut edits) = if work.refresh {
        (Some(receivers.iter_mut()), None)
    } else {
        (None, Some(receivers.iter_many_mut(&*dirty).matched()))
    };
    while let Some((entity, receiver, transform, mode, activity, holder)) =
        if let Some(all) = &mut all {
            all.next()
        } else {
            edits.as_mut().unwrap().fetch_next()
        }
    {
        stats.lightmap_visited += 1;
        let active = activity.is_none_or(StreamingActivity::is_active);
        let wanted = receiver.and_then(|(map, renderer, cache)| {
            (active
                && !cache.tiers.is_empty()
                && mode != Some(&AssetLoadMode::OnDemand)
                && work.views.color(renderer.render_layer_mask)
                && !map.texture.is_nil()
                && map.applies_to(transform.copied().unwrap_or_default().matrix()))
            .then_some(map.texture)
        });
        let current = holder.as_ref().and_then(|v| v.0.map(|l| l.uid));
        if holder.is_some() && wanted.is_none() && (active || receiver.is_none()) {
            commands.entity(entity).remove::<LightmapLease>();
        }
        if current == wanted {
            continue;
        }
        let next = wanted.map(|uid| {
            stats.leases_acquired += 1;
            let count = work.lightmaps.entry(uid).or_default();
            if *count == 0
                && let Some(version) = store.resident_version(kind, uid)
            {
                lifecycle.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
            }
            *count += 1;
            lifecycle.acquire_lease(uid, kind, PRIORITY_HIGH, false)
        });
        if let Some(mut holder) = holder {
            if let Some(old) = std::mem::replace(&mut holder.0, next) {
                work.retire_lightmap(old.uid);
                lifecycle.release_lease(old);
                stats.leases_released += 1;
            }
        } else if next.is_some() {
            commands.entity(entity).insert(LightmapLease(next));
        }
    }
    let mut refresh = |uid| {
        if let Some(version) = store.resident_version(kind, uid) {
            lifecycle.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
        } else {
            lifecycle.request_reload(uid, kind, PRIORITY_HIGH);
        }
    };
    if work.refresh {
        for &uid in work.lightmaps.keys() {
            refresh(uid);
        }
    } else {
        for &(uid, changed_kind) in work.changed_assets.keys() {
            if changed_kind == kind && work.lightmaps.contains_key(&uid) {
                refresh(uid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::residency::GpuResidencyEvent;
    use crate::scene::assets::fallback_cube_mesh;

    #[test]
    fn default_material_controls_handoff_and_unused_slots_are_not_requested() {
        let store = AssetStore::default();
        let model = AssetUid::deterministic("mesh", "tower");
        let wall = AssetUid::deterministic("material", "wall");
        let missing = AssetUid::deterministic("material", "absent-slot");
        let mut mesh = fallback_cube_mesh();
        mesh.submeshes[0].default_material = Some(wall);
        store.upsert_mesh(model, Arc::new(mesh));
        let mut lifecycle = AssetLifecycleManager::default();
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: model,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        });
        let inputs = BindingInputs::default();
        assert!(
            !inputs.resolve(&store, model, &[], 0).ready(&lifecycle),
            "geometry alone cannot replace a working binding"
        );
        let missing_slot = [MaterialOverride {
            slot: "unused-slot".into(),
            material: missing,
            lod: None,
        }];
        let inputs = BindingInputs {
            gameplay: &missing_slot,
            ..Default::default()
        };
        let assets = inputs.resolve(&store, model, &[], 0).assets;
        assert!(assets.contains(&(wall, ResourceKind::Material)));
        assert!(!assets.contains(&(missing, ResourceKind::Material)));
    }

    #[test]
    fn cached_tier_releases_outgoing_receipts_only_when_the_target_arrives() {
        let mut world = World::new(crate::foundation::WorldId(24));
        let store = AssetStore::default();
        let mut lifecycle = AssetLifecycleManager::default();
        let near = AssetUid::deterministic("mesh", "pending-near");
        let far = AssetUid::deterministic("mesh", "retained-far");
        let kind = ResourceKind::Mesh;
        let model = AssetUid::deterministic("model", "cached-tiers");
        let wall = AssetUid::deterministic("material", "cached-wall");
        let mut geometry = fallback_cube_mesh();
        geometry.submeshes[0].default_material = Some(wall);
        let info = geometry.geometry_info();
        for mesh in [near, far] {
            store.upsert_mesh(mesh, Arc::new(geometry.clone()));
        }
        store.upsert_material(
            wall,
            Arc::new(crate::fileloader::cooked::ResolvedMaterialV2::default_standard_lit()),
        );
        let lod = crate::scene::LodSpec {
            lod_range: Some(100.),
            entry_lod: 1,
            hysteresis_ratio: 0.,
            preload_margin_ratio: 0.,
            levels: [20., 100.]
                .map(|threshold| crate::scene::components::LodLevelSpec { threshold })
                .to_vec(),
            ..Default::default()
        };
        let definition = crate::scene::components::MeshDefinition::from_geometries(
            "cached-tiers",
            1,
            model,
            &[near, far],
            Some(&lod),
            |_| Some(&info),
        )
        .unwrap();
        let entity = world.ecs.spawn_empty().id();
        crate::scene::streaming::install_source_model(
            &mut world.ecs,
            entity,
            &definition,
            MeshRendererSpec::new(model),
            None,
        )
        .unwrap();
        let ready = |uid| GpuResidencyEvent::Ready {
            uid,
            kind,
            version: 1,
            vram_bytes: 64,
        };
        let mut frame = |x, lifecycle: &mut AssetLifecycleManager, expected| {
            world
                .ecs
                .insert_resource(StreamingSources(smallvec::smallvec![([x, 0., 0.], 1.)]));
            step_lod_residency_and_cut(&mut world, &store, lifecycle);
            assert_eq!(
                world.ecs.get::<MeshBinding>(entity).unwrap().mesh_uid(),
                expected
            );
            let stats = world.ecs.resource::<BindingStats>();
            (stats.leases_acquired, stats.leases_released)
        };
        lifecycle.on_gpu_event(ready(far));
        // Each tier holds its own geometry and a receipt for the shared material.
        assert_eq!(frame(50., &mut lifecycle, Some(far)), (2, 0));
        assert_eq!(frame(10., &mut lifecycle, Some(far)), (2, 0));
        assert_eq!(lifecycle.entry(far, kind).unwrap().ref_count, 1);
        assert_eq!(lifecycle.entry(near, kind).unwrap().ref_count, 1);
        assert!(lifecycle.entry(model, kind).is_none());
        lifecycle.on_gpu_event(ready(near));
        assert_eq!(frame(10., &mut lifecycle, Some(near)), (0, 2));
        assert_eq!(lifecycle.entry(far, kind).unwrap().ref_count, 0);
        lifecycle.on_gpu_event(GpuResidencyEvent::Evicted { uid: near, kind });
        assert_eq!(frame(10., &mut lifecycle, None), (0, 0));
        lifecycle.on_gpu_event(ready(near));
        assert_eq!(frame(10., &mut lifecycle, Some(near)), (0, 0));
    }

    #[test]
    fn shared_graph_rechecks_gpu_eviction_without_reacquiring_or_leasing_on_demand() {
        let mut world = World::new(crate::foundation::WorldId(23));
        let store = AssetStore::default();
        let mut lifecycle = AssetLifecycleManager::default();
        let uid = AssetUid::deterministic("mesh", "shared-eviction");
        let kind = ResourceKind::Mesh;
        let mut mesh = fallback_cube_mesh();
        mesh.submeshes[0].default_material = None;
        store.upsert_mesh(uid, Arc::new(mesh));
        let a = world.ecs.spawn_empty().id();
        let b = world.ecs.spawn_empty().id();
        let manual = world.ecs.spawn(AssetLoadMode::OnDemand).id();
        for e in [a, b, manual] {
            MeshRenderer::install_geometry(&mut world.ecs, e, MeshRendererSpec::new(uid)).unwrap();
        }
        let uploaded = GpuResidencyEvent::Ready {
            uid,
            kind,
            version: 1,
            vram_bytes: 64,
        };
        for (event, visible, acquired) in [
            (uploaded.clone(), true, 2),
            (GpuResidencyEvent::Evicted { uid, kind }, false, 0),
            (uploaded, true, 0),
        ] {
            lifecycle.on_gpu_event(event);
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            for entity in [a, b, manual] {
                assert_eq!(
                    world.ecs.get::<MeshBinding>(entity).unwrap().is_visible(),
                    visible
                );
            }
            let stats = world.ecs.resource::<BindingStats>();
            assert_eq!(
                (stats.leases_acquired, stats.leases_released),
                (acquired, 0)
            );
            assert_eq!(lifecycle.entry(uid, kind).unwrap().gpu_refs, 2);
            assert!(world.ecs.get::<EntityAssetLeases>(manual).is_none());
            if !visible {
                assert_eq!(lifecycle.pending_gpu_uploads(|_, _| true), [(uid, kind)]);
            }
        }
    }
}
