//! Compile an explicit V2 pose graph to a single postorder evaluation pass.
use super::compile::{Names, names, resolve, valid_bone};
use super::*;
use std::collections::BTreeSet;
use std::f32::consts::PI;

pub(crate) const MAX_NODES: usize = 512;

#[derive(Clone, Copy)]
enum Visit {
    Unseen,
    Visiting,
    Emitted(usize),
}

struct Inputs<'a> {
    source: &'a GraphSource,
    nodes: &'a [PoseNode],
    ids: Names,
    cached_poses: Names,
    clips: &'a Names,
    parameters: &'a Names,
    definitions: &'a [Parameter],
    origins: &'a [usize],
    shared: &'a Names,
    machines: &'a Names,
    slots: Names,
    masks: Names,
    ik: Names,
}

fn ik_name(constraint: &IkConstraint) -> &String {
    match constraint {
        IkConstraint::Aim { name, .. } | IkConstraint::Limb { name, .. } => name,
    }
}

pub(super) fn compile(
    source: &GraphSource,
    clips: &Names,
    parameters: &Names,
    origins: &[usize],
    shared: &Names,
    machines: &Names,
) -> Result<Option<Vec<PoseInstruction>>> {
    let Some(graph) = &source.pose_graph else {
        return Ok(None);
    };
    let nodes = &graph.nodes;
    ensure(nodes.len() <= MAX_NODES, "pose graph exceeds 512 nodes")?;
    let ids = names("pose node", nodes.iter().map(|n| &n.id))?;
    let mut output = None;
    let mut cached_poses = Names::new();
    for (index, node) in nodes.iter().enumerate() {
        if !node.position.iter().all(|v| v.is_finite()) {
            return Err(Error(format!(
                "pose node '{}': non-finite position",
                node.id
            )));
        }
        match &node.kind {
            PoseNodeKind::Output { .. } => {
                if output.replace(index).is_some() {
                    return Err(Error(format!(
                        "pose graph has multiple output nodes at '{}'",
                        node.id
                    )));
                }
            }
            PoseNodeKind::CachedPose { name, .. }
                if name.trim().is_empty() || cached_poses.insert(name.clone(), index).is_some() =>
            {
                return Err(Error(format!(
                    "pose node '{}': empty or duplicate cached pose name '{name}'",
                    node.id
                )));
            }
            _ => {}
        }
    }
    let output = output.ok_or_else(|| Error("pose graph requires an output node".into()))?;
    let inputs = Inputs {
        source,
        nodes,
        ids,
        cached_poses,
        clips,
        parameters,
        definitions: &source.parameters,
        origins,
        shared,
        machines,
        slots: names("slot", source.slots.iter().map(|s| &s.name))?,
        masks: names("mask", source.masks.iter().map(|m| &m.name))?,
        ik: names("IK constraint", source.ik.iter().map(ik_name))?,
    };
    let mut visits = vec![Visit::Unseen; nodes.len()];
    let mut plan = Vec::with_capacity(nodes.len());
    inputs.emit(output, &mut visits, &mut plan)?;
    if let Some(i) = visits.iter().position(|v| matches!(v, Visit::Unseen)) {
        return Err(Error(format!(
            "pose node '{}' is disconnected from output",
            nodes[i].id
        )));
    }
    Ok(Some(plan))
}

