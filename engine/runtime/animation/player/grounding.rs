//! Foot contacts live in the character root's parent space. The animated pose,
//! contact thresholds, sole offsets and leg reach all use model units.
use crate::{
    animation::{GroundHit, IkTargets, Limb, PoseNodeKind, Skeleton, parent_normal_to_model},
    foundation::{Error, Result, ensure},
    rig::Local,
};
use glam::{Mat3, Mat4, Vec3, Vec4};

#[cfg(test)]
mod tests;

/// Default lock-in / release smoothing window for `Surface::World` contacts.
pub(crate) const LOCK_BLEND_SECONDS: f32 = 0.045;
/// Maximum number of independently grounded legs (biped through arachnid).
pub(crate) const MAX_LEGS: usize = 8;

#[derive(Clone, Copy)]
struct Leg {
    limb: Limb,
    sole: f32,
}

#[derive(Clone, Copy)]
pub(super) enum Surface<'a> {
    World {
        model: Mat4,
        ground: &'a dyn Fn(Vec3) -> Option<GroundHit>,
    },
    InPlace,
}

pub(crate) struct GroundRig {
    pelvis: usize,
    legs: Vec<Leg>,
    plant: f32,
    release: f32,
    max_distance: f32,
    max_pelvis: f32,
    blend_seconds: f32,
}

impl GroundRig {
    // In a stationary preview the stance foot travels backwards relative to
    // the body. Keep that path and fade the vertical constraint continuously
    // between the authored plant and release heights, in either direction.
    fn project(&self, leg: Leg, ankle: Vec3) -> Option<Limb> {
        let height = ankle.y - leg.sole;
        if !ankle.is_finite() || height >= self.release || height < -self.max_distance {
            return None;
        }
        let t = ((self.release - height) / (self.release - self.plant)).clamp(0., 1.);
        let weight = t * t * (3. - 2. * t);
        Some(Limb {
            target: ankle.with_y(ankle.y - height * weight),
            normal: Some(Vec3::Y),
            weight,
            ..leg.limb
        })
    }

    pub(crate) fn bind(skel: &Skeleton, node: &PoseNodeKind) -> Result<Self> {
        let PoseNodeKind::Ground {
            input,
            pelvis,
            legs,
            plant,
            release,
            max_distance,
            max_pelvis,
        } = node
        else {
            return Err(Error("expected a ground node".into()));
        };
        ensure(
            !input.trim().is_empty() && (1..=MAX_LEGS).contains(&legs.len()),
            "ground requires an input and between 1 and 8 legs",
        )?;
        ensure(
            max_distance.is_finite()
                && *plant >= 0.
                && plant < release
                && release <= max_distance
                && (0.0..=*max_distance).contains(max_pelvis),
            "invalid ground thresholds or pelvis limit",
        )?;
        let pelvis = skel.resolve(pelvis)?;
        let mut bound: Vec<Leg> = Vec::with_capacity(legs.len());
        for leg in legs {
            let limb = Limb {
                root: skel.resolve(&leg.thigh)?,
                mid: skel.resolve(&leg.shin)?,
                tip: skel.resolve(&leg.ankle)?,
                pole: leg.pole.into(),
                target: Vec3::ZERO,
                normal: None,
                weight: 1.,
                soft_limit: 0.,
                max_stretch: 1.,
            };
            ensure(
                limb.pole.is_finite() && leg.sole_height.is_finite() && leg.sole_height >= 0.,
                "invalid ground knee pole or sole height",
            )?;
            // Compare resolved subtrees, so a short name and a path cannot claim the same leg.
            let independent = bound.iter().all(|other| {
                let root = other.limb.root;
                root != limb.root
                    && !skel.descends(root, limb.root)
                    && !skel.descends(limb.root, root)
            });
            if !independent || !skel.descends(limb.root, pelvis) || !skel.valid_limb_chain(&limb) {
                return Err(Error(format!(
                    "ground requires independent leg chains under the pelvis: {} -> {} -> {}",
                    leg.thigh, leg.shin, leg.ankle
                )));
            }
            bound.push(Leg {
                limb,
                sole: leg.sole_height,
            });
        }
        Ok(Self {
            pelvis,
            legs: bound,
            plant: *plant,
            release: *release,
            max_distance: *max_distance,
            max_pelvis: *max_pelvis,
            blend_seconds: LOCK_BLEND_SECONDS,
        })
    }
}

