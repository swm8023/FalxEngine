//! Tickets are scoped to the actual mount and source Entity (including its generation).
use super::{CompiledTable, VolumeCommands, VolumeConsumer};
use crate::{
    ecs::{
        Component, DetectChanges, EcsWorld, Entity, Ref, Tick, With,
        prelude::ContiguousRef,
        query::QueryState,
    },
    environment::WeatherState,
    fileloader::{uid::AssetUid, volume::*, world_format::CellId},
    foundation::Result,
    residency::AssetLifecycleManager,
    scene::{
        AssetStore, CellMembership, Volume, VolumeProfileBinding, VolumeShape, VolumeShapeKind,
        World,
    },
};
use smallvec::SmallVec;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Slots {
    pub defaults: Vec<super::Baseline>,
    pub animated: Vec<bool>,
}

impl Slots {
    fn new(table: &CompiledTable) -> Result<Self> {
        let animated = table.animated_groups().to_vec();
        Ok(Self {
            animated,
            defaults: table
                .layout
                .groups
                .iter()
                .map(|(name, _)| table.baseline(name))
                .collect::<Result<_>>()?,
        })
    }
}

type TicketKey = (Entity, Option<String>);
struct Lease {
    ticket: VolumeTicket,
    owner: VolumeOwner,
    uid: AssetUid,
}

type SyncRowQuery = QueryState<(
    Entity,
    &'static Volume,
    Option<&'static VolumeShape>,
    &'static VolumeProfileBinding,
    Option<&'static CellMembership>,
)>;

struct SyncQueries {
    volumes: QueryState<Ref<'static, Volume>>,
    shapes: QueryState<Ref<'static, VolumeShape>, With<Volume>>,
    bindings: QueryState<Ref<'static, VolumeProfileBinding>, With<Volume>>,
    memberships: QueryState<Ref<'static, CellMembership>, With<Volume>>,
    rows: SyncRowQuery,
    counts: [usize; 4],
}

impl SyncQueries {
    fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            volumes: ecs.query(),
            shapes: ecs.query_filtered(),
            bindings: ecs.query_filtered(),
            memberships: ecs.query_filtered(),
            rows: ecs.query(),
            counts: [0; 4],
        }
    }

    fn check_column<T: Component, F: crate::ecs::query::ArchetypeFilter>(
        query: &mut QueryState<Ref<'static, T>, F>,
        ecs: &EcsWorld,
        prev_count: &mut usize,
    ) -> bool {
        let mut count = 0usize;
        let mut changed = false;
        if let Ok(tables) = query.contiguous_iter(ecs) {
            for col in tables {
                let (values, ticks) = ContiguousRef::split(col);
                count += values.len();
                if !changed && ticks.summary_tick_is_changed() != Some(false) {
                    changed = true;
                }
            }
        } else {
            for item in query.iter(ecs) {
                count += 1;
                if !changed && item.is_changed() {
                    changed = true;
                }
            }
        }
        let diff = count != *prev_count;
        *prev_count = count;
        changed || diff
    }

    fn any_dirty(&mut self, ecs: &EcsWorld) -> bool {
        let mut dirty = false;
        dirty |= Self::check_column(&mut self.volumes, ecs, &mut self.counts[0]);
        dirty |= Self::check_column(&mut self.shapes, ecs, &mut self.counts[1]);
        dirty |= Self::check_column(&mut self.bindings, ecs, &mut self.counts[2]);
        dirty |= Self::check_column(&mut self.memberships, ecs, &mut self.counts[3]);
        dirty
    }
}

pub(super) struct Assets {
    pub loader: VolumeLoader<Slots>,
    tickets: BTreeMap<TicketKey, Lease>,
    queries: Option<SyncQueries>,
    initialized: bool,
    last_tick: Tick,
    mount_revision: u64,
    had_active: bool,
    watched_keys: Vec<(String, bool)>,
    failed_errors_revision: Option<u64>,
    cached_failed_errors: Vec<String>,
}

impl Assets {
    pub fn new(store: &AssetStore) -> Self {
        Self {
            loader: VolumeLoader::new(store.volume_cache()),
            tickets: BTreeMap::new(),
            queries: None,
            initialized: false,
            last_tick: Tick::new(0),
            mount_revision: 0,
            had_active: false,
            watched_keys: Vec::new(),
            failed_errors_revision: None,
            cached_failed_errors: Vec::new(),
        }
    }

    pub fn clear(&mut self, life: &mut AssetLifecycleManager) {
        self.loader.clear(life);
        self.tickets.clear();
        self.initialized = false;
        self.had_active = false;
        self.watched_keys.clear();
        self.failed_errors_revision = None;
        self.cached_failed_errors.clear();
    }