fn valid_vec3(v: [f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn valid_axis(v: [f32; 3]) -> bool {
    let norm_sq: f32 = v.iter().map(|c| c * c).sum();
    valid_vec3(v) && norm_sq.is_finite() && norm_sq > 1e-10
}

fn valid_quat(q: [f32; 4]) -> bool {
    let norm_sq: f32 = q.iter().map(|c| c * c).sum();
    q.iter().all(|c| c.is_finite()) && norm_sq.is_finite() && norm_sq > 1e-10
}

// Validate authoring paths within one stage. A gait and a ground stage can
// share the same skeleton. Joint identity and ancestry require rig binding.
fn validate_legs(pelvis: &str, spines: &[&str], legs: &[LegChain]) -> Result<()> {
    ensure(
        (1..=8).contains(&legs.len()),
        "expected between 1 and 8 leg chains",
    )?;
    let mut used = BTreeSet::new();
    let bones = legs
        .iter()
        .flat_map(|leg| [leg.thigh.as_str(), leg.shin.as_str(), leg.ankle.as_str()]);
    for bone in std::iter::once(pelvis)
        .chain(spines.iter().copied())
        .chain(bones)
    {
        if !valid_bone(bone) || !used.insert(bone) {
            return Err(Error(format!("invalid or duplicate bone '{bone}'")));
        }
    }
    for leg in legs {
        if !valid_vec3(leg.pole) {
            return Err(Error(format!("leg '{}': non-finite pole", leg.thigh)));
        }
        if !leg.sole_height.is_finite() || leg.sole_height < 0. {
            return Err(Error(format!("leg '{}': invalid sole_height", leg.thigh)));
        }
    }
    Ok(())
}

fn validate_fabrik(chains: &[FabrikChainDef]) -> Result<()> {
    ensure(!chains.is_empty(), "fabrik requires at least one chain")?;
    names("FABRIK chain", chains.iter().map(|c| &c.name))?;
    for chain in chains {
        let err = |msg: &str| Error(format!("FABRIK chain '{}': {msg}", chain.name));
        if chain.bones.len() < 2 {
            return Err(err("requires at least two bones"));
        }
        let mut bones = BTreeSet::new();
        for bone in &chain.bones {
            if !valid_bone(bone) || !bones.insert(bone.as_str()) {
                return Err(err(&format!("invalid or duplicate bone '{bone}'")));
            }
        }
        if !valid_vec3(chain.target) {
            return Err(err("non-finite target"));
        }
        if chain.max_iterations == 0 {
            return Err(err("max_iterations must be at least 1"));
        }
        if !chain.tolerance.is_finite() || chain.tolerance <= 0. {
            return Err(err("tolerance must be finite and positive"));
        }
        if !(0.0..=1.0).contains(&chain.weight) {
            return Err(err("weight must be finite and within 0..1"));
        }
        let mut limited = BTreeSet::new();
        for limit in &chain.limits {
            if !valid_bone(&limit.bone)
                || !bones.contains(limit.bone.as_str())
                || !limited.insert(limit.bone.as_str())
            {
                return Err(err(&format!(
                    "limit bone '{}' must be a unique member of chain",
                    limit.bone
                )));
            }
            match limit.kind {
                JointLimitKind::Cone { axis, max_angle } => {
                    if !valid_axis(axis) {
                        return Err(err("cone limit requires a non-zero finite axis"));
                    }
                    if !(0.0..=PI).contains(&max_angle) {
                        return Err(err("cone max_angle must be within 0..pi"));
                    }
                }
                JointLimitKind::Hinge {
                    axis,
                    min_angle,
                    max_angle,
                } => {
                    if !valid_axis(axis) {
                        return Err(err("hinge limit requires a non-zero finite axis"));
                    }
                    if !min_angle.is_finite()
                        || !max_angle.is_finite()
                        || min_angle > max_angle
                        || min_angle < -PI
                        || max_angle > PI
                    {
                        return Err(err("hinge angles must satisfy -pi <= min <= max <= pi"));
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_twist(rules: &[TwistRuleDef]) -> Result<()> {
    ensure(!rules.is_empty(), "twist requires at least one rule")?;
    for rule in rules {
        if !valid_bone(&rule.source) {
            return Err(Error(format!(
                "invalid twist source bone '{}'",
                rule.source
            )));
        }
        if !valid_axis(rule.axis) {
            return Err(Error(format!(
                "twist rule '{}': axis must be finite and non-zero",
                rule.source
            )));
        }
        if rule.targets.is_empty() {
            return Err(Error(format!(
                "twist rule '{}': requires at least one target",
                rule.source
            )));
        }
        let mut seen = BTreeSet::new();
        for target in &rule.targets {
            if !valid_bone(&target.bone) || !seen.insert(target.bone.as_str()) {
                return Err(Error(format!(
                    "twist rule '{}': invalid or duplicate target bone '{}'",
                    rule.source, target.bone
                )));
            }
            if !target.weight.is_finite() {
                return Err(Error(format!(
                    "twist rule '{}': non-finite weight for '{}'",
                    rule.source, target.bone
                )));
            }
        }
    }
    Ok(())
}

fn validate_modify_bone(ops: &[BoneModifyDef]) -> Result<()> {
    ensure(!ops.is_empty(), "modify_bone requires at least one op")?;
    for op in ops {
        if !valid_bone(&op.bone) {
            return Err(Error(format!("invalid modify_bone path '{}'", op.bone)));
        }
        if !(0.0..=1.0).contains(&op.weight) {
            return Err(Error(format!(
                "modify_bone '{}': weight must be within 0..1",
                op.bone
            )));
        }
        if op.translation.is_some_and(|t| !valid_vec3(t)) {
            return Err(Error(format!(
                "modify_bone '{}': non-finite translation",
                op.bone
            )));
        }
        if op.rotation.is_some_and(|r| !valid_quat(r)) {
            return Err(Error(format!(
                "modify_bone '{}': invalid rotation quaternion",
                op.bone
            )));
        }
        if op.scale.is_some_and(|s| !valid_vec3(s)) {
            return Err(Error(format!(
                "modify_bone '{}': non-finite scale",
                op.bone
            )));
        }
    }
    Ok(())
}

fn validate_spring_bone(chains: &[SpringChainDef], colliders: &[SpringColliderDef]) -> Result<()> {
    ensure(
        !chains.is_empty(),
        "spring_bone requires at least one chain",
    )?;
    names("spring chain", chains.iter().map(|c| &c.name))?;
    for chain in chains {
        let err = |msg: &str| Error(format!("spring chain '{}': {msg}", chain.name));
        if chain.bones.len() < 2 {
            return Err(err("requires at least two bones"));
        }
        let mut seen = BTreeSet::new();
        for bone in &chain.bones {
            if !valid_bone(bone) || !seen.insert(bone.as_str()) {
                return Err(err(&format!("invalid or duplicate bone '{bone}'")));
            }
        }
        if !(0.0..=1.0).contains(&chain.stiffness) {
            return Err(err("stiffness must be within 0..1"));
        }
        if !(0.0..=1.0).contains(&chain.damping) {
            return Err(err("damping must be within 0..1"));
        }
        if !valid_vec3(chain.gravity) || !valid_vec3(chain.wind) {
            return Err(err("non-finite gravity or wind"));
        }
        if !(0.0..=PI).contains(&chain.max_angle) || chain.max_angle == 0. {
            return Err(err("max_angle must be within (0, pi]"));
        }
        if !chain.radius.is_finite() || chain.radius < 0. {
            return Err(err("radius must be finite and non-negative"));
        }
        if !(0.0..=1.0).contains(&chain.weight) {
            return Err(err("weight must be within 0..1"));
        }
    }
    for collider in colliders {
        if !valid_bone(&collider.bone) {
            return Err(Error(format!(
                "invalid spring collider bone '{}'",
                collider.bone
            )));
        }
        if !valid_vec3(collider.offset) || collider.end_offset.is_some_and(|end| !valid_vec3(end)) {
            return Err(Error(format!(
                "spring collider '{}': non-finite offset",
                collider.bone
            )));
        }
        if !collider.radius.is_finite() || collider.radius <= 0. {
            return Err(Error(format!(
                "spring collider '{}': radius must be finite and positive",
                collider.bone
            )));
        }
    }
    Ok(())
}

impl Inputs<'_> {
    // Depth is bounded by MAX_NODES. Visit blend inputs in authored port order
    // so source array order and canvas coordinates never affect evaluation.
    fn emit(
        &self,
        node: usize,
        visits: &mut [Visit],
        plan: &mut Vec<PoseInstruction>,
    ) -> Result<usize> {
        let def = &self.nodes[node];
        match visits[node] {
            Visit::Emitted(index) => return Ok(index),
            Visit::Visiting => return Err(Error(format!("pose graph cycle at '{}'", def.id))),
            Visit::Unseen => visits[node] = Visit::Visiting,
        }

        let error = |message: &str| Error(format!("pose node '{}': {message}", def.id));
        let lookup =
            |map: &Names, kind: &str, name: &str| resolve(map, kind, name).map_err(|e| error(&e.0));
        let float_parameter = |role: &str, parameter: &Option<String>| {
            parameter
                .as_ref()
                .map(|name| {
                    let i = lookup(self.parameters, "parameter", name)?;
                    if !matches!(self.definitions[i].default, Value::Float(_)) {
                        return Err(error(&format!("{role} parameter '{name}' must be a float")));
                    }
                    Ok(i)
                })
                .transpose()
        };
        let mut dependency = |port: &str, id: &str| {
            let source = lookup(&self.ids, port, id)?;
            self.emit(source, visits, plan)
        };

        if let PoseNodeKind::UseCachedPose { name } = &def.kind {
            let target = lookup(&self.cached_poses, "cached pose", name)?;
            let index = self.emit(target, visits, plan)?;
            visits[node] = Visit::Emitted(index);
            return Ok(index);
        }

        let op = match &def.kind {
            PoseNodeKind::UseCachedPose { .. } => unreachable!(),
            PoseNodeKind::Machine { machine } => {
                let machine = match machine {
                    None => 0,
                    Some(name) => lookup(self.machines, "machine", name)?,
                };
                PoseOp::Machine { machine }
            }
            PoseNodeKind::Rest => PoseOp::Rest,
            PoseNodeKind::Clip {
                clip,
                looping,
                sync_to_machine,
            } => PoseOp::Clip {
                clip: lookup(self.clips, "clip", clip)?,
                looping: *looping,
                sync_to_machine: sync_to_machine.unwrap_or(true),
            },
            PoseNodeKind::Slot { input, slot } => PoseOp::Slot {
                input: dependency("input", input)?,
                slot: lookup(&self.slots, "slot", slot)?,
            },
            PoseNodeKind::Blend {
                a,
                b,
                alpha,
                parameter,
                mask,
                additive,
                mesh_space,
            } => {
                if !(0.0..=1.0).contains(alpha) {
                    return Err(error("blend alpha must be finite and within 0..1"));
                }
                let parameter = float_parameter("blend", parameter)?;
                let mask = mask
                    .as_ref()
                    .map(|name| lookup(&self.masks, "mask", name))
                    .transpose()?;
                PoseOp::Blend {
                    a: dependency("input a", a)?,
                    b: dependency("input b", b)?,
                    alpha: *alpha,
                    parameter,
                    mask,
                    additive: *additive,
                    mesh_space: *mesh_space,
                }
            }
            PoseNodeKind::BlendList {
                index,
                inputs,
                blend_time,
                curve,
            } => {
                let param = lookup(self.parameters, "parameter", index)?;
                if !matches!(
                    self.definitions[param].default,
                    Value::Int(_) | Value::Bool(_)
                ) {
                    return Err(error(&format!(
                        "blend_list index parameter '{index}' must be an int or bool"
                    )));
                }
                if inputs.is_empty() {
                    return Err(error("blend_list requires at least one input"));
                }
                if !blend_time.is_finite() || *blend_time < 0. {
                    return Err(error(
                        "blend_list blend_time must be finite and non-negative",
                    ));
                }
                let mut compiled = Vec::with_capacity(inputs.len());
                for input in inputs {
                    compiled.push(dependency("blend_list input", input)?);
                }
                PoseOp::BlendList {
                    index: param,
                    inputs: compiled,
                    blend_time: *blend_time,
                    curve: *curve,
                }
            }
            PoseNodeKind::CachedPose { input, .. } => PoseOp::CachedPose {
                input: dependency("input", input)?,
            },
            PoseNodeKind::SubGraph {
                graph,
                parameters,
                input,
            } => {
                if graph.is_nil() {
                    return Err(error("subgraph requires a non-nil asset UID"));
                }
                if *graph == self.source.uid {
                    return Err(error("subgraph cannot reference its own graph UID"));
                }
                let mut targets = BTreeSet::new();
                let mut mapped = Vec::with_capacity(parameters.len());
                for entry in parameters {
                    if entry.target.trim().is_empty() || !targets.insert(entry.target.as_str()) {
                        return Err(error(&format!(
                            "empty or duplicate subgraph target parameter '{}'",
                            entry.target
                        )));
                    }
                    let src_idx = lookup(self.parameters, "parameter", &entry.source)?;
                    mapped.push((entry.target.clone(), src_idx));
                }
                let input = input
                    .as_ref()
                    .map(|id| dependency("input", id))
                    .transpose()?;
                PoseOp::SubGraph {
                    graph: *graph,
                    input,
                    parameters: mapped,
                }
            }
            PoseNodeKind::AimOffset {
                input,
                x,
                y,
                samples,
                alpha,
                alpha_parameter,
                mask,
            } => {
                if !(0.0..=1.0).contains(alpha) {
                    return Err(error("aim_offset alpha must be finite and within 0..1"));
                }
                let alpha_parameter = float_parameter("aim_offset alpha", alpha_parameter)?;
                let mask = mask
                    .as_ref()
                    .map(|name| lookup(&self.masks, "mask", name))
                    .transpose()?;
                let compiled_pose = Pose::compile(
                    &SourcePose::Blend2d {
                        x: x.clone(),
                        y: y.clone(),
                        samples: samples.clone(),
                    },
                    self.source,
                    self.clips,
                    self.parameters,
                    self.origins,
                    self.shared,
                )
                .map_err(|e| error(&e.0))?;
                let Pose::Plane {
                    x: x_idx, y: y_idx, ..
                } = &compiled_pose
                else {
                    unreachable!("Blend2d always compiles to Pose::Plane")
                };
                let (x_idx, y_idx) = (*x_idx, *y_idx);
                PoseOp::AimOffset {
                    input: dependency("input", input)?,
                    x: x_idx,
                    y: y_idx,
                    pose: compiled_pose,
                    alpha: *alpha,
                    alpha_parameter,
                    mask,
                }
            }
            PoseNodeKind::Ik { input, constraints } => {
                let mut seen = BTreeSet::new();
                let mut resolved = Vec::with_capacity(constraints.len());
                for name in constraints {
                    let idx = lookup(&self.ik, "IK constraint", name)?;
                    if !seen.insert(idx) {
                        return Err(error(&format!("duplicate IK constraint '{name}'")));
                    }
                    resolved.push(idx);
                }
                PoseOp::Ik {
                    input: dependency("input", input)?,
                    constraints: resolved,
                }
            }
            PoseNodeKind::Fabrik { input, chains } => {
                validate_fabrik(chains).map_err(|e| error(&e.0))?;
                PoseOp::Fabrik {
                    input: dependency("input", input)?,
                }
            }
            PoseNodeKind::Twist { input, rules } => {
                validate_twist(rules).map_err(|e| error(&e.0))?;
                PoseOp::Twist {
                    input: dependency("input", input)?,
                }
            }
            PoseNodeKind::ModifyBone { input, ops } => {
                validate_modify_bone(ops).map_err(|e| error(&e.0))?;
                PoseOp::ModifyBone {
                    input: dependency("input", input)?,
                }
            }
            PoseNodeKind::SpringBone {
                input,
                chains,
                colliders,
            } => {
                validate_spring_bone(chains, colliders).map_err(|e| error(&e.0))?;
                PoseOp::SpringBone {
                    input: dependency("input", input)?,
                }
            }
            PoseNodeKind::Inertial { input, duration } => {
                if !(0.01..=1.0).contains(duration) {
                    return Err(error("inertial duration must be within 0.01..1 seconds"));
                }
                PoseOp::Inertial {
                    input: dependency("input", input)?,
                }
            }
            PoseNodeKind::Gait {
                input,
                pelvis,
                spine,
                spines,
                legs,
                stride,
                yaw,
                stride_parameter,
                yaw_parameter,
            } => {
                if !(0.25..=2.0).contains(stride) {
                    return Err(error("gait stride must be within 0.25..2"));
                }
                if !(-PI..=PI).contains(yaw) {
                    return Err(error("gait yaw must be within -pi..pi radians"));
                }
                let spine_bones: Vec<&str> = if !spines.is_empty() {
                    let mut sum = 0.0_f32;
                    for sw in spines {
                        if !sw.weight.is_finite() || sw.weight < 0. {
                            return Err(error(
                                "gait spine weights must be finite and non-negative",
                            ));
                        }
                        sum += sw.weight;
                    }
                    if !sum.is_finite() || sum <= 0. {
                        return Err(error("gait spine weights must sum to a positive value"));
                    }
                    spines.iter().map(|sw| sw.bone.as_str()).collect()
                } else {
                    vec![spine.as_str()]
                };
                validate_legs(pelvis, &spine_bones, legs).map_err(|e| error(&e.0))?;
                PoseOp::Gait {
                    input: dependency("input", input)?,
                    stride_parameter: float_parameter("stride", stride_parameter)?,
                    yaw_parameter: float_parameter("yaw", yaw_parameter)?,
                }
            }
            PoseNodeKind::Ground {
                input,
                pelvis,
                legs,
                plant,
                release,
                max_distance,
                max_pelvis,
            } => {
                if !(max_distance.is_finite()
                    && *plant >= 0.
                    && plant < release
                    && release <= max_distance)
                {
                    return Err(error(
                        "ground requires 0 <= plant < release <= max_distance",
                    ));
                }
                if !(0.0..=*max_distance).contains(max_pelvis) {
                    return Err(error("max_pelvis must be within 0..max_distance"));
                }
                validate_legs(pelvis, &[], legs).map_err(|e| error(&e.0))?;
                PoseOp::Ground {
                    input: dependency("input", input)?,
                }
            }
            PoseNodeKind::Output { input } => PoseOp::Output {
                input: dependency("input", input)?,
            },
        };
        let index = plan.len();
        plan.push(PoseInstruction { node, op });
        visits[node] = Visit::Emitted(index);
        Ok(index)
    }
}