#[derive(Clone, Copy)]
struct Support {
    anchor: Vec3,
    solved: Vec3,
}

#[derive(Clone, Copy, Default)]
struct LegBlend {
    weight: f32,
    /// Parent-space contact point and unit normal retained while releasing so a
    /// locked foot decays back to the animated swing without snapping.
    last_target: Option<(Vec3, Option<Vec3>)>,
}

#[derive(Default, Clone, Copy)]
struct Frame {
    origin: Option<Vec3>,
    feet: [Option<Support>; MAX_LEGS],
    blends: [LegBlend; MAX_LEGS],
}

// Preallocate all slots even when cloning an instance with no current contacts.
struct FootTargets(IkTargets);

impl Default for FootTargets {
    fn default() -> Self {
        Self(IkTargets {
            aim: Vec::new(),
            limbs: Vec::with_capacity(MAX_LEGS),
        })
    }
}

impl Clone for FootTargets {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Default, Clone)]
pub(crate) struct Grounding {
    pub(crate) slip: f32,
    pub(crate) pelvis: f32,
    pub(crate) locked: usize,
    before: Frame,
    current: Frame,
    targets: FootTargets,
}

struct Terrain<'a> {
    model: Mat4,
    inverse: Mat4,
    query: &'a dyn Fn(Vec3) -> Option<GroundHit>,
    rig: &'a GroundRig,
}

impl Terrain<'_> {
    fn contact(&self, leg: Leg, ankle: Vec3, last: Option<Support>) -> Option<(Vec3, Vec3, Limb)> {
        // Only the uncorrected animation decides when a leg swings. A stair
        // or last frame's hip offset must not turn a planted foot into a swing.
        let height = ankle.y - leg.sole;
        let raised = if last.is_some() {
            height >= self.rig.release
        } else {
            height > self.rig.plant
        };
        if !ankle.is_finite() || raised {
            return None;
        }
        let probe = self.model.transform_point3(ankle);
        if !probe.is_finite() {
            return None;
        }
        let origin = last.map_or(probe, |foot| foot.anchor.with_y(probe.y));
        let hit = (self.query)(origin)?;
        let parent_normal = hit.normal.try_normalize()?;
        // Reject walls, ceilings and slopes steeper than 60 degrees.
        if !hit.position.is_finite() || parent_normal.y < 0.5 {
            return None;
        }
        let normal = parent_normal_to_model(self.model, parent_normal)?;
        // Re-query at the anchored XZ, allowing the supporting surface to change height.
        let anchor = last.map_or(hit.position, |foot| foot.anchor.with_y(hit.position.y));
        let ankle_at = |point| {
            let target = self.inverse.transform_point3(point) + normal * leg.sole;
            (target.distance(ankle) <= self.rig.max_distance).then_some(target)
        };
        let target = ankle_at(anchor)?;
        if anchor != hit.position {
            // A nearest-surface query may return a remote point beyond a ledge.
            ankle_at(hit.position)?;
        }
        Some((
            anchor,
            parent_normal,
            Limb {
                target,
                normal: Some(normal),
                ..leg.limb
            },
        ))
    }

    fn release_limb(
        &self,
        leg: Leg,
        last_target: (Vec3, Option<Vec3>),
        weight: f32,
    ) -> Option<Limb> {
        let (anchor, parent_normal) = last_target;
        let normal = parent_normal.and_then(|n| parent_normal_to_model(self.model, n));
        let offset = normal.unwrap_or(Vec3::Y) * leg.sole;
        let target = self.inverse.transform_point3(anchor) + offset;
        if !target.is_finite() {
            return None;
        }
        Some(Limb {
            target,
            normal,
            weight,
            ..leg.limb
        })
    }
}

