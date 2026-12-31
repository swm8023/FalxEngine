//! Evaluate the compiled V2 DAG in local space. The current pose and float
//! curve table flow through consecutive instructions in place; shared values
//! survive in allocated register slots until their last read.
use super::super::graph::{PoseOp, eval_transition_curve};
use super::{
    Bindings, BoneOverride, CurveEvalTable, FabrikChain, Local, Player, Program, Result, Skeleton,
    SpringBoneRig, TwistRig, blend_lod, blend_mesh_space_additive,
    gait::GaitRig,
    grounding::{GroundRig, Surface},
    json,
    locomotion::BlendListState,
};
use crate::{
    animation::{PoseNodeKind, TransitionCurve},
    fileloader::uid::AssetUid,
    foundation::{Error, ensure},
};
use glam::Mat4;
use std::collections::BTreeMap;
use std::mem::discriminant;
use std::sync::Arc;

pub(super) struct InertialBinding {
    pub(super) duration: f32,
    pub(super) upstream_machines: Vec<usize>,
    pub(super) upstream_slots: Vec<bool>,
}

pub(super) struct SubGraphBinding {
    pub(super) bindings: Arc<Bindings>,
    /// Pairs of `(parent_param_index, child_param_index)` validated at bind time.
    pub(super) param_map: Vec<(usize, usize)>,
    /// Maps child bone index -> parent bone index when skeletons differ; `None` for identical rigs.
    pub(super) remap_to_child: Option<Vec<Option<usize>>>,
    /// Maps parent bone index -> child bone index when skeletons differ; `None` for identical rigs.
    pub(super) remap_to_parent: Option<Vec<Option<usize>>>,
}

#[derive(Default)]
pub(super) struct Pipeline {
    cache: Vec<Option<usize>>,
    buffers: usize,
    masks: Vec<Option<Vec<f32>>>,
    /// Per-instruction index into the typed binding array for stateful / bound ops.
    slot_by_inst: Vec<usize>,
    pub(super) gaits: Vec<GaitRig>,
    pub(super) grounds: Vec<GroundRig>,
    pub(super) inertials: Vec<InertialBinding>,
    pub(super) machine_has_downstream_inertial: Vec<bool>,
    pub(super) fabriks: Vec<Vec<FabrikChain>>,
    pub(super) twists: Vec<TwistRig>,
    pub(super) bone_mods: Vec<Vec<BoneOverride>>,
    pub(super) springs: Vec<SpringBoneRig>,
    pub(super) sub_graphs: Vec<SubGraphBinding>,
    pub(super) blend_list_count: usize,
    pub(super) clip_clock_count: usize,
    pub(super) clip_clock_clips: Vec<(usize, bool)>,
}

fn bone_full_path(skeleton: &Skeleton, index: usize) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(index);
    while let Some(i) = cur {
        parts.push(skeleton.rig.nodes[i].name.as_str());
        cur = skeleton.rig.nodes[i].parent;
    }
    parts.reverse();
    parts.join("/")
}

fn build_bone_remap(src: &Skeleton, dst: &Skeleton) -> Option<Vec<Option<usize>>> {
    let identical = src.rig.nodes.len() == dst.rig.nodes.len()
        && src
            .rig
            .nodes
            .iter()
            .zip(&dst.rig.nodes)
            .all(|(a, b)| a.name == b.name && a.parent == b.parent);
    if identical {
        return None;
    }
    let mut map = Vec::with_capacity(dst.rig.nodes.len());
    for i in 0..dst.rig.nodes.len() {
        let path = bone_full_path(dst, i);
        let mapped = src
            .resolve(&path)
            .ok()
            .or_else(|| src.resolve(&dst.rig.nodes[i].name).ok());
        map.push(mapped);
    }
    Some(map)
}

impl Pipeline {
    pub(super) fn temporal(&self) -> bool {
        !self.inertials.is_empty()
            || !self.grounds.is_empty()
            || !self.springs.is_empty()
            || self.blend_list_count > 0
            || self.clip_clock_count > 0
            || self
                .sub_graphs
                .iter()
                .any(|sg| sg.bindings.pipeline.temporal())
    }

