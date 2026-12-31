//! Lightweight Verlet secondary dynamics for hair, capes, tails, and accessories.
use super::{Skeleton, clamp_cone, ik::swing};
use crate::{
    animation::schema::{SpringChainDef, SpringColliderDef},
    foundation::{Error, Result, collections::HashSet, ensure},
    rig::Local,
};
use glam::{Mat4, Quat, Vec3};
use std::f32::consts::PI;

/// Maximum dt before treating the gap as a discontinuity / teleport and snapping to animated pose.
const TELEPORT_DT: f32 = 0.25;
/// Maximum Verlet integration sub-step (60 Hz) for deterministic frame-rate stability.
const MAX_SUBSTEP: f32 = 1. / 60. + 1e-5;
/// Maps authored stiffness (default 0.5) to spring acceleration scale (s^-2).
const STIFFNESS_SCALE: f32 = 100.;

#[derive(Clone, Debug)]
pub struct SpringBoneRig {
    chains: Vec<SpringChain>,
    colliders: Vec<SpringCollider>,
}

#[derive(Clone, Debug)]
struct SpringChain {
    bones: Vec<usize>,
    stiffness: f32,
    damping: f32,
    gravity: Vec3,
    wind: Vec3,
    max_angle: f32,
    radius: f32,
    weight: f32,
}

#[derive(Clone, Copy, Debug)]
struct SpringCollider {
    bone: usize,
    offset: Vec3,
    end_offset: Option<Vec3>,
    radius: f32,
}

#[derive(Clone, Debug, Default)]
pub struct SpringBoneState {
    chains: Vec<ChainState>,
}

#[derive(Clone, Debug, Default)]
struct ChainState {
    curr: Vec<Vec3>,
    prev: Vec<Vec3>,
}

impl SpringBoneState {
    /// Discard simulated velocities and snap immediately to the animated pose on next solve.
    pub fn reset(&mut self) {
        self.chains.clear();
    }
}

#[derive(Clone, Copy)]
struct WorldCollider {
    p0: Vec3,
    p1: Option<Vec3>,
    radius: f32,
}

impl WorldCollider {
    fn closest_point(&self, point: Vec3) -> Vec3 {
        let Some(p1) = self.p1 else {
            return self.p0;
        };
        let ab = p1 - self.p0;
        let ab_len_sq = ab.length_squared();
        if ab_len_sq <= f32::EPSILON {
            return self.p0;
        }
        let t = ((point - self.p0).dot(ab) / ab_len_sq).clamp(0., 1.);
        self.p0 + ab * t
    }

    fn resolve(
        &self,
        head: Vec3,
        mut pos: Vec3,
        fallback_dir: Vec3,
        seg_len: f32,
        bone_radius: f32,
    ) -> Vec3 {
        let min_dist = self.radius + bone_radius;
        let iters = if self.p1.is_some() { 2 } else { 1 };
        for _ in 0..iters {
            let center = self.closest_point(pos);
            let diff = pos - center;
            if diff.length_squared() >= min_dist * min_dist {
                break;
            }
            // Solve exact intersection of bone length sphere (head, seg_len) and collider sphere
            // (center, min_dist) so length projection never pulls the particle back inside.
            let to_center = center - head;
            let d = to_center.length();
            if d <= f32::EPSILON {
                let push = diff
                    .try_normalize()
                    .or_else(|| fallback_dir.try_normalize())
                    .unwrap_or(Vec3::Y);
                pos = head + push * seg_len;
                continue;
            }
            let u = to_center / d;
            let along = (d * d + seg_len * seg_len - min_dist * min_dist) / (2. * d);
            if along <= -seg_len {
                pos = head - u * seg_len;
            } else if along < seg_len {
                let rad = ((seg_len - along) * (seg_len + along)).sqrt();
                let perp = (pos - head)
                    .reject_from_normalized(u)
                    .try_normalize()
                    .or_else(|| fallback_dir.reject_from_normalized(u).try_normalize())
                    .unwrap_or_else(|| u.any_orthonormal_vector());
                pos = head + u * along + perp * rad;
            }
        }
        pos
    }
}

