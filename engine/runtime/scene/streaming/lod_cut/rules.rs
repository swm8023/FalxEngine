//! Numeric selection rules and world-local consumer lifetimes.
use super::*;
use crate::scene::components::Lod;

use crate::ecs::world::WorldId;

/// World-local, transient. File-local ordinals are resolved at mount only.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RuleIndex {
    slot: u32,
    generation: u32,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq)]
pub struct EffectiveLod {
    pub(super) index: RuleIndex,
    pub(super) max_range: f32,
    pub(super) scale: f32,
}

impl EffectiveLod {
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
    pub fn from_lod(lod: &Lod) -> RuleResult<Self> {
        lod.validate().map_err(|_| "invalid Lod")?;
        let single = [lod.lod_range];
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
                    // Match World::build_lod_tier_ref including its small-object cap.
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
    members: HashSet<Entity>,
}
struct User {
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
    users: HashMap<Entity, User>,
    holds: HashMap<RuleReceipt, usize>,
    pending: Vec<RuleEdit>,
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
            users: HashMap::default(),
            holds: HashMap::default(),
            pending: Vec::new(),
            errors: Vec::new(),
        }
    }
}

impl LodRuleTable {
    pub fn queue(&mut self, edit: RuleEdit) {
        self.pending.push(edit);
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
            source.members.remove(&entity);
            if source.members.is_empty() {
                self.sources.remove(&old.source);
            }
            self.release(old.index);
        }
    }
}

type Consumers<'w, 's> =
    Query<'w, 's, (&'static mut EffectiveLod, Option<&'static mut LodCutNode>)>;

fn validate(node: &LodCutNode, rule: &LodRule, max_range: f32, scale: f32) -> RuleResult<()> {
    if node.tiers.len() != rule.bands.len() {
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
        use crate::ecs::DetectChangesMut;
        let (mut input, node) = nodes.get_mut(entity).unwrap();
        let mut node = node.unwrap();
        let index = self.acquire(rule.clone());
        let next = EffectiveLod {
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
        if self.users.get(&entity).is_some_and(|u| u.source == source) {
            self.release(self.users[&entity].index);
        } else {
            self.unlink(entity);
        }
        self.sources
            .entry(source)
            .or_insert_with(|| Source {
                default: rule.clone(),
                members: HashSet::new(),
            })
            .members
            .insert(entity);
        self.revision = self
            .revision
            .checked_add(1)
            .expect("LOD revision space exhausted");
        self.users.insert(
            entity,
            User {
                source,
                custom,
                index,
                revision: self.revision,
            },
        );
        *input = next;
        // The compatibility binder reads entry and retries a newly split child
        // with the unscaled metric. Only children need mirrored thresholds.
        // EffectiveLod carries the change tick. Do not classify this as an
        // external ownership or parent edit in the binding pipeline.
        let node = node.bypass_change_detection();
        node.metric = rule.metric;
        node.entry_lod = rule.entry;
        node.max_range = max_range;
        if node.parent_group_id.is_some() {
            for (tier, b) in Arc::make_mut(&mut node.tiers)
                .iter_mut()
                .zip(rule.bands.iter())
            {
                let threshold = |t: f32| match rule.metric {
                    LodMetric::Distance => t.sqrt() * scale,
                    LodMetric::ScreenSize => t,
                };
                tier.enter_threshold = threshold(b.enter);
                tier.exit_threshold = threshold(b.exit);
            }
        }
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
                let (_, Some(node)) = nodes.get(entity).map_err(|_| "unknown entity")? else {
                    return Err("missing node");
                };
                if self.sources.get(&source).is_some_and(|s| s.default != rule) {
                    return Err("conflicting default");
                }
                validate(node, &rule, max_range, scale)?;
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
                    let (input, Some(node)) = nodes.get(entity).map_err(|_| "unknown entity")?
                    else {
                        return Err("missing node");
                    };
                    validate(node, &rule, input.max_range, input.scale)?;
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
                let (input, Some(node)) = nodes.get(entity).map_err(|_| "unknown entity")? else {
                    return Err("missing node");
                };
                validate(node, &rule, input.max_range, input.scale)?;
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
                let (_, Some(node)) = nodes.get(entity).map_err(|_| "unknown entity")? else {
                    return Err("missing node");
                };
                validate(node, &rule, max_range, scale)?;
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

/// Chain after mount/unmount and before select_lod. No scan of other models.
pub fn apply_lod_rules(
    mut table: ResMut<LodRuleTable>,
    mut removed: RemovedComponents<LodCutNode>,
    mut retired_models: RemovedComponents<CompactMeshRenderer>,
    orphaned: Query<
        (),
        (
            With<LodCutNode>,
            Without<MeshRenderer>,
            Without<CompactMeshRenderer>,
        ),
    >,
    mut commands: Commands,
    mut nodes: Consumers,
) {
    for entity in removed.read() {
        table.unlink(entity);
        if let Ok((mut input, _)) = nodes.get_mut(entity) {
            *input = EffectiveLod::default();
        }
    }
    // Removing just the logical model also retires its derived tiers. Leaving
    // them around would turn the next ready payload into a procedural proxy.
    for entity in retired_models.read() {
        if orphaned.contains(entity) {
            table.unlink(entity);
            commands
                .entity(entity)
                .remove::<(LodCutNode, LodWindow, EffectiveLod)>();
        }
    }
    table.errors.clear();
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
        assert_eq!(size_of::<EffectiveLod>(), 16);
        assert_eq!(size_of::<Band>(), 12);
        println!(
            "bytes Lod={} node={} effective={} window={} rule={} band={} slot={} table={} user={} source={} receipt={} index={} edit={}",
            size_of::<Lod>(),
            size_of::<LodCutNode>(),
            size_of::<EffectiveLod>(),
            size_of::<LodWindow>(),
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

    fn tower(offset: u8) -> Lod {
        Lod {
            lod_range: 300.,
            levels: [30., 80., 160., 300.]
                .into_iter()
                .enumerate()
                .map(|(i, threshold)| crate::scene::components::LodLevelSpec {
                    mesh: AssetUid([offset + i as u8; 16]),
                    materials: vec![],
                    threshold,
                })
                .collect(),
            ..Default::default()
        }
    }
    fn spawn(world: &mut World, lod: &Lod) -> Entity {
        world
            .ecs
            .spawn(LodCutNode {
                own_center: Vec3::ZERO,
                own_radius: 1.,
                use_live_transform: false,
                parent_group_id: None,
                represents_group: None,
                metric: lod.metric,
                entry_lod: 0,
                target_lod: None,
                active_lod: None,
                reported_ready_as_child: false,
                reported_ready_as_proxy: false,
                max_range: lod.lod_range,
                leased_lods: SmallVec::new(),
                tiers: lod
                    .levels
                    .iter()
                    .map(|l| LodTierRef {
                        mesh: l.mesh,
                        materials: Box::default(),
                        use_renderer_mesh: false,
                        use_renderer_materials: false,
                        enter_threshold: l.threshold,
                        exit_threshold: l.threshold * 1.1,
                        preload_margin: 0.,
                    })
                    .collect(),
            })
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
                .insert(SectionMembership(SectionId(cell)));
        }
        let queue = |w: &mut World, cmd| w.ecs.resource_mut::<LodRuleTable>().queue(cmd);
        let receipt = |w: &World, e| w.ecs.resource::<LodRuleTable>().receipt(e).unwrap();
        let target = |w: &World, e| w.ecs.get::<LodCutNode>(e).unwrap().target_lod;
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
        world.ecs.entity_mut(detached).remove::<SectionMembership>();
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