    fn collect_weather_keys<'a>(
        weather: &'a WeatherState,
        commands: &'a VolumeCommands,
        out: &mut SmallVec<[(&'a str, bool); 8]>,
    ) {
        out.clear();
        for (k, _) in weather.weights().iter().chain(weather.target().iter()) {
            out.push((k, weather.weights().get(k) > 0.));
        }
        if let Some((pending, _)) = &commands.pending {
            for (k, _) in pending.iter() {
                out.push((k, weather.weights().get(k) > 0.));
            }
        }
        out.sort_unstable_by(|a, b| a.0.cmp(b.0));
        out.dedup_by(|a, b| a.0 == b.0);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        world: &mut World,
        life: &mut AssetLifecycleManager,
        commands: &mut VolumeCommands,
        weather: &WeatherState,
        graph: &crate::binding::Graph,
        consumers: &[Box<dyn VolumeConsumer>],
        errors: &mut Vec<String>,
    ) {
        let registry_replaced = if let Some(registry) = commands.registry.take() {
            self.loader.replace_registry(registry);
            true
        } else {
            false
        };

        let mut keys = SmallVec::<[(&str, bool); 8]>::new();
        Self::collect_weather_keys(weather, commands, &mut keys);
        let keys_changed = keys.len() != self.watched_keys.len()
            || keys
                .iter()
                .zip(&self.watched_keys)
                .any(|(&(k, pos), (old_k, old_pos))| old_k != k || *old_pos != pos);

        let this_run = world.ecs.read_change_tick();
        let mount_rev = world.mount_revision();
        let is_active = self.loader.active().is_some();
        let queries = self
            .queries
            .get_or_insert_with(|| SyncQueries::new(&mut world.ecs));
        let ecs_dirty = world
            .ecs
            .last_change_tick_scope(self.last_tick, |ecs| queries.any_dirty(ecs));

        let tickets_dirty = !self.initialized
            || this_run == self.last_tick
            || mount_rev != self.mount_revision
            || is_active != self.had_active
            || keys_changed
            || ecs_dirty;

        self.last_tick = this_run;
        self.mount_revision = mount_rev;
        self.had_active = is_active;

        if tickets_dirty {
            self.initialized = true;
            if keys_changed {
                self.watched_keys.clear();
                self.watched_keys
                    .extend(keys.iter().map(|&(k, pos)| (k.to_owned(), pos)));
            }
            let mut wanted = BTreeSet::new();
            // Preloaded cells can request assets. Their influences stay inactive until activation.
            let mounts = world
                .mounted_cells()
                .map(|m| (m.id, m.instance))
                .collect::<BTreeMap<_, _>>();
            let queries = self.queries.as_mut().unwrap();
            for (e, volume, shape, profiles, membership) in queries.rows.iter(&world.ecs) {
                if !volume.enabled {
                    continue;
                }
                let cell = membership.map_or(CellId::PERSISTENT, |c| c.0);
                let instance = mounts.get(&cell).copied().unwrap_or(world.instance_id.0);
                // Match Record::volume_baseline when the author omitted the shape.
                let required = cell.is_persistent()
                    && shape.copied().unwrap_or_default().kind == VolumeShapeKind::Global;
                let mut add = |key: Option<&str>, uid: AssetUid| {
                    let address = (e, key.map(str::to_owned));
                    let owner = match (required, key) {
                        (true, None) => VolumeOwner::Root,
                        // Initial weather belongs to boot. A later transition must
                        // be retryable without putting the launcher back into boot.
                        (true, Some(k))
                            if weather.weights().get(k) > 0.
                                && (self.loader.active().is_none()
                                    || self
                                        .tickets
                                        .get(&address)
                                        .is_some_and(|old| old.owner == VolumeOwner::Root)) =>
                        {
                            VolumeOwner::Root
                        }
                        (true, Some(k)) => VolumeOwner::Weather(k.into()),
                        (false, None) => VolumeOwner::Cell { instance, cell },
                        (false, Some(k)) => VolumeOwner::CellWeather {
                            instance,
                            cell,
                            key: k.into(),
                        },
                    };
                    wanted.insert(address.clone());
                    if self
                        .tickets
                        .get(&address)
                        .is_some_and(|old| old.uid == uid && old.owner == owner)
                    {
                        return;
                    }
                    match self.loader.prefetch(owner.clone(), uid, life) {
                        Ok(ticket) => {
                            if let Some(old) =
                                self.tickets.insert(address, Lease { owner, ticket, uid })
                            {
                                self.loader.release(old.ticket, life);
                            }
                        }
                        Err(e) => errors.push(e.0),
                    }
                };
                if let Some(uid) = profiles.default_profile {
                    add(None, uid);
                }
                for &(key, _) in &keys {
                    if let Some(&uid) = profiles.weather.get(key) {
                        add(Some(key), uid);
                    }
                }
            }
            self.tickets.retain(|key, lease| {
                if wanted.contains(key) {
                    return true;
                }
                self.loader.release(lease.ticket, life);
                false
            });
        }
        drop(keys);

        let retried = std::mem::take(&mut commands.retry);
        if retried {
            for lease in self.tickets.values() {
                if matches!(
                    self.loader.status(lease.ticket),
                    Some(VolumeStatus::Failed(_))
                ) {
                    self.loader.retry(lease.ticket, life);
                }
            }
        }

        let previous = self.loader.active().map(|g| g.table.clone());
        let prepare_event = match self.loader.prepare(life, |table| {
            if let Some(old) = &previous {
                graph.check_replacement(world, old, table)?;
            }
            for consumer in consumers {
                consumer.validate_table(table)?;
            }
            Slots::new(table)
        }) {
            Ok(Some(rev)) => {
                self.loader.commit(rev, life, |_| {});
                true
            }
            Ok(None) => false,
            Err(e) => {
                errors.push(e.0);
                true
            }
        };

        let readiness = life.readiness_revision();
        if registry_replaced
            || tickets_dirty
            || retried
            || prepare_event
            || self.failed_errors_revision != Some(readiness)
        {
            self.cached_failed_errors.clear();
            for ((e, _), lease) in &self.tickets {
                if let Some(VolumeStatus::Failed(message)) = self.loader.status(lease.ticket) {
                    self.cached_failed_errors
                        .push(format!("Volume {e:?} {}: {message}", lease.uid));
                }
            }
            self.failed_errors_revision = Some(readiness);
        }
        errors.extend_from_slice(&self.cached_failed_errors);
    }
}
