//! Resolve only the slots present on selected meshes. Cache immutable dependency
//! graphs across entities, while keeping lease ownership with the consumer.
use super::*;
use crate::ecs::DetectChangesMut;

#[derive(Default)]
pub(super) struct BindingInputs<'a> {
    authored: Option<&'a Arc<[MaterialOverride]>>,
    gameplay: &'a [MaterialOverride],
}

impl BindingInputs<'_> {
    fn slots(&self) -> &[MaterialOverride] {
        self.authored.map(|s| s.as_ref()).unwrap_or_default()
    }

    pub(super) fn resolve(
        &self,
        store: &AssetStore,
        mesh: AssetUid,
        positional: &[Option<AssetUid>],
        lod: u8,
        lightmap: Option<Lightmap>,
    ) -> PreparedMesh {
        // Wait for the actual geometry before requesting a slot. Overrides for
        // absent geometry, including a retired LOD, cannot introduce demand.
        let geometry = store.get_mesh_by_uid(mesh);
        let materials = geometry
            .as_ref()
            .map(|(_, m)| m.resolved_materials(positional, self.slots(), self.gameplay, lod))
            .unwrap_or_default();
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
        if let Some(lm) = lightmap
            && !lm.texture.is_nil()
            && !assets.contains(&(lm.texture, ResourceKind::Texture))
        {
            assets.push((lm.texture, ResourceKind::Texture));
        }
        PreparedMesh {
            mesh,
            positional: positional.into(),
            authored: self.authored.cloned(),
            gameplay: self.gameplay.into(),
            lod,
            materials,
            lightmap: lightmap.map(Box::new),
            assets,
            versions,
        }
    }
}