/// Intersect the vertical hip travel allowed by all two-bone reach spheres.
/// Prefer the weighted average foot correction, subject to the more extended leg.
struct PelvisRange {
    low: f32,
    high: f32,
    preferred: f32,
    weight_sum: f32,
    max_weight: f32,
}

impl PelvisRange {
    fn include(&mut self, limb: &Limb, target: Vec3, global: &[Mat4]) -> bool {
        let hip = global[limb.root].w_axis.truncate();
        let knee = global[limb.mid].w_axis.truncate();
        let ankle = global[limb.tip].w_axis.truncate();
        let a = hip.distance(knee);
        let b = knee.distance(ankle);
        let offset = target - hip;
        let horizontal = offset.with_y(0.).length();
        let reach = a + b;
        if !reach.is_finite() || a <= f32::EPSILON || b <= f32::EPSILON || horizontal > reach {
            return false;
        }
        let vertical = |radius: f32| ((radius - horizontal) * (radius + horizontal)).sqrt();
        let span = vertical(reach);
        let folded = (a - b).abs();
        let low = if horizontal < folded {
            offset.y + vertical(folded)
        } else {
            offset.y - span
        };
        let w = limb.weight.clamp(0., 1.);
        self.low = self.low.max(low);
        self.high = self.high.min(offset.y + span);
        self.preferred += (limb.target.y - ankle.y) * w;
        self.weight_sum += w;
        self.max_weight = self.max_weight.max(w);
        true
    }