impl SpringBoneRig {
    pub fn bind(
        skeleton: &Skeleton,
        chains: &[SpringChainDef],
        colliders: &[SpringColliderDef],
    ) -> Result<Self> {
        let mut names = HashSet::with_capacity(chains.len());
        let mut bound_chains = Vec::with_capacity(chains.len());
        for (index, def) in chains.iter().enumerate() {
            let name = def.name.trim();
            if name.is_empty() || !names.insert(name) {
                return Err(Error(format!(
                    "spring chain {index}: empty or duplicate name {name:?}"
                )));
            }
            ensure(
                def.bones.len() >= 2,
                "spring chain requires at least two bones",
            )?;
            let mut bones = Vec::with_capacity(def.bones.len());
            for bone_name in &def.bones {
                let idx = skeleton
                    .resolve(bone_name)
                    .map_err(|e| Error(format!("spring chain {name:?}: {e}")))?;
                bones.push(idx);
            }
            for pair in bones.windows(2) {
                if !skeleton.descends(pair[1], pair[0]) {
                    return Err(Error(format!(
                        "spring chain {name:?}: bones must form a strictly descending chain"
                    )));
                }
            }
            let gravity = Vec3::from(def.gravity);
            let wind = Vec3::from(def.wind);
            ensure(
                def.stiffness.is_finite()
                    && def.stiffness >= 0.
                    && (0.0..=1.0).contains(&def.damping)
                    && gravity.is_finite()
                    && wind.is_finite()
                    && (0.0..=PI).contains(&def.max_angle)
                    && def.radius.is_finite()
                    && def.radius >= 0.
                    && (0.0..=1.0).contains(&def.weight),
                "invalid spring chain parameters",
            )?;
            bound_chains.push(SpringChain {
                bones,
                stiffness: def.stiffness,
                damping: def.damping,
                gravity,
                wind,
                max_angle: def.max_angle,
                radius: def.radius,
                weight: def.weight,
            });
        }

        let mut bound_colliders = Vec::with_capacity(colliders.len());
        for (index, def) in colliders.iter().enumerate() {
            let bone = skeleton
                .resolve(&def.bone)
                .map_err(|e| Error(format!("spring collider {index}: {e}")))?;
            let offset = Vec3::from(def.offset);
            let end_offset = def.end_offset.map(Vec3::from);
            ensure(
                offset.is_finite()
                    && end_offset.is_none_or(|e| e.is_finite())
                    && def.radius.is_finite()
                    && def.radius > 0.,
                "invalid spring collider parameters",
            )?;
            bound_colliders.push(SpringCollider {
                bone,
                offset,
                end_offset,
                radius: def.radius,
            });
        }

        Ok(Self {
            chains: bound_chains,
            colliders: bound_colliders,
        })
    }

