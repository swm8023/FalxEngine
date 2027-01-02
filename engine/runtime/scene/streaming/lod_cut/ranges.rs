//! Residency is evaluated once per source interval. Its target is a lease
//! anchor, never the actual tier chosen by the renderer for an instance.
use super::*;
use crate::ecs::{Changed, Or, prelude::Has};

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Inputs<'w, 's> {
    mode: Option<Res<'w, crate::render::driven::SubmissionMode>>,
    origins: Option<Res<'w, super::super::cell_box::RenderOrigins>>,
    #[allow(clippy::type_complexity)]
    objects: Query<
        'w,
        's,
        (
            &'static MeshRenderer,
            Option<&'static CellMembership>,
            Has<FixedBounds>,
            Has<SkinPose>,
            Option<&'static AssetLoadMode>,
        ),
    >,
    spatial: Query<
        'w,
        's,
        Entity,
        (
            With<Lod>,
            Or<(Changed<CellMembership>, Changed<FixedBounds>)>,
        ),
    >,
    motion: Query<
        'w,
        's,
        (Entity, Ref<'static, WorldBounds>),
        (With<Lod>, With<CellMembership>, Changed<WorldBounds>),
    >,
    left: RemovedComponents<'w, 's, CellMembership>,
    mirrors: Query<'w, 's, Entity, With<crate::scene::PlanarReflection>>,
}

#[derive(Default)]
pub(crate) struct DemandRanges {
    active: bool,
    sources: SourceList,
    count: usize,
    rows: HashMap<Entity, usize>,
    legacy: Vec<Entity>,
    segments: Vec<Segment>,
    moving: HashSet<Entity>,
    next: HashSet<Entity>,
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Demand {
    pub tiers: Arc<[u8]>,
    pub anchor: Option<u8>,
}

struct Segment {
    members: Vec<Entity>,
    fixed: bool,
    lo: Vec3,
    hi: Vec3,
    lod: Lod,
    demand: Demand,
    resident: bool,
}

impl Segment {
    fn demand(&self, rule: &rules::LodRule, sources: &SourceList) -> Demand {
        if sources.is_empty() && !self.resident {
            return Demand::default();
        }
        // A camera can be anywhere inside the AABB. Multiple sources widen
        // the interval. Dynamic and unbounded intervals retain every band.
        let (mut near, mut far) = (f32::INFINITY, 0f32);
        if self.fixed && !sources.is_empty() {
            for &(point, mult) in sources {
                let p = Vec3::from_array(point);
                let m = mult * mult;
                near = near.min(p.distance_squared(p.clamp(self.lo, self.hi)) / m);
                far = far.max(
                    (p - self.lo)
                        .abs()
                        .max((p - self.hi).abs())
                        .length_squared()
                        / m,
                );
            }
        } else {
            near = 0.;
            far = f32::INFINITY;
        }
        if near > self.lod.max_range * self.lod.max_range && !self.resident {
            return Demand::default();
        }
        let scale = self.lod.scale * self.lod.scale;
        near /= scale;
        far /= scale;
        let last = rule.bands.len() - 1;
        let anchor = rule
            .bands
            .iter()
            .position(|b| near <= b.enter)
            .unwrap_or(last) as u8;
        let tiers = rule
            .bands
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                // Ties admit both sides at this stage. Only the selector resolves equality.
                let overlaps = (i == last || near <= b.exit.max(b.preload))
                    && (i == 0 || far >= rule.bands[i - 1].enter);
                (overlaps || i == rule.entry as usize || i == anchor as usize).then_some(i as u8)
            })
            .collect();
        Demand {
            tiers,
            anchor: Some(anchor),
        }
    }
}

impl DemandRanges {
    pub(super) fn get(&self, e: Entity) -> Option<&Demand> {
        self.rows.get(&e).map(|&i| &self.segments[i].demand)
    }