    pub(super) fn bind(
        p: &Program,
        skeleton: &Skeleton,
        sub_graph_bindings: &BTreeMap<AssetUid, Arc<Bindings>>,
    ) -> Result<Self> {
        let Some(plan) = &p.pose_plan else {
            return Ok(Self::default());
        };
        let mut masks = vec![None; p.source.masks.len()];
        let mut last = vec![0; plan.len()];
        let mut slot_by_inst = vec![0; plan.len()];
        let source = &p.source.pose_graph.as_ref().unwrap().nodes;
        let mut binding = Self {
            machine_has_downstream_inertial: vec![false; p.machine_count()],
            ..Self::default()
        };

        let mut ensure_mask = |m: usize| -> Result<()> {
            if masks[m].is_none() {
                masks[m] = Some(skeleton.mask(&p.source.masks[m])?);
            }
            Ok(())
        };

        for (i, step) in plan.iter().enumerate() {
            let primary: Option<usize> = match &step.op {
                PoseOp::Machine { .. } | PoseOp::Rest => None,
                PoseOp::Clip {
                    clip,
                    looping,
                    sync_to_machine,
                } => {
                    if !*sync_to_machine {
                        let idx = binding.clip_clock_count;
                        binding.clip_clock_count += 1;
                        let is_loop = looping.unwrap_or(p.source.clips[*clip].looping);
                        binding.clip_clock_clips.push((*clip, is_loop));
                        slot_by_inst[i] = idx;
                    }
                    None
                }
                PoseOp::Gait { input, .. } => {
                    let idx = binding.gaits.len();
                    binding
                        .gaits
                        .push(GaitRig::bind(skeleton, &source[step.node].kind)?);
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
                PoseOp::Ground { input } => {
                    let idx = binding.grounds.len();
                    binding
                        .grounds
                        .push(GroundRig::bind(skeleton, &source[step.node].kind)?);
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
                PoseOp::Inertial { input } => {
                    let PoseNodeKind::Inertial { duration, .. } = &source[step.node].kind else {
                        unreachable!()
                    };
                    // Walk upstream DAG up to any earlier Inertial barrier to discover
                    // which machines and slots can cause discontinuities at this node.
                    let mut upstream = vec![false; i];
                    upstream[*input] = true;
                    let mut upstream_machines_flag = vec![false; p.machine_count()];
                    let mut upstream_slots = vec![false; p.source.slots.len()];
                    for n in (0..i).rev() {
                        if !upstream[n] {
                            continue;
                        }
                        match &plan[n].op {
                            PoseOp::Slot { slot, input } => {
                                upstream_slots[*slot] = true;
                                upstream[*input] = true;
                            }
                            PoseOp::Blend { a, b, .. } => {
                                upstream[*a] = true;
                                upstream[*b] = true;
                            }
                            PoseOp::BlendList { inputs, .. } => {
                                for &inp in inputs {
                                    upstream[inp] = true;
                                }
                            }
                            PoseOp::SubGraph { input, .. } => {
                                if let Some(inp) = input {
                                    upstream[*inp] = true;
                                }
                            }
                            PoseOp::CachedPose { input }
                            | PoseOp::AimOffset { input, .. }
                            | PoseOp::Gait { input, .. }
                            | PoseOp::Ground { input }
                            | PoseOp::Ik { input, .. }
                            | PoseOp::Fabrik { input }
                            | PoseOp::Twist { input }
                            | PoseOp::ModifyBone { input }
                            | PoseOp::SpringBone { input } => upstream[*input] = true,
                            PoseOp::Inertial { input } => {
                                upstream[*input] = true;
                            }
                            PoseOp::Machine { machine } => {
                                upstream_machines_flag[*machine] = true;
                                binding.machine_has_downstream_inertial[*machine] = true;
                            }
                            PoseOp::Clip {
                                sync_to_machine: true,
                                ..
                            } => {
                                upstream_machines_flag[0] = true;
                                binding.machine_has_downstream_inertial[0] = true;
                            }
                            PoseOp::Clip {
                                sync_to_machine: false,
                                ..
                            }
                            | PoseOp::Rest => {}
                            PoseOp::Output { .. } => unreachable!(),
                        }
                    }
                    let upstream_machines: Vec<usize> = upstream_machines_flag
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, &used)| used.then_some(idx))
                        .collect();
                    let idx = binding.inertials.len();
                    binding.inertials.push(InertialBinding {
                        duration: *duration,
                        upstream_machines,
                        upstream_slots,
                    });
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
                PoseOp::Slot { input, .. }
                | PoseOp::CachedPose { input }
                | PoseOp::Ik { input, .. }
                | PoseOp::Output { input } => Some(*input),
                PoseOp::Blend { a, b, mask, .. } => {
                    if let Some(m) = *mask {
                        ensure_mask(m)?;
                    }
                    // B must remain readable while we update A in place.
                    last[*b] = last[*b].max(i);
                    Some(*a)
                }
                PoseOp::BlendList { inputs, .. } => {
                    let idx = binding.blend_list_count;
                    binding.blend_list_count += 1;
                    slot_by_inst[i] = idx;
                    // Keep every candidate input in its own register so crossfades
                    // and runtime index switches read directly from cache.
                    for &inp in inputs {
                        last[inp] = last[inp].max(i);
                    }
                    None
                }
                PoseOp::SubGraph {
                    graph,
                    input,
                    parameters,
                } => {
                    let child = sub_graph_bindings
                        .get(graph)
                        .cloned()
                        .ok_or_else(|| Error(format!("missing bound SubGraph asset {graph}")))?;
                    let mut param_map = Vec::with_capacity(parameters.len());
                    for (target_name, src_idx) in parameters {
                        let child_idx =
                            child.program.parameter_index(target_name).ok_or_else(|| {
                                Error(format!(
                                    "SubGraph {graph}: unknown target parameter '{target_name}'"
                                ))
                            })?;
                        let parent_def = &p.source.parameters[*src_idx].default;
                        let child_def = &child.program.source.parameters[child_idx].default;
                        ensure(
                            discriminant(parent_def) == discriminant(child_def),
                            &format!(
                                "SubGraph {graph}: parameter '{target_name}' type mismatch with parent"
                            ),
                        )?;
                        param_map.push((*src_idx, child_idx));
                    }
                    let remap_to_child = build_bone_remap(skeleton, &child.skeleton);
                    let remap_to_parent = build_bone_remap(&child.skeleton, skeleton);
                    let idx = binding.sub_graphs.len();
                    binding.sub_graphs.push(SubGraphBinding {
                        bindings: child,
                        param_map,
                        remap_to_child,
                        remap_to_parent,
                    });
                    slot_by_inst[i] = idx;
                    *input
                }
                PoseOp::AimOffset { input, mask, .. } => {
                    if let Some(m) = *mask {
                        ensure_mask(m)?;
                    }
                    Some(*input)
                }
                PoseOp::Fabrik { input } => {
                    let PoseNodeKind::Fabrik { chains, .. } = &source[step.node].kind else {
                        unreachable!()
                    };
                    let bound = chains
                        .iter()
                        .map(|def| FabrikChain::bind(skeleton, def))
                        .collect::<Result<Vec<_>>>()?;
                    let idx = binding.fabriks.len();
                    binding.fabriks.push(bound);
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
                PoseOp::Twist { input } => {
                    let PoseNodeKind::Twist { rules, .. } = &source[step.node].kind else {
                        unreachable!()
                    };
                    let idx = binding.twists.len();
                    binding.twists.push(TwistRig::bind(skeleton, rules)?);
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
                PoseOp::ModifyBone { input } => {
                    let PoseNodeKind::ModifyBone { ops, .. } = &source[step.node].kind else {
                        unreachable!()
                    };
                    let bound = ops
                        .iter()
                        .map(|def| BoneOverride::bind(skeleton, def))
                        .collect::<Result<Vec<_>>>()?;
                    let idx = binding.bone_mods.len();
                    binding.bone_mods.push(bound);
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
                PoseOp::SpringBone { input } => {
                    let PoseNodeKind::SpringBone {
                        chains, colliders, ..
                    } = &source[step.node].kind
                    else {
                        unreachable!()
                    };
                    let idx = binding.springs.len();
                    binding
                        .springs
                        .push(SpringBoneRig::bind(skeleton, chains, colliders)?);
                    slot_by_inst[i] = idx;
                    Some(*input)
                }
            };
            if let Some(primary) = primary
                && primary + 1 != i
            {
                last[primary] = last[primary].max(i);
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
            slot_by_inst,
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
    curves: Vec<CurveEvalTable>,
    morph_clips: Vec<CurveEvalTable>,
    nodes: Vec<Node>,
    pub(super) sub_graphs: Vec<Player>,
    active_grounds: Vec<bool>,
    active_inertials: Vec<bool>,
    active_springs: Vec<bool>,
}

impl Instance {
    pub(super) fn new(pipeline: &Pipeline, rest: &[Local]) -> Result<Self> {
        let mut sub_graphs = Vec::with_capacity(pipeline.sub_graphs.len());
        for sg in &pipeline.sub_graphs {
            sub_graphs.push(Player::bound(sg.bindings.clone())?);
        }
        Ok(Self {
            solved: false,
            poses: (0..pipeline.buffers).map(|_| rest.to_vec()).collect(),
            curves: (0..pipeline.buffers)
                .map(|_| CurveEvalTable::new())
                .collect(),
            morph_clips: (0..pipeline.buffers)
                .map(|_| CurveEvalTable::new())
                .collect(),
            nodes: vec![Node::default(); pipeline.cache.len()],
            sub_graphs,
            active_grounds: vec![false; pipeline.grounds.len()],
            active_inertials: vec![false; pipeline.inertials.len()],
            active_springs: vec![false; pipeline.springs.len()],
        })
    }
}

impl Player {
    fn mark_active(&mut self) {
        let plan = self.bindings.program.pose_plan.as_ref().unwrap();
        let dt = self.history.elapsed;
        let nodes = &mut self.pipeline.nodes;
        nodes.fill(Node::default());
        nodes[plan.len() - 1].active = true;
        // Walk consumers first. A shared producer stays live if any consumer needs it.
        for (i, step) in plan.iter().enumerate().rev() {
            if !nodes[i].active {
                continue;
            }
            nodes[i].weight = 1.;
            match &step.op {
                PoseOp::Machine { .. } | PoseOp::Rest | PoseOp::Clip { .. } => {}
                PoseOp::CachedPose { input }
                | PoseOp::Gait { input, .. }
                | PoseOp::Ground { input }
                | PoseOp::Inertial { input }
                | PoseOp::Output { input }
                | PoseOp::Slot { input, .. }
                | PoseOp::Ik { input, .. }
                | PoseOp::Fabrik { input }
                | PoseOp::Twist { input }
                | PoseOp::ModifyBone { input }
                | PoseOp::SpringBone { input } => {
                    nodes[*input].active = true;
                }
                PoseOp::SubGraph { input, .. } => {
                    if let Some(inp) = *input {
                        nodes[inp].active = true;
                    }
                }
                PoseOp::Blend {
                    a,
                    b,
                    alpha,
                    parameter,
                    mask,
                    additive,
                    ..
                } => {
                    let weight = parameter
                        .map_or(*alpha, |p| self.machine.pose_float(p))
                        .clamp(0., 1.);
                    nodes[i].weight = weight;
                    nodes[*a].active |= weight < 1. || *additive || mask.is_some();
                    nodes[*b].active |= weight > 0.;
                }
                PoseOp::AimOffset {
                    input,
                    alpha,
                    alpha_parameter,
                    ..
                } => {
                    let weight = alpha_parameter
                        .map_or(*alpha, |p| self.machine.pose_float(p))
                        .clamp(0., 1.);
                    nodes[i].weight = weight;
                    nodes[*input].active = true;
                }
                PoseOp::BlendList {
                    index,
                    inputs,
                    blend_time,
                    curve,
                } => {
                    let target = self.machine.pose_index(*index).min(inputs.len() - 1);
                    nodes[inputs[target]].active = true;
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let state = self
                        .history
                        .peek()
                        .and_then(|s| s.blend_lists.get(slot))
                        .copied()
                        .unwrap_or_default();
                    if *blend_time > 0.
                        && *curve != TransitionCurve::Inertialize
                        && let Some(prev_active) = state.active
                    {
                        if prev_active != target {
                            if dt < *blend_time {
                                nodes[inputs[prev_active]].active = true;
                            }
                        } else if let Some((from_idx, elapsed)) = state.prev
                            && elapsed + dt < *blend_time
                        {
                            nodes[inputs[from_idx]].active = true;
                        }
                    }
                }
            }
        }
    }

    fn restore_input(&mut self, index: usize, input: usize) {
        if input + 1 != index {
            let r = self.bindings.pipeline.cache[input].unwrap();
            self.local.copy_from_slice(&self.pipeline.poses[r]);
            self.curves.copy_from(&self.pipeline.curves[r]);
            self.morph_clips.copy_from(&self.pipeline.morph_clips[r]);
        }
    }

    pub(in crate::animation) fn has_ground_node(&self) -> bool {
        !self.bindings.pipeline.grounds.is_empty()
    }

    pub(super) fn solve_pipeline(&mut self, surface: Surface<'_>) -> Result<()> {
        self.pipeline.solved = false;
        self.tracks_sampled = 0;
        self.curves.clear();
        self.morph_clips.clear();
        self.mark_active();
        self.pipeline.active_grounds.fill(false);
        self.pipeline.active_inertials.fill(false);
        self.pipeline.active_springs.fill(false);
        let mut gait = None;
        let mut max_inertia = 0.0_f32;
        let model = match surface {
            Surface::World { model, .. } => model,
            Surface::InPlace => Mat4::IDENTITY,
        };
        let node_count = self.pipeline.nodes.len();
        self.fk_cache.mark_all_dirty();
        let max_lod = self.max_bone_lod;
        for i in 0..node_count {
            let Node { active, weight } = self.pipeline.nodes[i];
            if !active {
                continue;
            }
            let op_clone = self.bindings.program.pose_plan.as_ref().unwrap()[i]
                .op
                .clone();
            match op_clone {
                PoseOp::Rest => {
                    if let Some(override_pose) = &self.input_pose_override {
                        self.local.copy_from_slice(override_pose);
                    } else {
                        self.local.copy_from_slice(&self.bindings.skeleton.rest);
                    }
                    if let Some(override_curves) = &self.input_curves_override {
                        self.curves.copy_from(override_curves);
                    } else {
                        self.curves.clear();
                    }
                    if let Some(override_morphs) = &self.input_morph_clips_override {
                        self.morph_clips.copy_from(override_morphs);
                    } else {
                        self.morph_clips.clear();
                    }
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::Machine { machine } => {
                    self.local.copy_from_slice(&self.bindings.skeleton.rest);
                    self.curves.clear();
                    self.morph_clips.clear();
                    if machine == 0 {
                        self.blend_base_samples_0()?;
                    } else {
                        self.blend_extra_machine_samples(machine - 1)?;
                    }
                    let w = self.smooth_machine_inertial(machine);
                    max_inertia = max_inertia.max(w);
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::Clip {
                    clip,
                    looping,
                    sync_to_machine,
                } => {
                    let p = &self.bindings.program;
                    let def = &p.source.clips[clip];
                    let len = def.end - def.start;
                    let time = if sync_to_machine {
                        def.start + self.machine.leader_phase(p) * len
                    } else {
                        let slot = self.bindings.pipeline.slot_by_inst[i];
                        let raw = self.history.clip_clocks.get(slot).copied().unwrap_or(0.);
                        let is_loop = looping.unwrap_or(def.looping);
                        let local_t = if is_loop && len > 0. {
                            raw.rem_euclid(f64::from(len)) as f32
                        } else {
                            (raw as f32).clamp(0., len)
                        };
                        (def.start + local_t).min(def.end)
                    };
                    let sampled = self.bindings.sample_with_cursor(
                        clip,
                        time,
                        max_lod,
                        &mut self.sample_cursors[clip],
                        &mut self.local,
                        &mut self.scratch_global,
                    )?;
                    self.curves.sample_clip(def, time);
                    self.bindings.sample_clip_morphs_into(
                        clip,
                        time,
                        &mut self.sample_cursors[clip],
                        &mut self.morph_clips,
                    );
                    self.tracks_sampled += sampled;
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::Slot { input, slot } => {
                    self.restore_input(i, input);
                    self.pipeline.nodes[i].weight = self.blend_slot_layers(slot)?;
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::Blend {
                    a,
                    b,
                    mask,
                    additive,
                    mesh_space,
                    ..
                } => {
                    if weight == 1. && mask.is_none() && !additive {
                        self.restore_input(i, b);
                    } else {
                        self.restore_input(i, a);
                        if weight > 0. {
                            let binding = &self.bindings.pipeline;
                            let r = binding.cache[b].unwrap();
                            let rhs_pose = &self.pipeline.poses[r];
                            let rhs_curves = &self.pipeline.curves[r];
                            let rhs_morphs = &self.pipeline.morph_clips[r];
                            let mask_slice = mask.and_then(|m| binding.masks[m].as_deref());
                            if additive && mesh_space {
                                blend_mesh_space_additive(
                                    &self.bindings.skeleton,
                                    &mut self.local,
                                    rhs_pose,
                                    &self.bindings.skeleton.rest,
                                    weight,
                                    mask_slice,
                                );
                            } else {
                                blend_lod(
                                    &mut self.local,
                                    rhs_pose,
                                    &self.bindings.skeleton.rest,
                                    weight,
                                    mask_slice,
                                    additive,
                                    &self.bindings.skeleton.bone_lod,
                                    max_lod,
                                );
                            }
                            self.curves
                                .blend_from_masked(rhs_curves, weight, mask_slice, additive);
                            self.morph_clips.blend_from_masked(
                                rhs_morphs,
                                weight,
                                mask_slice,
                                additive,
                            );
                        }
                    }
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::BlendList {
                    index,
                    inputs,
                    blend_time,
                    curve,
                } => {
                    let target = self.machine.pose_index(index).min(inputs.len() - 1);
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let dt = self.history.elapsed;
                    let (active_idx, fade_from) = {
                        let state = self.history.current();
                        if state.blend_lists.len() <= slot {
                            state
                                .blend_lists
                                .resize(slot + 1, BlendListState::default());
                        }
                        let st = &mut state.blend_lists[slot];
                        match st.active {
                            None => {
                                st.active = Some(target);
                                st.prev = None;
                            }
                            Some(cur) if cur != target => {
                                if blend_time > 0. && curve != TransitionCurve::Inertialize {
                                    st.prev = Some((cur, 0.));
                                } else {
                                    st.prev = None;
                                }
                                st.active = Some(target);
                            }
                            Some(_) => {}
                        }
                        if let Some((_, elapsed)) = &mut st.prev {
                            *elapsed += dt;
                            if *elapsed >= blend_time {
                                st.prev = None;
                            }
                        }
                        let fade_from = st.prev.map(|(from_idx, elapsed)| {
                            let t = (elapsed / blend_time).clamp(0., 1.);
                            (from_idx, eval_transition_curve(curve, t))
                        });
                        (st.active.unwrap(), fade_from)
                    };
                    let active_r = self.bindings.pipeline.cache[inputs[active_idx]].unwrap();
                    if let Some((from_idx, w)) = fade_from {
                        let from_r = self.bindings.pipeline.cache[inputs[from_idx]].unwrap();
                        self.local.copy_from_slice(&self.pipeline.poses[from_r]);
                        self.curves.copy_from(&self.pipeline.curves[from_r]);
                        self.morph_clips
                            .copy_from(&self.pipeline.morph_clips[from_r]);
                        blend_lod(
                            &mut self.local,
                            &self.pipeline.poses[active_r],
                            &self.bindings.skeleton.rest,
                            w,
                            None,
                            false,
                            &self.bindings.skeleton.bone_lod,
                            max_lod,
                        );
                        self.curves
                            .blend_from(&self.pipeline.curves[active_r], w, false);
                        self.morph_clips.blend_from(
                            &self.pipeline.morph_clips[active_r],
                            w,
                            false,
                        );
                        self.pipeline.nodes[i].weight = w;
                    } else {
                        self.local.copy_from_slice(&self.pipeline.poses[active_r]);
                        self.curves.copy_from(&self.pipeline.curves[active_r]);
                        self.morph_clips
                            .copy_from(&self.pipeline.morph_clips[active_r]);
                        self.pipeline.nodes[i].weight = 1.;
                    }
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::CachedPose { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                }
                PoseOp::SubGraph { input, .. } => {
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    if let Some(inp) = input {
                        self.restore_input(i, inp);
                    }
                    let sg_binding = &self.bindings.pipeline.sub_graphs[slot];
                    let child = &mut self.pipeline.sub_graphs[slot];
                    child.set_max_bone_lod(max_lod);
                    if input.is_some() {
                        let child_len = child.bindings.skeleton.rest.len();
                        let mut override_pose = child.bindings.skeleton.rest.clone();
                        match &sg_binding.remap_to_child {
                            None => override_pose.copy_from_slice(&self.local),
                            Some(map) => {
                                for (c_idx, dst) in
                                    override_pose.iter_mut().enumerate().take(child_len)
                                {
                                    if let Some(p_idx) = map[c_idx] {
                                        *dst = self.local[p_idx];
                                    }
                                }
                            }
                        }
                        child.input_pose_override = Some(override_pose);
                        child.input_curves_override = Some(self.curves.clone());
                        child.input_morph_clips_override = Some(self.morph_clips.clone());
                    } else {
                        child.input_pose_override = None;
                        child.input_curves_override = None;
                        child.input_morph_clips_override = None;
                    }
                    if child.bindings.program.pose_plan.is_some() {
                        child.solve_pipeline(surface)?;
                    } else {
                        child.solve_linear()?;
                    }
                    self.tracks_sampled += child.tracks_sampled;
                    match &sg_binding.remap_to_parent {
                        None => self.local.copy_from_slice(&child.local),
                        Some(map) => {
                            if input.is_none() {
                                self.local.copy_from_slice(&self.bindings.skeleton.rest);
                            }
                            for (p_idx, &c_opt) in map.iter().enumerate() {
                                if let Some(c_idx) = c_opt {
                                    self.local[p_idx] = child.local[c_idx];
                                }
                            }
                        }
                    }
                    self.curves.copy_from(&child.curves);
                    self.morph_clips.copy_from(&child.morph_clips);
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::AimOffset {
                    input, pose, mask, ..
                } => {
                    self.restore_input(i, input);
                    if weight > 0. {
                        let samples = pose.sample_weights(self.machine.values());
                        let b = &self.bindings;
                        let p = &b.program;
                        let leader_phase = self.machine.leader_phase(p);
                        self.scratch.copy_from_slice(&b.skeleton.rest);
                        self.curve_scratch.clear();
                        self.morph_scratch.clear();
                        let mut total = 0.0_f32;
                        for (clip_idx, sample_w) in samples {
                            if sample_w <= 0. {
                                continue;
                            }
                            let def = &p.source.clips[clip_idx];
                            let time = if def.looping {
                                def.start + leader_phase * (def.end - def.start)
                            } else {
                                def.start
                            };
                            let sampled = b.sample_with_cursor(
                                clip_idx,
                                time,
                                max_lod,
                                &mut self.sample_cursors[clip_idx],
                                &mut self.scratch2,
                                &mut self.scratch_global,
                            )?;
                            self.tracks_sampled += sampled;
                            total += sample_w;
                            let alpha = sample_w / total;
                            blend_lod(
                                &mut self.scratch,
                                &self.scratch2,
                                &b.skeleton.rest,
                                alpha,
                                None,
                                false,
                                &b.skeleton.bone_lod,
                                max_lod,
                            );
                            self.curve_scratch.blend_clip(def, time, alpha, false);
                            if !b.tracks[clip_idx].morph_tracks.is_empty()
                                || !self.morph_scratch.is_empty()
                            {
                                b.sample_clip_morphs_into(
                                    clip_idx,
                                    time,
                                    &mut self.sample_cursors[clip_idx],
                                    &mut self.morph_scratch2,
                                );
                                self.morph_scratch.blend_from(
                                    &self.morph_scratch2,
                                    alpha,
                                    false,
                                );
                            }
                        }
                        if total > 0. {
                            let mask_slice = mask.and_then(|m| b.pipeline.masks[m].as_deref());
                            blend_mesh_space_additive(
                                &b.skeleton,
                                &mut self.local,
                                &self.scratch,
                                &b.skeleton.rest,
                                weight,
                                mask_slice,
                            );
                            self.curves.blend_from_masked(
                                &self.curve_scratch,
                                weight,
                                mask_slice,
                                true,
                            );
                            self.morph_clips.blend_from_masked(
                                &self.morph_scratch,
                                weight,
                                mask_slice,
                                true,
                            );
                            self.fk_cache.mark_all_dirty();
                        }
                    }
                }
                PoseOp::Inertial { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let w = self.smooth_transition(slot);
                    self.pipeline.nodes[i].weight = w;
                    self.pipeline.active_inertials[slot] = true;
                    max_inertia = max_inertia.max(w);
                    if w > 0. {
                        self.fk_cache.mark_all_dirty();
                    }
                }
                PoseOp::Gait {
                    input,
                    stride_parameter,
                    yaw_parameter,
                } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let b = &self.bindings;
                    let rig = &b.pipeline.gaits[slot];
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
                    if stride != 1. {
                        self.fk_cache.mark_clean(u8::MAX);
                    } else if yaw != 0. {
                        self.fk_cache.mark_bone_dirty(&b.skeleton, rig.pelvis);
                    }
                    gait = Some((stride, yaw));
                }
                PoseOp::Ground { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let b = &self.bindings;
                    let rig = &b.pipeline.grounds[slot];
                    self.fk_cache.ensure_fk(
                        &b.skeleton,
                        &self.local,
                        &mut self.global,
                        max_lod,
                    )?;
                    let dt = self.history.elapsed;
                    let state = self.history.current();
                    if state.grounds.len() <= slot {
                        state.grounds.resize(slot + 1, Default::default());
                    }
                    state.grounds[slot].solve(
                        rig,
                        &b.skeleton,
                        &mut self.local,
                        &mut self.global,
                        surface,
                        dt,
                    )?;
                    self.pipeline.active_grounds[slot] = true;
                }
                PoseOp::Ik { input, constraints } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    self.apply_curve_ik_weights();
                    if constraints.is_empty() {
                        self.solve_ik()?;
                    } else {
                        self.solve_ik_subset(&constraints)?;
                    }
                }
                PoseOp::Fabrik { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let b = &self.bindings;
                    self.fk_cache.ensure_fk(
                        &b.skeleton,
                        &self.local,
                        &mut self.global,
                        max_lod,
                    )?;
                    b.skeleton.solve_fabrik(
                        &mut self.local,
                        &mut self.global,
                        &b.pipeline.fabriks[slot],
                    )?;
                }
                PoseOp::Twist { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    self.bindings.pipeline.twists[slot]
                        .apply(&self.bindings.skeleton, &mut self.local)?;
                    self.fk_cache.mark_all_dirty();
                }
                PoseOp::ModifyBone { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let b = &self.bindings;
                    self.fk_cache.ensure_fk(
                        &b.skeleton,
                        &self.local,
                        &mut self.global,
                        max_lod,
                    )?;
                    b.skeleton.apply_bone_overrides(
                        &mut self.local,
                        &mut self.global,
                        &b.pipeline.bone_mods[slot],
                    )?;
                }
                PoseOp::SpringBone { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                    let slot = self.bindings.pipeline.slot_by_inst[i];
                    let b = &self.bindings;
                    self.fk_cache.ensure_fk(
                        &b.skeleton,
                        &self.local,
                        &mut self.global,
                        max_lod,
                    )?;
                    let dt = self.history.elapsed;
                    let state = self.history.current();
                    if state.springs.len() <= slot {
                        state.springs.resize(slot + 1, Default::default());
                    }
                    b.pipeline.springs[slot].solve(
                        &b.skeleton,
                        &mut state.springs[slot],
                        &mut self.local,
                        &mut self.global,
                        model,
                        dt,
                    )?;
                    self.pipeline.active_springs[slot] = true;
                }
                PoseOp::Output { input } => {
                    if input + 1 != i {
                        self.restore_input(i, input);
                        self.fk_cache.mark_all_dirty();
                    }
                }
            }
            if let Some(r) = self.bindings.pipeline.cache[i] {
                self.pipeline.poses[r].copy_from_slice(&self.local);
                self.pipeline.curves[r].copy_from(&self.curves);
                self.pipeline.morph_clips[r].copy_from(&self.morph_clips);
            }
        }
        self.fk_cache.ensure_fk(
            &self.bindings.skeleton,
            &self.local,
            &mut self.global,
            max_lod,
        )?;
        if !self.bone_overrides.is_empty() {
            self.bindings.skeleton.apply_bone_overrides(
                &mut self.local,
                &mut self.global,
                &self.bone_overrides,
            )?;
        }
        if self.requires_history() || !self.bindings.pipeline.gaits.is_empty() {
            let active_grounds = std::mem::take(&mut self.pipeline.active_grounds);
            let active_inertials = std::mem::take(&mut self.pipeline.active_inertials);
            let active_springs = std::mem::take(&mut self.pipeline.active_springs);
            self.record_quality(
                &active_grounds,
                &active_inertials,
                &active_springs,
                max_inertia,
                gait,
            );
            self.pipeline.active_grounds = active_grounds;
            self.pipeline.active_inertials = active_inertials;
            self.pipeline.active_springs = active_springs;
        }
        self.history.elapsed = 0.;
        self.pipeline.solved = true;
        self.curves_solved = true;
        self.finalize_morphs();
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