    pub fn solve(
        &self,
        skeleton: &Skeleton,
        state: &mut SpringBoneState,
        local: &mut [Local],
        global: &mut [Mat4],
        model: Mat4,
        dt: f32,
    ) -> Result<()> {
        skeleton.check_buffers(local, global)?;
        ensure(dt.is_finite() && dt >= 0., "invalid spring bone step")?;
        if self.chains.is_empty() || !model.is_finite() {
            return Ok(());
        }
        let Some(model_inv) = model.try_inverse() else {
            return Ok(());
        };

        let needs_init = dt > TELEPORT_DT
            || state.chains.len() != self.chains.len()
            || state.chains.iter().zip(&self.chains).any(|(s, c)| {
                s.curr.len() != c.bones.len() - 1 || s.prev.len() != c.bones.len() - 1
            });

        if needs_init {
            state.chains.clear();
            state.chains.reserve(self.chains.len());
            for chain in &self.chains {
                let m = chain.bones.len() - 1;
                let mut curr = Vec::with_capacity(m);
                for &bone in &chain.bones[1..] {
                    curr.push(model.transform_point3(global[bone].w_axis.truncate()));
                }
                let prev = curr.clone();
                state.chains.push(ChainState { curr, prev });
            }
            return Ok(());
        }

        let model_scale = model
            .x_axis
            .truncate()
            .length()
            .max(model.y_axis.truncate().length())
            .max(model.z_axis.truncate().length());

        let world_colliders: Vec<WorldCollider> = self
            .colliders
            .iter()
            .filter_map(|c| {
                let world_bone = model * global[c.bone];
                let p0 = world_bone.transform_point3(c.offset);
                let p1 = c.end_offset.map(|e| world_bone.transform_point3(e));
                let scale = world_bone
                    .x_axis
                    .truncate()
                    .length()
                    .max(world_bone.y_axis.truncate().length())
                    .max(world_bone.z_axis.truncate().length());
                let radius = c.radius * scale;
                (p0.is_finite()
                    && p1.is_none_or(|p| p.is_finite())
                    && radius.is_finite()
                    && radius > 0.)
                    .then_some(WorldCollider { p0, p1, radius })
            })
            .collect();

        for (chain, chain_state) in self.chains.iter().zip(&mut state.chains) {
            let m = chain.bones.len() - 1;
            let mut anim_head = Vec::with_capacity(m);
            let mut seg_len = Vec::with_capacity(m);
            let mut anim_dir = Vec::with_capacity(m);
            let mut valid = true;
            for k in 0..m {
                let head = model.transform_point3(global[chain.bones[k]].w_axis.truncate());
                let tail = model.transform_point3(global[chain.bones[k + 1]].w_axis.truncate());
                let seg = tail - head;
                let len = seg.length();
                if len <= f32::EPSILON || !len.is_finite() {
                    valid = false;
                    break;
                }
                anim_head.push(head);
                seg_len.push(len);
                anim_dir.push(seg / len);
            }
            if !valid {
                continue;
            }

            if dt > 0. {
                let steps = (dt / MAX_SUBSTEP).ceil().max(1.) as usize;
                let sub_dt = dt / steps as f32;
                let drag = if chain.damping >= 1. {
                    0.
                } else {
                    (1. - chain.damping).powf(sub_dt * 60.)
                };
                let spring_k = (chain.stiffness * STIFFNESS_SCALE * sub_dt * sub_dt).min(0.5);
                let ext_disp = (chain.gravity + chain.wind) * (sub_dt * sub_dt);
                let bone_radius = chain.radius * model_scale;

                for _ in 0..steps {
                    let mut parent_delta_rot = Quat::IDENTITY;
                    for k in 0..m {
                        let head = if k == 0 {
                            anim_head[0]
                        } else {
                            chain_state.curr[k - 1]
                        };
                        let target_dir = (parent_delta_rot * anim_dir[k]).normalize();
                        let target_tail = head + target_dir * seg_len[k];
                        let curr = chain_state.curr[k];
                        let prev = chain_state.prev[k];

                        let mut next = curr
                            + (curr - prev) * drag
                            + (target_tail - curr) * spring_k
                            + ext_disp;
                        let mut dir = (next - head).try_normalize().unwrap_or(target_dir);
                        dir = clamp_cone(dir, target_dir, chain.max_angle);
                        next = head + dir * seg_len[k];

                        if !world_colliders.is_empty() {
                            let passes = if world_colliders.len() > 1 { 2 } else { 1 };
                            for _ in 0..passes {
                                for collider in &world_colliders {
                                    next = collider.resolve(
                                        head,
                                        next,
                                        target_dir,
                                        seg_len[k],
                                        bone_radius,
                                    );
                                }
                            }
                            dir = (next - head).try_normalize().unwrap_or(target_dir);
                            next = head + dir * seg_len[k];
                        }

                        chain_state.prev[k] = curr;
                        chain_state.curr[k] = next;
                        let step_swing = swing(target_dir, dir).unwrap_or(Quat::IDENTITY);
                        parent_delta_rot = (step_swing * parent_delta_rot).normalize();
                    }
                }
            }

            if chain.weight <= 0. {
                continue;
            }

            let orig_rots: Vec<Quat> = chain.bones[..m]
                .iter()
                .map(|&b| local[b].rotation)
                .collect();
            for k in 0..m {
                let b_k = chain.bones[k];
                let b_next = chain.bones[k + 1];
                let solved_head = if k == 0 {
                    anim_head[0]
                } else {
                    chain_state.curr[k - 1]
                };
                let target_dir_world = chain_state.curr[k] - solved_head;
                let cur_dir_model =
                    global[b_next].w_axis.truncate() - global[b_k].w_axis.truncate();
                let target_dir_model = model_inv.transform_vector3(target_dir_world);
                let Some(inv) = skeleton.parent_basis(global, b_k).try_inverse() else {
                    continue;
                };
                if let Some(delta) = swing(inv * cur_dir_model, inv * target_dir_model) {
                    local[b_k].rotation = (delta * local[b_k].rotation).normalize();
                    skeleton.update(
                        local,
                        global,
                        &skeleton.order[skeleton.subtrees[b_k].clone()],
                    )?;
                }
            }

            if chain.weight < 1. {
                for (&b, orig) in chain.bones[..m].iter().zip(orig_rots) {
                    local[b].rotation = orig.slerp(local[b].rotation, chain.weight).normalize();
                }
                skeleton.update(
                    local,
                    global,
                    &skeleton.order[skeleton.subtrees[chain.bones[0]].clone()],
                )?;
            }
        }

        Ok(())
    }
}
