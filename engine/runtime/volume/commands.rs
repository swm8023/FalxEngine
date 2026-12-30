//! Queued inputs. Gameplay can change these while reading the previous publication.
use super::{CompiledTable, Overrides, Slot, SlotValue, Value};
use crate::{
    ecs::{Entity, Resource, WorldInstanceId},
    environment::{WeatherState, WeatherWeights, WorldClock, normalize_hour},
    fileloader::volume::VolumeRegistry,
    foundation::{Error, Result, ViewId, ensure},
    scene::{EntityHandle, World},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VolumeTarget {
    World,
    Entity(EntityHandle),
    View(ViewId, EntityHandle),
}

impl VolumeTarget {
    pub(crate) fn valid(self, world: &World) -> bool {
        match self {
            Self::World => true,
            Self::Entity(h) => world.resolve_entity(h).is_some(),
            Self::View(view, h) => world.resolve_entity(h).is_some_and(|e| {
                world
                    .views
                    .iter()
                    .any(|v| v.id == view && v.cameras.contains(&e))
            }),
        }
    }
}

/// An optional module generation and behavior distinguish owners sharing an entity.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeHolder {
    pub generation: Option<u64>,
    pub behavior: Option<u64>,
    pub entity: Option<EntityHandle>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VolumeHandle(WorldInstanceId, u64);

struct Request {
    owner: VolumeHolder,
    target: VolumeTarget,
    key: String,
    priority: i32,
    weight: f32,
    groups: Vec<String>,
    light_scale: Option<f32>,
    // Stable names survive an unrelated Cell changing the table generation.
    fields: BTreeMap<(String, String), Value>,
}

#[derive(Resource)]
pub struct VolumeCommands {
    instance: WorldInstanceId,
    next: u64,
    requests: BTreeMap<u64, Request>,
    revoked: HashSet<u64>,
    table: Option<Arc<CompiledTable>>,
    dirty: bool,
    hour: Option<f64>,
    speed: Option<f64>,
    paused: Option<bool>,
    preview_dt: Option<f64>,
    weather: Option<(BTreeMap<String, f64>, f64)>,
    pub(super) pending: Option<(WeatherWeights, f64)>,
    pub(super) registry: Option<VolumeRegistry>,
    pub(super) retry: bool,
}

impl VolumeCommands {
    pub(crate) fn new(instance: WorldInstanceId) -> Self {
        Self {
            instance,
            next: 0,
            requests: Default::default(),
            revoked: Default::default(),
            table: None,
            dirty: false,
            hour: None,
            speed: None,
            paused: None,
            preview_dt: None,
            weather: None,
            pending: None,
            registry: None,
            retry: false,
        }
    }

    pub fn seek(&mut self, hour: f64) -> Result<()> {
        self.hour = Some(normalize_hour(hour)?);
        Ok(())
    }

    pub fn set_speed(&mut self, speed: f64) -> Result<()> {
        ensure(speed.is_finite(), "non-finite clock speed")?;
        self.speed = Some(speed);
        Ok(())
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = Some(paused);
    }

    /// Editor Worlds consume only explicit playback steps. Scrubbing uses seek.
    pub fn preview_step(&mut self, seconds: f64) -> Result<()> {
        ensure(seconds.is_finite() && seconds >= 0., "invalid preview step")?;
        self.preview_dt = Some(seconds);
        Ok(())
    }

    pub fn transition(&mut self, weights: BTreeMap<String, f64>, seconds: f64) -> Result<()> {
        ensure(
            seconds.is_finite() && seconds >= 0.,
            "invalid transition duration",
        )?;
        WeatherWeights::new("default", weights.clone())?;
        self.weather = Some((weights, seconds));
        Ok(())
    }

    pub fn retry_failed(&mut self) {
        self.retry = true;
    }

    /// Both a project-only registry and a complete registry including builtins are accepted.
    pub fn set_registry(&mut self, project: VolumeRegistry) -> Result<()> {
        let mut native = VolumeRegistry::builtins();
        for d in project.definitions {
            if !native.definitions.contains(&d) {
                native.definitions.push(d);
            }
        }
        for g in project.groups {
            if !native.groups.contains(&g) {
                native.groups.push(g);
            }
        }
        native.compile([])?;
        self.registry = Some(native);
        Ok(())
    }

    pub fn acquire(
        &mut self,
        owner: VolumeHolder,
        target: VolumeTarget,
        key: &str,
        priority: i32,
        weight: f32,
    ) -> Result<VolumeHandle> {
        let local = |h: EntityHandle| h.instance == self.instance;
        let valid = match target {
            VolumeTarget::World => true,
            VolumeTarget::Entity(h) | VolumeTarget::View(_, h) => local(h),
        };
        ensure(
            valid && owner.entity.is_none_or(local),
            "foreign Volume target or holder",
        )?;
        ensure(
            !key.trim().is_empty() && !self.requests.values().any(|r| r.key == key),
            "empty or duplicate volume override key",
        )?;
        ensure(
            !owner.generation.is_some_and(|g| self.revoked.contains(&g)),
            "revoked volume generation",
        )?;
        ensure(weight.is_finite(), "invalid override weight")?;
        self.next += 1;
        self.requests.insert(
            self.next,
            Request {
                owner,
                target,
                key: key.into(),
                priority,
                weight: weight.clamp(0., 1.),
                groups: Vec::new(),
                light_scale: None,
                fields: BTreeMap::new(),
            },
        );
        self.dirty = true;
        Ok(VolumeHandle(self.instance, self.next))
    }

    pub(crate) fn check_owner(
        &self,
        handle: VolumeHandle,
        owner: VolumeHolder,
        world: &World,
    ) -> Result<()> {
        ensure(
            handle.0 == self.instance
                && self.requests.get(&handle.1).is_some_and(|r| {
                    r.owner == owner
                        && r.target.valid(world)
                        && owner
                            .entity
                            .is_none_or(|h| world.resolve_entity(h).is_some())
                }),
            "foreign or expired volume handle",
        )
    }

    fn edit(&mut self, handle: VolumeHandle) -> Result<&mut Request> {
        ensure(self.instance == handle.0, "foreign volume handle")?;
        self.dirty = true;
        self.requests
            .get_mut(&handle.1)
            .ok_or_else(|| Error("expired volume handle".into()))
    }

    /// Subscribe an entity or view to an additional parameter group.
    pub fn request(&mut self, handle: VolumeHandle, group: &str) -> Result<()> {
        let request = self.edit(handle)?;
        if !request.groups.iter().any(|g| g == group) {
            request.groups.push(group.into());
        }
        Ok(())
    }

    pub fn set<T: SlotValue>(
        &mut self,
        handle: VolumeHandle,
        slot: Slot<T>,
        value: T,
    ) -> Result<()> {
        let table = self
            .table
            .as_ref()
            .ok_or_else(|| Error("no published volume table".into()))?;
        let field = table.field(slot)?;
        let value = value.into_value();
        field.validate_value(&value)?;
        let key = (
            table.layout.groups[slot.group.index].0.clone(),
            field.key.clone(),
        );
        self.request(handle, &key.0)?;
        self.edit(handle)?.fields.insert(key, value);
        Ok(())
    }

    /// A target-side factor, separate from the Volume source slot and the base Light.
    pub fn set_light_scale(&mut self, handle: VolumeHandle, scale: f32) -> Result<()> {
        ensure(scale.is_finite() && scale >= 0., "invalid light modulation")?;
        let request = self.edit(handle)?;
        ensure(
            matches!(request.target, VolumeTarget::Entity(_)),
            "light modulation requires an entity",
        )?;
        request.light_scale = Some(scale);
        Ok(())
    }

    pub fn set_weight(&mut self, handle: VolumeHandle, weight: f32) -> Result<()> {
        ensure(weight.is_finite(), "invalid override weight")?;
        self.edit(handle)?.weight = weight.clamp(0., 1.);
        Ok(())
    }

    pub fn release(&mut self, handle: VolumeHandle) -> bool {
        let removed = handle.0 == self.instance && self.requests.remove(&handle.1).is_some();
        self.dirty |= removed;
        removed
    }

    fn retain(&mut self, keep: impl Fn(&Request) -> bool) {
        let old = self.requests.len();
        self.requests.retain(|_, r| keep(r));
        self.dirty |= old != self.requests.len();
    }

    pub fn release_behavior(&mut self, owner: VolumeHolder) {
        self.retain(|r| r.owner != owner);
    }

    pub fn revoke_generation(&mut self, generation: u64) {
        self.revoked.insert(generation);
        self.retain(|r| r.owner.generation != Some(generation));
    }

    pub(super) fn retire(&mut self, generation: u64, custom: bool) -> bool {
        self.revoke_generation(generation);
        if custom {
            self.table = None;
            self.registry = None;
        }
        self.dirty || custom
    }

    pub(super) fn begin(
        &mut self,
        clock: &mut WorldClock,
        weather: &WeatherState,
        sim_dt: f64,
        editing: bool,
    ) -> Result<f64> {
        if let Some(hour) = self.hour.take() {
            clock.seek(hour)?;
        }
        if let Some(speed) = self.speed.take() {
            clock.set_speed(speed)?;
        }
        if let Some(paused) = self.paused.take() {
            clock.set_paused(paused);
        }
        if let Some((weights, seconds)) = self.weather.take() {
            let mut target = weather.clone();
            target.transition(weights, 0.)?;
            self.pending = Some((target.weights().clone(), seconds));
        }
        let preview = self.preview_dt.take().unwrap_or(0.);
        let dt = if editing { preview } else { sim_dt };
        clock.advance(dt)?;
        Ok(dt)
    }

    pub(super) fn publish(
        &mut self,
        world: &World,
        table: &Arc<CompiledTable>,
        layers: &mut Layers,
        errors: &mut Vec<String>,
    ) -> bool {
        self.retain(|r| {
            r.target.valid(world)
                && r.owner
                    .entity
                    .is_none_or(|h| world.resolve_entity(h).is_some())
        });
        if !self.dirty && self.table.as_ref().is_some_and(|t| Arc::ptr_eq(t, table)) {
            return false;
        }
        self.dirty = false;
        self.table = Some(table.clone());
        *layers = Layers::default();
        let mut factors = Vec::new();
        for r in self.requests.values() {
            if let (VolumeTarget::Entity(h), Some(scale)) = (r.target, r.light_scale)
                && r.weight > 0.
            {
                factors.push((r.priority, &r.key, h.entity, 1. + (scale - 1.) * r.weight));
            }
            for group in &r.groups {
                match table.group_id(group) {
                    Ok(group) => layers.requests.push((r.target, group)),
                    Err(e) => errors.push(format!("{}: {e}", r.key)),
                }
            }
            if !r.fields.is_empty() {
                let values = layers
                    .values
                    .entry(r.target)
                    .or_insert_with(|| table.overrides());
                for ((group, field), value) in &r.fields {
                    if let Err(e) = table.slot::<Value>(group, field).and_then(|slot| {
                        values.set(&r.key, r.priority, r.weight, slot, value.clone())
                    }) {
                        errors.push(format!("{}: {e}", r.key));
                    }
                }
            }
        }
        factors.sort_unstable_by_key(|&(priority, key, ..)| (priority, key));
        for (_, _, entity, factor) in factors {
            *layers.light_scales.entry(entity).or_insert(1.) *= factor;
        }
        // Apply world, entity and view layers together in priority/key order.
        let own = layers.values.clone();
        for &target in own.keys() {
            if target == VolumeTarget::World {
                continue;
            }
            let mut combined = own
                .get(&target)
                .cloned()
                .unwrap_or_else(|| table.overrides());
            if let VolumeTarget::View(_, h) = target
                && let Some(entity) = own.get(&VolumeTarget::Entity(h))
            {
                combined.layers.extend_from_slice(&entity.layers);
            }
            if combined.layers.is_empty() {
                continue;
            }
            if let Some(global) = own.get(&VolumeTarget::World) {
                combined.layers.extend_from_slice(&global.layers);
            }
            combined
                .layers
                .sort_by(|a, b| (a.priority, &a.key).cmp(&(b.priority, &b.key)));
            layers.values.insert(target, combined);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Layers {
    pub light_scales: HashMap<Entity, f32>,
    pub values: HashMap<VolumeTarget, Overrides>,
    pub requests: Vec<(VolumeTarget, super::GroupId)>,
}

impl Layers {
    pub fn scope(&self, target: VolumeTarget) -> VolumeTarget {
        if self.values.contains_key(&target) {
            target
        } else if let VolumeTarget::View(_, h) = target
            && self.values.contains_key(&VolumeTarget::Entity(h))
        {
            VolumeTarget::Entity(h)
        } else {
            VolumeTarget::World
        }
    }
}