impl PreparedMesh {
    fn versions_match(&self, store: &AssetStore) -> bool {
        self.assets
            .iter()
            .filter(|(_, kind)| matches!(kind, ResourceKind::Mesh | ResourceKind::Material))
            .zip(&self.versions)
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
            if uid.is_nil() || crate::fileloader::uid::builtin_uids::is_builtin(uid) {
                continue;
            }
            if let Some(entry) = lifecycle.entry(uid, kind)
                && entry.state.is_cpu_ready()
            {
                ready &= kind == ResourceKind::Material || entry.state.is_gpu_ready();
            } else if let Some(version) = store.resident_version(kind, uid) {
                lifecycle.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
                ready &= kind == ResourceKind::Material;
            } else {
                lifecycle.request_reload(uid, kind, priority);
                ready = false;
            }
        }
        ready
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

fn share_slots(
    pool: &mut HashMap<u64, Weak<[MaterialOverride]>>,
    slots: &mut Mut<AuthoredMaterialOverrides>,
) {
    let mut key = FixedHasher.build_hasher();
    hash_slots(&slots.0, &mut key);
    let key = key.finish();
    if let Some(existing) = pool.get(&key).and_then(Weak::upgrade)
        && existing == slots.0
    {
        if !Arc::ptr_eq(&existing, &slots.0) {
            // Only the allocation changes. Preserve the caller's change tick.
            slots.bypass_change_detection().0 = existing;
        }
    } else {
        pool.insert(key, Arc::downgrade(&slots.0));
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
        positional: &[Option<AssetUid>],
        lod: u8,
        lightmap: Option<Lightmap>,
        stats: &mut BindingStats,
    ) -> Arc<PreparedMesh> {
        let mut key = FixedHasher.build_hasher();
        mesh.hash(&mut key);
        positional.hash(&mut key);
        if let Some(lm) = lightmap {
            lm.texture.hash(&mut key);
            lm.uv_transform.map(f32::to_bits).hash(&mut key);
            lm.scale.to_bits().hash(&mut key);
            lm.baked_model.map(|m| m.map(f32::to_bits)).hash(&mut key);
        }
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
        if let Some((cached, meshes, materials)) = self.graphs.get_mut(&key)
            && let Some(graph) = cached.upgrade()
            && graph.mesh == mesh
            && graph.lod == lod
            && graph.lightmap.as_deref() == lightmap.as_ref()
            && graph.positional.as_ref() == positional
            && graph.authored.as_ref() == input.authored
            && graph.gameplay.as_ref() == input.gameplay
            && ((*meshes == mesh_generation && *materials == material_generation)
                || graph.versions_match(self.store))
        {
            *meshes = mesh_generation;
            *materials = material_generation;
            return graph;
        }
        stats.materials_rebuilt += 1;
        let graph = Arc::new(input.resolve(self.store, mesh, positional, lod, lightmap));
        self.graphs.insert(
            key,
            (Arc::downgrade(&graph), mesh_generation, material_generation),
        );
        graph
    }
}

fn leases_match(
    leases: &[AssetLease],
    desired: &[AssetKey],
    retained: Option<&PreparedMesh>,
) -> bool {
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

fn extend_leases(
    leases: &mut Vec<AssetLease>,
    desired: &[AssetKey],
    priority: u8,
    lifecycle: &mut AssetLifecycleManager,
    stats: &mut BindingStats,
) {
    for &(uid, kind) in desired {
        if !leases.iter().any(|l| l.uid == uid && l.kind == kind) {
            stats.leases_acquired += 1;
            leases.push(if kind == ResourceKind::Material {
                lifecycle.acquire_cpu_lease(uid, kind, priority, false)
            } else {
                lifecycle.acquire_lease(uid, kind, priority, false)
            });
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
    node: &mut Mut<'_, LodCutNode>,
    desired: &[(u8, u8)],
    resolved: &[(u8, Arc<PreparedMesh>)],
    target: Option<usize>,
    previous: Option<&PreparedMesh>,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
    stats: &mut BindingStats,
) -> (Option<bool>, Option<bool>) {
    let mut target_ready = None;
    let mut entry_ready = None;
    for ((i, prepared), &(_, priority)) in resolved.iter().zip(desired) {
        let ready = prepared.ready_or_refresh(priority, store, lifecycle);
        if *i == node.entry_lod {
            entry_ready = Some(ready);
        }
        if target == Some(*i as usize) {
            target_ready = Some(ready);
        }
    }
    let awaiting = target_ready == Some(false);
    let active = node.active_lod;
    let keys = |idx| {
        resolved
            .iter()
            .find(|(i, _)| *i == idx)
            .map_or(&[][..], |(_, p)| p.assets.as_slice())
    };
    let retained = |idx| previous.filter(|_| awaiting && active == Some(idx));
    if resolved
        .iter()
        .all(|(idx, p)| p.assets.is_empty() || node.leased_lods.iter().any(|(i, _)| i == idx))
        && node
            .leased_lods
            .iter()
            .all(|(idx, leases)| leases_match(leases, keys(*idx), retained(*idx)))
    {
        return (target_ready, entry_ready);
    }

    // Acquire before releasing so a shared dependency never drops to zero.
    for ((idx, prepared), &(_, priority)) in resolved.iter().zip(desired) {
        let slot = node
            .leased_lods
            .iter()
            .position(|(i, _)| i == idx)
            .unwrap_or_else(|| {
                node.leased_lods
                    .push((*idx, Vec::with_capacity(prepared.assets.len())));
                node.leased_lods.len() - 1
            });
        extend_leases(
            &mut node.leased_lods[slot].1,
            &prepared.assets,
            priority,
            lifecycle,
            stats,
        );
    }
    node.leased_lods.retain(|(idx, leases)| {
        trim_leases(leases, keys(*idx), retained(*idx), lifecycle, stats);
        !leases.is_empty()
    });
    (target_ready, entry_ready)
}

fn report_ready(node: &mut Mut<LodCutNode>, groups: &mut GroupResidencyTable, ready: bool) {
    if let Some(id) = node.parent_group_id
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
    if let Some(id) = node.represents_group
        && let Some(group) = groups.get_mut(id)
    {
        if node.reported_ready_as_proxy != ready {
            node.reported_ready_as_proxy = ready;
        }
        group.self_ready = ready;
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn material_demand(
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    store: Res<AssetStore>,
    mut lifecycle: ResMut<AssetLifecycleManager>,
    mut groups: Option<ResMut<GroupResidencyTable>>,
    mut commands: Commands,
    mut renderers: Query<(
        Option<&MeshRenderer>,
        Option<&mut LodCutNode>,
        Option<&mut AuthoredMaterialOverrides>,
        Option<&InstanceMaterialOverrides>,
        Option<&MeshBinding>,
        Option<&mut CachedBindings>,
        Option<&mut EntityAssetLeases>,
    )>,
) {
    let work = &mut *work;
    let lifecycle = &mut *lifecycle;
    let stats = &mut *stats;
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
        if let Ok((None, None, _, _, binding, cache, holder)) = renderers.get_mut(entity)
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
        let Ok((mr, mut node, mut authored, gameplay, previous, cache, holder)) =
            renderers.get_mut(job.entity)
        else {
            continue;
        };
        if let Some(a) = authored.as_mut()
            && a.is_changed()
        {
            share_slots(&mut work.slot_sets, a);
        }
        let input = BindingInputs {
            authored: authored.as_ref().map(|a| &a.0),
            gameplay: gameplay.map(|a| a.0.as_slice()).unwrap_or_default(),
        };
        let lightmap =
            mr.and_then(|m| m.lightmap.filter(|_| work.views.color(m.render_layer_mask)));
        for (&(idx, _), &mesh) in job.desired.iter().zip(&job.meshes) {
            if job.reuse_tiers
                && let Some(graph) = cache
                    .as_ref()
                    .and_then(|c| c.tiers.iter().find(|(i, _)| *i == idx))
            {
                job.tiers.push(graph.clone());
                continue;
            }
            let tier = node.as_ref().and_then(|n| n.tiers.get(idx as usize));
            let inherited: SmallVec<[_; 4]>;
            let positional = if let Some(t) = tier
                && !t.use_renderer_materials
            {
                t.materials.as_ref()
            } else if let Some(m) = mr {
                inherited = m.materials.iter().map(|h| h.map(|v| v.uid)).collect();
                inherited.as_slice()
            } else {
                &[]
            };
            let graph = pool.resolve(&input, mesh, positional, idx, lightmap, stats);
            job.tiers.push((idx, graph));
        }
        let previous = previous.and_then(|p| p.0.as_deref());
        let add_cache = cache.is_none() && !job.tiers.is_empty();
        let create_cache = || CachedBindings {
            tiers: job.tiers.clone(),
            meshes: MeshKeys::new(&job.tiers, previous),
        };
        if let Some(mut cache) = cache {
            if job.tiers.is_empty() {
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
        if let Some(node) = node.as_mut() {
            let target = node.target_lod.map(usize::from);
            let leased = if job.manual {
                &[][..]
            } else {
                job.tiers.as_slice()
            };
            let (ready, entry_ready) = sync_tier_leases(
                node,
                &job.desired,
                leased,
                target,
                previous,
                &store,
                lifecycle,
                stats,
            );
            work.targets.after(node);
            job.checked = ready.map(|ready| (lifecycle.readiness_revision(), ready));
            if (node.represents_group.is_some() || node.parent_group_id.is_some())
                && let Some(groups) = groups.as_mut()
            {
                let ready = entry_ready.unwrap_or_else(|| {
                    job.manual
                        && job
                            .tiers
                            .iter()
                            .any(|(idx, p)| *idx == node.entry_lod && p.ready(lifecycle))
                });
                if (node.parent_group_id.is_some() && node.reported_ready_as_child != ready)
                    || node.represents_group.is_some_and(|id| {
                        node.reported_ready_as_proxy != ready
                            || groups.get(id).is_some_and(|g| g.self_ready != ready)
                    })
                {
                    report_ready(node, groups, ready);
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
        let ready = request.map(|(_, p)| p.ready_or_refresh(priority, &store, lifecycle));
        if node.is_none() {
            job.checked = ready.map(|ready| (lifecycle.readiness_revision(), ready));
        }
        let pending = ready == Some(false);
        let retained = previous.filter(|p| pending && !desired.is_empty() && p.ready(lifecycle));
        if let Some(mut holder) = holder {
            if !leases_match(&holder.leases, desired, retained) {
                extend_leases(&mut holder.leases, desired, priority, lifecycle, stats);
                trim_leases(&mut holder.leases, desired, retained, lifecycle, stats);
            }
            if holder.leases.is_empty() {
                commands.entity(job.entity).remove::<EntityAssetLeases>();
            }
        } else if !desired.is_empty() {
            let mut leases = Vec::with_capacity(desired.len());
            extend_leases(&mut leases, desired, priority, lifecycle, stats);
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