    /// None keeps legacy sparse selection. Some(true) selects exactly the affected rows.
    pub(super) fn update(
        &mut self,
        inputs: &mut Inputs,
        nodes: &Query<selection::LodRow<'static>>,
        rules: &rules::LodRuleTable,
        work: &BindingWork,
        stats: &mut BindingStats,
        dirty: &mut Vec<Entity>,
    ) -> Option<bool> {
        use crate::render::driven::SubmissionMode;
        let enabled = matches!(
            inputs.mode.as_deref(),
            Some(SubmissionMode::Cpu | SubmissionMode::Gpu)
        ) && inputs.mirrors.is_empty();
        let left = inputs.left.read().count() != 0;
        if !enabled {
            if self.active {
                *self = Self::default();
                return Some(false);
            }
            return None;
        }
        self.next.clear();
        self.next.extend(
            inputs
                .motion
                .iter()
                .filter_map(|(e, b)| (!b.is_added()).then_some(e)),
        );
        let mobility_changed = self.moving != self.next;
        std::mem::swap(&mut self.moving, &mut self.next);
        let rebuild = !self.active
            || mobility_changed
            || self.count != stats.lod_scanned
            || work.refresh
            || left
            || !work.changed_inputs.lod.is_empty()
            || !inputs.spatial.is_empty();
        if rebuild {
            self.active = true;
            self.count = stats.lod_scanned;
            self.rows.clear();
            self.legacy.clear();
            self.segments.clear();
            let mut keys = HashMap::<_, usize>::default();
            for (entity, lod, _, bounds, member, proxy) in nodes.iter() {
                let eligible = inputs
                    .objects
                    .get(entity)
                    .ok()
                    .filter(|(_, _, _, skin, policy)| {
                        !skin
                            && member.is_none()
                            && proxy.is_none()
                            && policy.copied() != Some(AssetLoadMode::OnDemand)
                            && rules.get(lod.index).is_some_and(|r| {
                                r.metric == LodMetric::Distance && r.bands.len() >= 2
                            })
                    });
                let Some((mesh, cell, fixed, _, policy)) = eligible else {
                    self.legacy.push(entity);
                    continue;
                };
                let fixed = (fixed || cell.is_some())
                    && !self.moving.contains(&entity)
                    && bounds.center.is_finite();
                let resident = policy.copied() == Some(AssetLoadMode::AlwaysResident);
                let key = (
                    fixed,
                    fixed.then_some(cell.copied()),
                    mesh.handle().rule_source(),
                    lod.index,
                    lod.scale.to_bits(),
                    lod.max_range.to_bits(),
                    resident,
                );
                let idx = *keys.entry(key).or_insert_with(|| {
                    self.segments.push(Segment {
                        members: vec![],
                        fixed,
                        lo: bounds.center,
                        hi: bounds.center,
                        lod: *lod,
                        demand: Demand::default(),
                        resident,
                    });
                    self.segments.len() - 1
                });
                self.rows.insert(entity, idx);
                let segment = &mut self.segments[idx];
                segment.lo = segment.lo.min(bounds.center);
                segment.hi = segment.hi.max(bounds.center);
                segment.members.push(entity);
            }
        }
        if self.segments.is_empty() {
            return if rebuild { Some(false) } else { None };
        }
        dirty.clear();
        let mut sources = work.sources.clone();
        if let Some(origins) = &inputs.origins {
            for point in &origins.0 {
                if !sources.contains(point) {
                    sources.push(*point);
                }
            }
        }
        let refresh = rebuild || self.sources != sources || work.reset_windows;
        self.sources = sources;
        if refresh {
            for segment in &mut self.segments {
                let rule = rules.get(segment.lod.index)?;
                stats.lod_ranges += 1;
                let next = segment.demand(rule, &self.sources);
                if next != segment.demand {
                    segment.demand = next;
                    if !rebuild {
                        dirty.extend_from_slice(&segment.members);
                    }
                }
            }
        }
        if rebuild {
            return Some(false);
        }
        if work.camera_changed || work.groups_dirty {
            dirty.extend_from_slice(&self.legacy);
        } else if !self.legacy.is_empty() {
            dirty.extend(self.legacy.iter().copied().filter(|&e| {
                nodes
                    .get(e)
                    .is_ok_and(|(_, _, s, b, _, _)| s.is_changed() || b.is_changed())
            }));
        }
        if !work.invalidated.is_empty() {
            dirty.extend(work.invalidated.keys().copied());
            dirty.sort_unstable();
            dirty.dedup();
        }
        Some(true)
    }
}
