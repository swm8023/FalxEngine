//! Evaluate the compiled DAG in local space. The current pose flows through
//! consecutive instructions in place. Shared values survive until their last read.
use super::super::graph::PoseOp;
use super::{
    Local, Player, Program, Result, Skeleton, blend,
    gait::GaitRig,
    grounding::{GroundRig, Surface},
    json,
};
use crate::animation::PoseNodeKind;

#[derive(Default)]
pub(super) struct Pipeline {
    cache: Vec<Option<usize>>,
    buffers: usize,
    masks: Vec<Option<Vec<f32>>>,
    gait: Option<GaitRig>,
    ground: Option<GroundRig>,
    duration: Option<f32>,
    pub(super) inertial_machine: bool,
    pub(super) inertial_slots: Vec<bool>,
}

impl Pipeline {
    pub(super) fn temporal(&self) -> bool {
        self.duration.is_some() || self.ground.is_some()
    }

    pub(super) fn has_inertial(&self) -> bool {
        self.duration.is_some()
    }

    pub(super) fn bind(p: &Program, skeleton: &Skeleton) -> Result<Self> {
        let Some(plan) = &p.pose_plan else {
            return Ok(Self::default());
        };
        let mut masks = vec![None; p.source.masks.len()];
        let mut last = vec![0; plan.len()];
        let source = &p.source.pose_graph.as_ref().unwrap().nodes;
        let mut binding = Self::default();
        for (i, step) in plan.iter().enumerate() {
            let primary = match step.op {
                PoseOp::Machine | PoseOp::Rest | PoseOp::Clip { .. } => continue,
                PoseOp::Gait { input, .. } => {
                    binding.gait = Some(GaitRig::bind(skeleton, &source[step.node].kind)?);
                    input
                }
                PoseOp::Ground { input } => {
                    binding.ground = Some(GroundRig::bind(skeleton, &source[step.node].kind)?);
                    input
                }
                PoseOp::Inertial { input } => {
                    let PoseNodeKind::Inertial { duration, .. } = &source[step.node].kind else {
                        unreachable!()
                    };
                    binding.duration = Some(*duration);
                    // Starting a shot downstream of an inertial locomotion node
                    // should not restart the decay of the legs.
                    let mut upstream = vec![false; i];
                    upstream[input] = true;
                    binding.inertial_slots.resize(p.source.slots.len(), false);
                    for n in (0..i).rev() {
                        if !upstream[n] {
                            continue;
                        }
                        match plan[n].op {
                            PoseOp::Slot { slot, input } => {
                                binding.inertial_slots[slot] = true;
                                upstream[input] = true;
                            }
                            PoseOp::Blend { a, b, .. } => {
                                upstream[a] = true;
                                upstream[b] = true;
                            }
                            PoseOp::Gait { input, .. }
                            | PoseOp::Ground { input }
                            | PoseOp::Ik { input } => upstream[input] = true,
                            PoseOp::Machine | PoseOp::Clip { .. } => {
                                binding.inertial_machine = true
                            }
                            PoseOp::Rest => {}
                            PoseOp::Output { .. } | PoseOp::Inertial { .. } => unreachable!(),
                        }
                    }
                    input
                }
                PoseOp::Slot { input, .. } | PoseOp::Ik { input } | PoseOp::Output { input } => {
                    input
                }
                PoseOp::Blend { a, b, mask, .. } => {
                    if let Some(m) = mask
                        && masks[m].is_none()
                    {
                        masks[m] = Some(skeleton.mask(&p.source.masks[m])?);
                    }
                    // B must remain readable while we update A in place.
                    last[b] = i;
                    a
                }
            };
            if primary + 1 != i {
                last[primary] = i;
            }
        }
        // All inputs are consumed before the current result is stored.
        let mut expires = Vec::new();
        let mut cache = Vec::with_capacity(plan.len());
        for (i, end) in last.into_iter().enumerate() {
            let register = (end != 0).then(|| {
                if let Some(r) = expires.iter().position(|&until| until <= i) {
                    expires[r] = end;
                    r
                } else {
                    expires.push(end);
                    expires.len() - 1
                }
            });
            cache.push(register);
        }
        Ok(Self {
            cache,
            buffers: expires.len(),
            masks,
            ..binding
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Node {
    active: bool,
    weight: f32,
}

pub(super) struct Instance {
    pub(super) solved: bool,
    poses: Vec<Vec<Local>>,
    nodes: Vec<Node>,
}

impl Instance {
    pub(super) fn new(pipeline: &Pipeline, rest: &[Local]) -> Self {
        Self {
            solved: false,
            poses: (0..pipeline.buffers).map(|_| rest.to_vec()).collect(),
            nodes: vec![Node::default(); pipeline.cache.len()],
        }
    }
}

impl Player {
    fn mark_active(&mut self) {
        let plan = self.bindings.program.pose_plan.as_ref().unwrap();
        let nodes = &mut self.pipeline.nodes;
        nodes.fill(Node::default());
        nodes[plan.len() - 1].active = true;
        // Walk consumers first. A shared producer stays live if any consumer needs it.
        for (i, step) in plan.iter().enumerate().rev() {
            if !nodes[i].active {
                continue;
            }
            nodes[i].weight = 1.;
            match step.op {
                PoseOp::Machine | PoseOp::Rest | PoseOp::Clip { .. } => {}
                PoseOp::Gait { input, .. }
                | PoseOp::Ground { input }
                | PoseOp::Inertial { input }
                | PoseOp::Output { input }
                | PoseOp::Slot { input, .. }
                | PoseOp::Ik { input } => {
                    nodes[input].active = true;
                }
                PoseOp::Blend {
                    a,
                    b,
                    alpha,
                    parameter,
                    mask,
                    additive,
                } => {
                    let weight = parameter
                        .map_or(alpha, |p| self.machine.pose_float(p))
                        .clamp(0., 1.);
                    nodes[i].weight = weight;
                    nodes[a].active |= weight < 1. || additive || mask.is_some();
                    nodes[b].active |= weight > 0.;
                }
            }
        }
    }

    fn restore_input(&mut self, index: usize, input: usize) {
        if input + 1 != index {
            let r = self.bindings.pipeline.cache[input].unwrap();
            self.local.copy_from_slice(&self.pipeline.poses[r]);
        }
    }

    pub(in crate::animation) fn has_ground_node(&self) -> bool {
        self.bindings.pipeline.ground.is_some()
    }

    pub(super) fn solve_pipeline(&mut self, surface: Surface<'_>) -> Result<()> {
        self.pipeline.solved = false;
        self.tracks_sampled = 0;
        self.mark_active();
        let mut gait = None;
        let mut grounded = false;
        let mut smoothed = false;
        for i in 0..self.pipeline.nodes.len() {
            let Node { active, weight } = self.pipeline.nodes[i];
            if !active {
                continue;
            }
            let op = self.bindings.program.pose_plan.as_ref().unwrap()[i].op;
            match op {
                PoseOp::Rest => self.local.copy_from_slice(&self.bindings.skeleton.rest),
                PoseOp::Machine => {
                    self.local.copy_from_slice(&self.bindings.skeleton.rest);
                    self.blend_samples(|slot| slot.is_none())?;
                }
                PoseOp::Clip { clip } => {
                    let p = &self.bindings.program;
                    let def = &p.source.clips[clip];
                    let time = def.start + self.machine.leader_phase(p) * (def.end - def.start);
                    self.bindings
                        .sample(clip, time, &mut self.local, &mut self.scratch_global)?;
                    self.tracks_sampled += self.bindings.tracks[clip].targets.len();
                }
                PoseOp::Slot { input, slot } => {
                    self.restore_input(i, input);
                    self.pipeline.nodes[i].weight = self.blend_samples(|s| s == Some(slot))?;
                }
                PoseOp::Blend {
                    a,
                    b,
                    mask,
                    additive,
                    ..
                } => {
                    if weight == 1. && mask.is_none() && !additive {
                        self.restore_input(i, b);
                    } else {
                        self.restore_input(i, a);
                        if weight > 0. {
                            let binding = &self.bindings.pipeline;
                            let rhs = &self.pipeline.poses[binding.cache[b].unwrap()];
                            blend(
                                &mut self.local,
                                rhs,
                                &self.bindings.skeleton.rest,
                                weight,
                                mask.and_then(|m| binding.masks[m].as_deref()),
                                additive,
                            );
                        }
                    }
                }
                PoseOp::Inertial { input } => {
                    self.restore_input(i, input);
                    let duration = self.bindings.pipeline.duration.unwrap();
                    self.pipeline.nodes[i].weight = self.smooth_transition(duration);
                    smoothed = true;
                }
                PoseOp::Gait {
                    input,
                    stride_parameter,
                    yaw_parameter,
                } => {
                    self.restore_input(i, input);
                    let b = &self.bindings;
                    let rig = b.pipeline.gait.as_ref().unwrap();
                    let stride = stride_parameter
                        .map_or(rig.stride, |p| self.machine.pose_float(p))
                        .clamp(0.25, 2.);
                    let yaw = yaw_parameter
                        .map_or(rig.yaw, |p| self.machine.pose_float(p))
                        .clamp(-std::f32::consts::PI, std::f32::consts::PI);
                    rig.apply(
                        &b.skeleton,
                        &mut self.local,
                        &mut self.global,
                        &mut self.foot_targets,
                        (stride, yaw),
                    )?;
                    gait = Some((stride, yaw));
                }
                PoseOp::Ground { input } => {
                    self.restore_input(i, input);
                    let b = &self.bindings;
                    let rig = b.pipeline.ground.as_ref().unwrap();
                    b.skeleton.fk(&self.local, &mut self.global)?;
                    let dt = self.history.elapsed;
                    self.history.current().ground.solve(
                        rig,
                        &b.skeleton,
                        &mut self.local,
                        &mut self.global,
                        surface,
                        dt,
                    )?;
                    grounded = true;
                }
                PoseOp::Ik { input } => {
                    self.restore_input(i, input);
                    self.solve_ik()?;
                }
                PoseOp::Output { input } => self.restore_input(i, input),
            }
            if let Some(r) = self.bindings.pipeline.cache[i] {
                self.pipeline.poses[r].copy_from_slice(&self.local);
            }
        }
        self.bindings.skeleton.fk(&self.local, &mut self.global)?;
        if self.requires_history() || self.bindings.pipeline.gait.is_some() {
            self.record_quality(grounded, smoothed, gait);
        }
        self.history.elapsed = 0.;
        self.history.pending_change_age = None;
        self.pipeline.solved = true;
        Ok(())
    }

    pub(super) fn pipeline_snapshot(&self) -> Option<serde_json::Value> {
        if !self.pipeline.solved {
            return None;
        }
        let p = self.program();
        let graph = p.source.pose_graph.as_ref()?;
        let nodes: Vec<_> = p.pose_plan.as_ref()?.iter().zip(&self.pipeline.nodes).map(|(step, node)| {
            json!({ "id": &graph.nodes[step.node].id, "active": node.active, "weight": node.weight })
        }).collect();
        Some(json!({ "nodes": nodes, "buffers": self.pipeline.poses.len() }))
    }
}
