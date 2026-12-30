//! Tickets are scoped to the actual mount and source Entity (including its generation).
use super::{CompiledTable, VolumeCommands};
use crate::{
    ecs::Entity,
    environment::{
        WeatherState,
        render_params::{GlobalRenderSlots, PostProcessSlots},
    },
    fileloader::{uid::AssetUid, volume::*, world_format::CellId},
    foundation::Result,
    residency::AssetLifecycleManager,
    scene::{
        AssetStore, CellMembership, Volume, VolumeProfileBinding, VolumeShape, VolumeShapeKind,
        World,
    },
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Slots {
    pub post: PostProcessSlots,
    pub global: GlobalRenderSlots,
    pub defaults: Vec<super::Baseline>,
    pub animated: Vec<bool>,
}

impl Slots {
    fn new(table: &CompiledTable) -> Result<Self> {
        let mut animated = vec![false; table.layout.groups.len()];
        for profile in table.profiles.values() {
            for (&group, fields) in &profile.groups {
                animated[group] |= fields
                    .iter()
                    .flatten()
                    .any(|f| matches!(f, super::table::Input::Animated(_)));
            }
        }
        Ok(Self {
            animated,
            post: PostProcessSlots::new(table)?,
            global: GlobalRenderSlots::new(table)?,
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

pub(super) struct Assets {
    pub loader: VolumeLoader<Slots>,
    tickets: BTreeMap<TicketKey, Lease>,
}

impl Assets {
    pub fn new(store: &AssetStore) -> Self {
        Self {
            loader: VolumeLoader::new(store.volume_cache()),
            tickets: BTreeMap::new(),
        }
    }

    pub fn clear(&mut self, life: &mut AssetLifecycleManager) {
        self.loader.clear(life);
        self.tickets.clear();
    }

    pub fn sync(
        &mut self,
        world: &mut World,
        life: &mut AssetLifecycleManager,
        commands: &mut VolumeCommands,
        weather: &WeatherState,
        graph: &crate::binding::Graph,
        errors: &mut Vec<String>,
    ) {
        if let Some(registry) = commands.registry.take() {
            self.loader.replace_registry(registry);
        }
        let mut wanted = BTreeSet::new();
        let mut keys = BTreeSet::new();
        keys.extend(
            weather
                .weights()
                .iter()
                .chain(weather.target().iter())
                .map(|(k, _)| k),
        );
        if let Some((pending, _)) = &commands.pending {
            keys.extend(pending.iter().map(|(k, _)| k));
        }
        // Preloaded cells can request assets. Their influences stay inactive until activation.
        let mounts = world
            .mounted_cells()
            .map(|m| (m.id, m.instance))
            .collect::<BTreeMap<_, _>>();
        let mut rows = world.ecs.query::<(
            Entity,
            &Volume,
            Option<&VolumeShape>,
            &VolumeProfileBinding,
            Option<&CellMembership>,
        )>();
        for (e, volume, shape, profiles, membership) in rows.iter(&world.ecs) {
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
            for &key in &keys {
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
        if std::mem::take(&mut commands.retry) {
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
        match self.loader.prepare(life, |table| {
            if let Some(old) = &previous {
                graph.check_replacement(world, old, table)?;
            }
            Slots::new(table)
        }) {
            Ok(Some(rev)) => {
                self.loader.commit(rev, life, |_| {});
            }
            Ok(None) => {}
            Err(e) => errors.push(e.0),
        }
        for ((e, _), lease) in &self.tickets {
            if let Some(VolumeStatus::Failed(message)) = self.loader.status(lease.ticket) {
                errors.push(format!("Volume {e:?} {}: {message}", lease.uid));
            }
        }
    }
}
