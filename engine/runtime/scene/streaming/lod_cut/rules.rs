//! Numeric selection rules and world-local consumer lifetimes.
use super::*;
use crate::scene::components::LodSpec;

use crate::ecs::world::WorldId;

/// World-local, transient. File-local ordinals are resolved at mount only.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RuleIndex {
    slot: u32,
    generation: u32,
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[require(LodState, WorldBounds, LodLeases)]
#[component(on_remove = removal::lod_removed)]
pub struct Lod {
    pub(super) index: RuleIndex,
    pub(super) max_range: f32,
    pub(super) scale: f32,
}

impl Default for Lod {
    fn default() -> Self {
        Self::single(f32::MAX, 1.)
    }
}

impl Lod {
    pub(in crate::scene) fn single(max_range: f32, scale: f32) -> Self {
        Self {
            index: RuleIndex::default(),
            max_range,
            scale,
        }
    }

    pub(super) fn registered(&self) -> bool {
        self.index.generation != 0
    }
    pub fn rule_index(&self) -> RuleIndex {
        self.index
    }
    pub fn max_range(&self) -> f32 {
        self.max_range
    }
    pub fn distance_scale(&self) -> f32 {
        self.scale
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Band {
    pub enter: f32,
    pub exit: f32,
    pub preload: f32,
}

// Finite non-negative floats, including canonical zero. Hash the compiled
// comparisons, not the source coefficients or resource identities.
impl Eq for Band {}
impl Hash for Band {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for value in [self.enter, self.exit, self.preload] {
            value.to_bits().hash(state);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LodRule {
    pub(super) metric: LodMetric,
    pub(super) entry: u8,
    pub(super) bands: Arc<[Band]>,
}

type RuleResult<T> = Result<T, &'static str>;

impl LodRule {
    /// Source units for the inspector and independent checks, never used by selection.
    pub fn threshold(&self, level: usize) -> Option<f32> {
        let value = self.bands.get(level)?.enter;
        Some(if self.metric == LodMetric::Distance {
            value.sqrt()
        } else {
            value
        })
    }
    pub fn entry_lod(&self) -> u8 {
        self.entry
    }
    pub fn level_count(&self) -> usize {
        self.bands.len()
    }

    // A single tier with a range or HLOD gate needs no rule table slot.
    pub(super) fn single() -> &'static Self {
        static RULE: std::sync::LazyLock<LodRule> = std::sync::LazyLock::new(|| LodRule {
            metric: LodMetric::Distance,
            entry: 0,
            bands: Arc::from([Band {
                enter: f32::INFINITY,
                exit: f32::INFINITY,
                preload: f32::INFINITY,
            }]),
        });
        &RULE
    }

    pub fn from_lod(lod: &LodSpec) -> RuleResult<Self> {
        lod.validate().map_err(|_| "invalid LodSpec")?;
        let single = [lod.effective_range(None)];
        let thresholds: SmallVec<[f32; 4]> = lod.levels.iter().map(|l| l.threshold).collect();
        Self::new(
            lod.metric,
            lod.entry_lod,
            lod.hysteresis_ratio,
            lod.preload_margin_ratio,
            if thresholds.is_empty() {
                &single
            } else {
                &thresholds
            },
        )
    }

    /// One threshold per tier, including the last tier's prefetch boundary.
    pub fn new(
        metric: LodMetric,
        entry: u8,
        hysteresis: f32,
        preload: f32,
        thresholds: &[f32],
    ) -> RuleResult<Self> {
        if thresholds.len() > 256
            || entry as usize >= thresholds.len()
            || !(0.0..=1.).contains(&hysteresis)
            || !(0.0..=2.).contains(&preload)
            || thresholds.windows(2).any(|w| match metric {
                LodMetric::Distance => w[0] > w[1],
                LodMetric::ScreenSize => w[0] < w[1],
            })
        {
            return Err("invalid tier count, order, entry or margins");
        }
        let mut bands = Vec::with_capacity(thresholds.len());
        for &threshold in thresholds {
            if !threshold.is_finite() || threshold < 0. {
                return Err("invalid threshold");
            }
            let threshold = threshold.abs();
            let (enter, exit, preload) = match metric {
                LodMetric::Distance => {
                    // Cap the minimum preload margin on small objects.
                    let margin = if preload > 0. {
                        (threshold * preload).max(10.).min(threshold * 0.5)
                    } else {
                        0.
                    };
                    let square = |x: f32| x * x;
                    (
                        square(threshold),
                        square(threshold * (1. + hysteresis)),
                        square(threshold + margin),
                    )
                }
                LodMetric::ScreenSize => (
                    threshold,
                    threshold * (1. - hysteresis),
                    (threshold - threshold * preload).max(0.).abs(),
                ),
            };
            if !exit.is_finite()
                || !preload.is_finite()
                || (metric == LodMetric::Distance && threshold != 0. && !enter.is_normal())
            {
                return Err("unrepresentable tier boundary");
            }
            bands.push(Band {
                enter,
                exit,
                preload,
            });
        }
        Ok(Self {
            metric,
            entry,
            bands: bands.into(),
        })
    }

    pub(super) fn select(
        &self,
        value: f32,
        outside: bool,
        active: Option<u8>,
        force: bool,
    ) -> Intent {
        Self::select_bands(
            &self.bands,
            self.metric,
            self.entry,
            value,
            outside,
            active,
            force,
        )
    }

    pub(super) fn select_bands(
        bands: &[Band],
        metric: LodMetric,
        entry: u8,
        value: f32,
        outside: bool,
        active: Option<u8>,
        force: bool,
    ) -> Intent {
        let within = |threshold| match metric {
            LodMetric::Distance => value <= threshold,
            LodMetric::ScreenSize => value >= threshold,
        };
        let target = if outside && !force {
            None
        } else {
            let raw = bands
                .iter()
                .position(|b| within(b.enter))
                .unwrap_or(if force {
                    entry as usize
                } else {
                    bands.len() - 1
                });
            Some(match active.map(usize::from) {
                Some(i) if i < raw && within(bands[i].exit) => i,
                _ => raw,
            })
        };
        let prefetch = target.unwrap_or(bands.len()).checked_sub(1).filter(|&i| {
            let b = bands[i];
            !within(b.enter) && within(b.preload)
        });
        Intent { target, prefetch }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Intent {
    pub target: Option<usize>,
    pub prefetch: Option<usize>,
}

/// Identifies one resolved instance revision, even across an A -> B -> A undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RuleReceipt {
    world: WorldId,
    entity: Entity,
    revision: u64,
    pub index: RuleIndex,
}

/// Source is a world-local model/default identity, never a Cell ordinal.
/// Use a different identity for independently editable versions.
pub enum RuleEdit {
    Mount {
        entity: Entity,
        source: u64,
        rule: LodRule,
        max_range: f32,
        scale: f32,
    },
    SetDefault {
        source: u64,
        rule: LodRule,
    },
    Override {
        entity: Entity,
        rule: Option<LodRule>,
    },
    Parameters {
        entity: Entity,
        max_range: f32,
        scale: f32,
    },
    /// One hold/release pair per delayed consumer. Release remains valid after replacement.
    Hold(RuleReceipt),
    Release(RuleReceipt),
}

struct Slot {
    generation: u32,
    references: usize,
    rule: Option<LodRule>,
}
struct Source {
    default: LodRule,
    members: Vec<Entity>,
}
struct User {
    position: u32,
    source: u64,
    custom: bool,
    index: RuleIndex,
    revision: u64,
}

#[derive(Resource)]
pub struct LodRuleTable {
    world: WorldId,
    revision: u64,
    slots: Vec<Slot>,
    free: Vec<u32>,
    lookup: HashMap<LodRule, RuleIndex>,
    sources: HashMap<u64, Source>,
    users: crate::ecs::entity::EntityHashMap<User>,
    holds: HashMap<RuleReceipt, usize>,
    pending: Vec<RuleEdit>,
    pending_defaults: HashMap<u64, usize>,
    errors: Vec<(usize, &'static str)>,
}

impl crate::ecs::world::FromWorld for LodRuleTable {
    fn from_world(world: &mut crate::ecs::EcsWorld) -> Self {
        Self {
            world: world.id(),
            revision: 0,
            slots: Vec::new(),
            free: Vec::new(),
            lookup: HashMap::default(),
            sources: HashMap::default(),
            users: Default::default(),
            holds: HashMap::default(),
            pending: Vec::new(),
            pending_defaults: HashMap::default(),
            errors: Vec::new(),
        }
    }
}

impl LodRuleTable {
    pub fn queue(&mut self, edit: RuleEdit) {
        self.pending.push(edit);
        self.index_default(self.pending.len() - 1);
    }

    // A Mount establishes the first default. Only an explicit edit can
    // supersede it. Keep indices so preflight doesn't copy rules or rescan
    // the queue for every file delivered in the same frame.
    fn index_default(&mut self, i: usize) {
        match &self.pending[i] {
            RuleEdit::Mount { source, .. } => {
                self.pending_defaults.entry(*source).or_insert(i);
            }
            RuleEdit::SetDefault { source, .. } => {
                self.pending_defaults.insert(*source, i);
            }
            _ => {}
        }
    }

    fn reindex_defaults(&mut self) {
        self.pending_defaults.clear();
        for i in 0..self.pending.len() {
            self.index_default(i);
        }
    }

    fn check_defaults(&self, start: usize) -> bool {
        self.pending[start..].iter().all(|edit| {
            let RuleEdit::Mount { source, rule, .. } = edit else {
                return true;
            };
            let expected = match &self.pending[self.pending_defaults[source]] {
                RuleEdit::SetDefault { rule, .. } => rule,
                RuleEdit::Mount { rule, .. } => {
                    self.sources.get(source).map_or(rule, |s| &s.default)
                }
                _ => unreachable!(),
            };
            rule == expected
        })
    }

    /// Failed command ordinal and reason from the last safety point.
    pub fn errors(&self) -> &[(usize, &'static str)] {
        &self.errors
    }
    pub fn receipt(&self, entity: Entity) -> Option<RuleReceipt> {
        let user = self.users.get(&entity)?;
        Some(RuleReceipt {
            world: self.world,
            entity,
            index: user.index,
            revision: user.revision,
        })
    }
    pub fn accepts(&self, receipt: RuleReceipt) -> bool {
        self.receipt(receipt.entity) == Some(receipt)
    }
    pub fn references(&self, index: RuleIndex) -> usize {
        self.slots
            .get(index.slot as usize)
            .filter(|s| s.generation == index.generation)
            .map_or(0, |s| s.references)
    }
    pub fn get(&self, index: RuleIndex) -> Option<&LodRule> {
        let slot = self.slots.get(index.slot as usize)?;
        (slot.generation == index.generation)
            .then_some(slot.rule.as_ref())
            .flatten()
    }

    fn acquire(&mut self, rule: LodRule) -> RuleIndex {
        if let Some(&index) = self.lookup.get(&rule) {
            self.slots[index.slot as usize].references += 1;
            return index;
        }
        let slot = self.free.pop().unwrap_or_else(|| {
            let i = u32::try_from(self.slots.len()).expect("LOD slot space exhausted");
            self.slots.push(Slot {
                generation: 1,
                references: 0,
                rule: None,
            });
            i
        });
        let s = &mut self.slots[slot as usize];
        s.rule = Some(rule.clone());
        s.references = 1;
        let index = RuleIndex {
            slot,
            generation: s.generation,
        };
        self.lookup.insert(rule, index);
        index
    }

    fn release(&mut self, index: RuleIndex) {
        let slot = &mut self.slots[index.slot as usize];
        debug_assert_eq!(slot.generation, index.generation);
        slot.references -= 1;
        if slot.references == 0 {
            self.lookup.remove(&slot.rule.take().unwrap());
            if let Some(next) = slot.generation.checked_add(1) {
                slot.generation = next;
                self.free.push(index.slot);
            }
        }
    }
    fn unlink(&mut self, entity: Entity) {
        if let Some(old) = self.users.remove(&entity) {
            let source = self.sources.get_mut(&old.source).unwrap();
            let position = old.position as usize;
            source.members.swap_remove(position);
            if let Some(swapped) = source.members.get(position) {
                self.users.get_mut(swapped).unwrap().position = old.position;
            }
            if source.members.is_empty() {
                self.sources.remove(&old.source);
            }
            self.release(old.index);
        }
    }
}

type Consumers<'w, 's> = Query<'w, 's, &'static mut Lod>;

fn validate(
    current: Option<&LodRule>,
    rule: &LodRule,
    max_range: f32,
    scale: f32,
) -> RuleResult<()> {
    if current.is_some_and(|r| r.bands.len() != rule.bands.len()) {
        return Err("tier count does not match installed geometry");
    }
    if !max_range.is_finite() || max_range <= 0. || !scale.is_finite() || scale <= 0. {
        return Err("invalid max range or distance scale");
    }
    Ok(())
}

impl LodRuleTable {
    fn install(
        &mut self,
        nodes: &mut Consumers,
        entity: Entity,
        source: u64,
        custom: bool,
        rule: LodRule,
        max_range: f32,
        scale: f32,
    ) {
        let mut input = nodes.get_mut(entity).unwrap();
        let index = self.acquire(rule.clone());
        let next = Lod {
            index,
            max_range,
            scale,
        };
        if let Some(old) = self.users.get_mut(&entity)
            && old.source == source
            && *input == next
        {
            old.custom = custom;
            self.release(index);
            return;
        }
        let position = if let Some(user) = self.users.get(&entity).filter(|u| u.source == source) {
            let position = user.position;
            self.release(user.index);
            position
        } else {
            self.unlink(entity);
            let group = self.sources.entry(source).or_insert_with(|| Source {
                default: rule.clone(),
                members: Vec::new(),
            });
            let position = group.members.len() as u32;
            group.members.push(entity);
            position
        };
        self.revision = self
            .revision
            .checked_add(1)
            .expect("LOD revision space exhausted");
        self.users.insert(
            entity,
            User {
                position,
                source,
                custom,
                index,
                revision: self.revision,
            },
        );
        *input = next;
    }

    fn apply(&mut self, nodes: &mut Consumers, edit: RuleEdit) -> RuleResult<()> {
        match edit {
            RuleEdit::Hold(r) => {
                if !self.accepts(r) {
                    return Err("stale rule receipt");
                }
                *self.holds.entry(r).or_default() += 1;
                self.slots[r.index.slot as usize].references += 1;
            }
            RuleEdit::Release(r) => {
                let count = self.holds.get_mut(&r).ok_or("unknown rule hold")?;
                *count -= 1;
                if *count == 0 {
                    self.holds.remove(&r);
                }
                self.release(r.index);
            }
            RuleEdit::Mount {
                entity,
                source,
                rule,
                max_range,
                scale,
            } => {
                let input = nodes.get(entity).map_err(|_| "unknown entity")?;
                if self.sources.get(&source).is_some_and(|s| s.default != rule) {
                    return Err("conflicting default");
                }
                validate(self.get(input.index), &rule, max_range, scale)?;
                self.install(nodes, entity, source, false, rule, max_range, scale);
            }
            RuleEdit::SetDefault { source, rule } => {
                let group = self.sources.get(&source).ok_or("unknown source")?;
                if group.default == rule {
                    return Ok(());
                }
                // Validate all affected consumers before the first write. An
                // override must also be able to restore the inherited value.
                let mut inherited = Vec::new();
                for &entity in &group.members {
                    let input = nodes.get(entity).map_err(|_| "unknown entity")?;
                    validate(self.get(input.index), &rule, input.max_range, input.scale)?;
                    if !self.users[&entity].custom {
                        inherited.push((entity, *input));
                    }
                }
                self.sources.get_mut(&source).unwrap().default = rule.clone();
                for (entity, input) in inherited {
                    self.install(
                        nodes,
                        entity,
                        source,
                        false,
                        rule.clone(),
                        input.max_range,
                        input.scale,
                    );
                }
            }
            RuleEdit::Override { entity, rule } => {
                let source = self.users.get(&entity).ok_or("unknown user")?.source;
                let custom = rule.is_some();
                let rule = rule.unwrap_or_else(|| self.sources[&source].default.clone());
                let input = nodes.get(entity).map_err(|_| "unknown entity")?;
                validate(self.get(input.index), &rule, input.max_range, input.scale)?;
                self.install(
                    nodes,
                    entity,
                    source,
                    custom,
                    rule,
                    input.max_range,
                    input.scale,
                );
            }
            RuleEdit::Parameters {
                entity,
                max_range,
                scale,
            } => {
                let user = self.users.get(&entity).ok_or("unknown user")?;
                let rule = self.get(user.index).unwrap().clone();
                let input = nodes.get(entity).map_err(|_| "unknown entity")?;
                validate(self.get(input.index), &rule, max_range, scale)?;
                self.install(
                    nodes,
                    entity,
                    user.source,
                    user.custom,
                    rule,
                    max_range,
                    scale,
                );
            }
        }
        Ok(())
    }
}

/// Keep the new commands private until the complete file (or directory swap)
/// can be applied. An edited-out row must never leave a rule command behind.
pub(in crate::scene::streaming) fn publish_staged<'a>(
    world: &mut crate::ecs::EcsWorld,
    filtered: bool,
    scenes: impl IntoIterator<Item = &'a mut crate::scene::components::columns::StagedScene>,
) -> crate::foundation::Result<()> {
    let start = world
        .get_resource::<LodRuleTable>()
        .map_or(0, |t| t.pending.len());
    let result = scenes
        .into_iter()
        .try_for_each(|scene| scene.publish_rules(world));
    let Some(table) = world.get_resource::<LodRuleTable>() else {
        return result;
    };
    if table.pending.len() == start {
        return result;
    }
    if filtered {
        world.resource_scope::<LodRuleTable, _>(|world, mut table| {
            let mut i = 0;
            table.pending.retain(|edit| {
                i += 1;
                i <= start
                    || match edit {
                        RuleEdit::Mount { entity, .. } | RuleEdit::Override { entity, .. } => {
                            world.get::<Lod>(*entity).is_some()
                        }
                        _ => true,
                    }
            });
            table.reindex_defaults();
        });
    }
    let mut table = world.resource_mut::<LodRuleTable>();
    let result = result.and_then(|_| {
        crate::foundation::ensure(table.check_defaults(start), "conflicting default LOD rule")
    });
    if result.is_err() {
        table.pending.truncate(start);
        table.reindex_defaults();
    }
    result
}

/// Chain after mount/unmount and before select_lod. No scan of other models.
pub fn apply_lod_rules(
    mut table: ResMut<LodRuleTable>,
    mut removed: RemovedComponents<Lod>,
    mut retired_models: RemovedComponents<MeshRenderer>,
    orphaned: Query<(), (With<Lod>, Without<MeshRenderer>)>,
    mut commands: Commands,
    mut nodes: Consumers,
) {
    for entity in removed.read() {
        table.unlink(entity);
        if nodes.get(entity).is_err()
            && let Ok(mut e) = commands.get_entity(entity)
        {
            e.remove::<LodComponents>();
        }
    }
    // Removing just the logical model also retires its derived tiers. Leaving
    // them around would turn the next ready payload into a procedural proxy.
    for entity in retired_models.read() {
        if orphaned.contains(entity) {
            table.unlink(entity);
            commands.entity(entity).remove::<LodComponents>();
        }
    }
    table.errors.clear();
    table.pending_defaults.clear();
    let mut pending = std::mem::take(&mut table.pending);
    for (i, edit) in pending.drain(..).enumerate() {
        if let Err(error) = table.apply(&mut nodes, edit) {
            table.errors.push((i, error));
        }
    }
    table.pending = pending;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_layout() {
        use std::mem::size_of;
        assert_eq!(size_of::<Lod>(), 16);
        assert_eq!(size_of::<Band>(), 12);
        assert_eq!(size_of::<WorldBounds>(), 16);
        assert_eq!(size_of::<LodState>(), 12);
        assert_eq!(size_of::<HlodMember>(), 4);
        assert_eq!(size_of::<HlodProxy>(), 4);
        assert_eq!(size_of::<MeshRenderer>(), 16);
        println!(
            "bytes spec={} bounds={} input={} state={} rule={} band={} slot={} table={} user={} source={} receipt={} index={} edit={}",
            size_of::<LodSpec>(),
            size_of::<WorldBounds>(),
            size_of::<Lod>(),
            size_of::<LodState>(),
            size_of::<LodRule>(),
            size_of::<Band>(),
            size_of::<Slot>(),
            size_of::<LodRuleTable>(),
            size_of::<User>(),
            size_of::<Source>(),
            size_of::<RuleReceipt>(),
            size_of::<RuleIndex>(),
            size_of::<RuleEdit>()
        );
    }

    fn tower(_offset: u8) -> LodSpec {
        LodSpec {
            lod_range: Some(300.),
            levels: [30., 80., 160., 300.]
                .into_iter()
                .map(|threshold| crate::scene::components::LodLevelSpec { threshold })
                .collect(),
            ..Default::default()
        }
    }
    fn spawn(world: &mut World, lod: &LodSpec) -> Entity {
        world
            .ecs
            .spawn((Lod::single(lod.effective_range(None), 1.), FixedBounds))
            .id()
    }

    #[test]
    fn two_cells_defaults_override_and_retirement() {
        let mut world = World::new(crate::foundation::WorldId(91));
        world.ecs.init_resource::<LodRuleTable>();
        let store = AssetStore::default();
        let mut mgr = AssetLifecycleManager::default();
        let mut frame = |w: &mut World, x| {
            w.ecs
                .insert_resource(StreamingSources(smallvec::smallvec![([x, 0., 0.], 1.)]));
            step_lod_residency_and_cut(w, &store, &mut mgr);
        };
        let a = tower(1);
        let b = tower(10);
        let left = spawn(&mut world, &a);
        let detached = spawn(&mut world, &a);
        let right = spawn(&mut world, &b);
        for (entity, cell) in [(left, 1), (detached, 1), (right, 2)] {
            world
                .ecs
                .entity_mut(entity)
                .insert(CellMembership(CellId(cell)));
        }
        let queue = |w: &mut World, cmd| w.ecs.resource_mut::<LodRuleTable>().queue(cmd);
        let receipt = |w: &World, e| w.ecs.resource::<LodRuleTable>().receipt(e).unwrap();
        let target = |w: &World, e| w.ecs.get::<LodState>(e).unwrap().target_lod();
        for (e, key, lod, scale) in [
            (left, 1, &a, 1.),
            (detached, 1, &a, 1.),
            (right, 2, &b, 2.),
            (right, 2, &b, 2.),
        ] {
            queue(
                &mut world,
                RuleEdit::Mount {
                    entity: e,
                    source: key,
                    rule: LodRule::from_lod(lod).unwrap(),
                    max_range: 300.,
                    scale,
                },
            );
        }
        frame(&mut world, 120.);
        world.ecs.entity_mut(detached).remove::<CellMembership>();
        let old = receipt(&world, left);
        let other = receipt(&world, right);
        assert_eq!(old.index, other.index);
        assert_eq!(
            world.ecs.resource::<LodRuleTable>().references(old.index),
            3
        );
        assert_eq!(
            (target(&world, left), target(&world, right)),
            (Some(2), Some(1))
        );
        frame(&mut world, 120.);
        frame(&mut world, 120.);
        assert_eq!(world.ecs.resource::<BindingStats>().lod_selected, 0);
        let mut edited = a.clone();
        edited.levels[0].threshold = 130.;
        edited.levels[1].threshold = 150.;
        let new = LodRule::from_lod(&edited).unwrap();
        queue(&mut world, RuleEdit::Hold(old));
        queue(
            &mut world,
            RuleEdit::Override {
                entity: left,
                rule: Some(new.clone()),
            },
        );
        frame(&mut world, 120.);
        assert_eq!(world.ecs.resource::<BindingStats>().lod_selected, 1);
        assert_eq!(target(&world, left), Some(0));
        assert_eq!(target(&world, detached), Some(2));
        let replaced = receipt(&world, left);
        assert!(!world.ecs.resource::<LodRuleTable>().accepts(old));
        queue(
            &mut world,
            RuleEdit::SetDefault {
                source: 1,
                rule: new,
            },
        );
        frame(&mut world, 120.);
        assert_eq!(receipt(&world, left), replaced);
        assert_eq!(target(&world, detached), Some(0));
        assert_eq!(receipt(&world, right), other);
        queue(
            &mut world,
            RuleEdit::SetDefault {
                source: 1,
                rule: LodRule::from_lod(&a).unwrap(),
            },
        );
        queue(
            &mut world,
            RuleEdit::Override {
                entity: left,
                rule: None,
            },
        );
        frame(&mut world, 120.);
        assert_eq!(target(&world, left), Some(2));
        assert!(!world.ecs.resource::<LodRuleTable>().accepts(old));
        edited.levels[0].threshold = f32::NAN;
        assert!(LodRule::from_lod(&edited).is_err());
        queue(
            &mut world,
            RuleEdit::Mount {
                entity: left,
                source: 1,
                rule: LodRule::from_lod(&a).unwrap(),
                max_range: 300.,
                scale: 0.,
            },
        );
        frame(&mut world, 300.);
        assert_eq!(world.ecs.resource::<LodRuleTable>().errors().len(), 1);
        assert_eq!(target(&world, left), Some(3));
        frame(&mut world, 300.0_f32.next_up());
        assert_eq!((target(&world, left), target(&world, right)), (None, None));
        world.ecs.despawn(left);
        frame(&mut world, 120.);
        assert_eq!(target(&world, detached), Some(2));
        world.ecs.despawn(detached);
        world.ecs.despawn(right);
        frame(&mut world, 120.);
        assert_eq!(
            world.ecs.resource::<LodRuleTable>().references(old.index),
            1
        );
        queue(&mut world, RuleEdit::Release(old));
        let next = spawn(&mut world, &a);
        queue(
            &mut world,
            RuleEdit::Mount {
                entity: next,
                source: 1,
                rule: LodRule::from_lod(&a).unwrap(),
                max_range: 300.,
                scale: 1.,
            },
        );
        frame(&mut world, 120.);
        let fresh = receipt(&world, next);
        assert_eq!(fresh.index.slot, old.index.slot);
        assert_ne!(fresh.index, old.index);
        queue(&mut world, RuleEdit::Hold(old));
        queue(&mut world, RuleEdit::Release(old));
        frame(&mut world, 120.);
        let table = world.ecs.resource::<LodRuleTable>();
        assert_eq!(table.errors().len(), 2);
        assert_eq!(table.references(fresh.index), 1);
        assert_eq!(table.references(old.index), 0);
    }
}