    fn correction(&self, limit: f32) -> f32 {
        if self.weight_sum <= 0. {
            return 0.;
        }
        // With incompatible bounds (e.g. a tall step), prioritize avoiding
        // overextension. The IK solver clamps the remaining unreachable distance.
        let average = (self.preferred / self.weight_sum) * self.max_weight;
        average.max(self.low).min(self.high).clamp(-limit, limit)
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Grounding {
    /// A bypassed branch drops all contact history while retaining its scratch buffer.
    pub(super) fn reset(&mut self) {
        self.before = Frame::default();
        self.current = Frame::default();
        self.targets.0.limbs.clear();
        self.slip = 0.;
        self.pelvis = 0.;
        self.locked = 0;
    }

    #[cfg(test)]
    pub(super) fn blend_weight(&self, leg: usize) -> f32 {
        self.current.blends[leg].weight
    }

    pub(super) fn solve(
        &mut self,
        rig: &GroundRig,
        skel: &Skeleton,
        local: &mut [Local],
        global: &mut [Mat4],
        surface: Surface<'_>,
        dt: f32,
    ) -> Result<()> {
        ensure(dt.is_finite() && dt >= 0., "invalid grounding step")?;
        ensure(
            local.len() == skel.rest.len() && global.len() == local.len(),
            "ground pose buffer size mismatch",
        )?;
        // Re-evaluating a tick starts from the same previous frame. In particular,
        // a miss or teleport cannot replant on a second solve of the same pose.
        let previous = if dt > 0. { self.current } else { self.before };
        let mut next = Frame::default();
        let mut pelvis = 0.;
        let targets = &mut self.targets.0;
        targets.limbs.clear();
        let mut range = PelvisRange {
            low: -rig.max_pelvis,
            high: rig.max_pelvis,
            preferred: 0.,
            weight_sum: 0.,
            max_weight: 0.,
        };
        let model = match surface {
            Surface::World { model, .. } => model,
            Surface::InPlace => Mat4::IDENTITY,
        };
        let origin = model.w_axis.truncate();
        let parent = skel.rig.nodes[rig.pelvis]
            .parent
            .map_or(Mat3::IDENTITY, |p| Mat3::from_mat4(global[p]));
        if model.is_finite()
            && model.row(3).abs_diff_eq(Vec4::W, 1e-6)
            && let Some(inverse) = model.try_inverse()
            && let Some(to_local) = parent.try_inverse()
        {
            match surface {
                Surface::World { ground, .. } => {
                    next.origin = Some(origin);
                    let teleported = previous.origin.is_some_and(|p| {
                        inverse.transform_vector3(p - origin).length() > rig.max_distance
                    });
                    let terrain = Terrain {
                        model,
                        inverse,
                        query: ground,
                        rig,
                    };
                    let blend_step = if dt > 0. {
                        if rig.blend_seconds > 0. {
                            (dt / rig.blend_seconds).min(1.)
                        } else {
                            1.
                        }
                    } else {
                        0.
                    };
                    if !teleported {
                        for (i, &leg) in rig.legs.iter().enumerate() {
                            let ankle = global[leg.limb.tip].w_axis.truncate();
                            let prev_blend = previous.blends[i];
                            if let Some((anchor, parent_normal, mut limb)) =
                                terrain.contact(leg, ankle, previous.feet[i])
                            {
                                let linear = if previous.origin.is_none() {
                                    // Initial placement (or first solve after reset) locks
                                    // immediately so a spawned actor does not float on frame 1.
                                    1.
                                } else if dt == 0. {
                                    if previous.feet[i].is_some() {
                                        prev_blend.weight
                                    } else {
                                        1.
                                    }
                                } else {
                                    (prev_blend.weight + blend_step).min(1.)
                                };
                                limb.weight = smoothstep(linear);
                                let effective = ankle.lerp(limb.target, limb.weight);
                                if range.include(&limb, effective, global) {
                                    next.feet[i] = Some(Support {
                                        anchor,
                                        solved: anchor,
                                    });
                                    next.blends[i] = LegBlend {
                                        weight: linear,
                                        last_target: Some((anchor, Some(parent_normal))),
                                    };
                                    if limb.weight > 0. {
                                        targets.limbs.push(limb);
                                    }
                                    continue;
                                }
                            }
                            let linear = if dt > 0. {
                                (prev_blend.weight - blend_step).max(0.)
                            } else {
                                0.
                            };
                            if linear > 0.
                                && let Some(last_target) = prev_blend.last_target
                            {
                                next.blends[i] = LegBlend {
                                    weight: linear,
                                    last_target: Some(last_target),
                                };
                                if let Some(limb) =
                                    terrain.release_limb(leg, last_target, smoothstep(linear))
                                {
                                    let effective = ankle.lerp(limb.target, limb.weight);
                                    if range.include(&limb, effective, global) {
                                        targets.limbs.push(limb);
                                    }
                                }
                            }
                        }
                    }
                }
                Surface::InPlace => {
                    for &leg in &rig.legs {
                        let ankle = global[leg.limb.tip].w_axis.truncate();
                        if let Some(limb) = rig.project(leg, ankle)
                            && range.include(&limb, limb.target, global)
                        {
                            targets.limbs.push(limb);
                        }
                    }
                    // Keep the animated hip trajectory except where reach
                    // requires adjustment. A projected foot has no XZ lock.
                    range.preferred = 0.;
                }
            }
            if !targets.limbs.is_empty() {
                pelvis = range.correction(rig.max_pelvis);
                if pelvis != 0. {
                    let delta = to_local * (Vec3::Y * pelvis);
                    ensure(delta.is_finite(), "invalid pelvis correction")?;
                    local[rig.pelvis].translation += delta;
                    skel.fk(local, global)?;
                }
                skel.solve_ik(local, global, targets)?;
            }
        }

        let mut slip = 0_f32;
        for (i, leg) in rig.legs.iter().enumerate() {
            let Some(foot) = &mut next.feet[i] else {
                continue;
            };
            // Measure the resulting sole, not the requested contact. Pelvis
            // limits and a fully extended knee can leave a real residual.
            let ankle = global[leg.limb.tip];
            let up = ankle.y_axis.truncate().normalize_or(Vec3::Y);
            foot.solved = model.transform_point3(ankle.w_axis.truncate() - up * leg.sole);
            ensure(foot.solved.is_finite(), "non-finite ground contact")?;
            if let Some(last) = previous.feet[i] {
                slip = slip.max((foot.solved - last.solved).with_y(0.).length());
            }
        }
        ensure(slip.is_finite(), "non-finite ground slip")?;
        self.before = previous;
        self.current = next;
        self.slip = slip;
        self.locked = next.feet.iter().flatten().count();
        self.pelvis = pelvis;
        Ok(())
    }
}
