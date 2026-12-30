//! Compile an explicit pose graph to a single postorder evaluation pass.
use super::compile::{Names, names, resolve, valid_bone};
use super::*;
use std::collections::BTreeSet;
use std::f32::consts::PI;

const MAX_NODES: usize = 128;

#[derive(Clone, Copy)]
enum Visit {
    Unseen,
    Visiting,
    Emitted(usize),
}

struct Inputs<'a> {
    nodes: &'a [PoseNode],
    ids: Names,
    clips: &'a Names,
    parameters: &'a Names,
    definitions: &'a [Parameter],
    slots: Names,
    masks: Names,
}

pub(super) fn compile(
    source: &GraphSource,
    clips: &Names,
    parameters: &Names,
) -> Result<Option<Vec<PoseInstruction>>> {
    let Some(graph) = &source.pose_graph else {
        return Ok(None);
    };
    let nodes = &graph.nodes;
    ensure(nodes.len() <= MAX_NODES, "pose graph exceeds 128 nodes")?;
    let ids = names("pose node", nodes.iter().map(|n| &n.id))?;
    let mut output = None;
    let mut singletons = BTreeSet::new();
    let mut used_slots = BTreeSet::new();
    for (index, node) in nodes.iter().enumerate() {
        if !node.position.iter().all(|v| v.is_finite()) {
            return Err(Error(format!(
                "pose node '{}': non-finite position",
                node.id
            )));
        }
        let kind = match &node.kind {
            PoseNodeKind::Machine => "machine",
            PoseNodeKind::Output { .. } => {
                output = Some(index);
                "output"
            }
            PoseNodeKind::Ik { .. } => "IK",
            PoseNodeKind::Inertial { .. } => "inertial",
            PoseNodeKind::Gait { .. } => "gait",
            PoseNodeKind::Ground { .. } => "ground",
            PoseNodeKind::Slot { slot, .. } => {
                if !used_slots.insert(slot) {
                    return Err(Error(format!(
                        "pose node '{}': duplicate slot '{slot}'",
                        node.id
                    )));
                }
                continue;
            }
            PoseNodeKind::Rest | PoseNodeKind::Clip { .. } | PoseNodeKind::Blend { .. } => continue,
        };
        if !singletons.insert(kind) {
            return Err(Error(format!(
                "pose graph has multiple {kind} nodes at '{}'",
                node.id
            )));
        }
    }
    ensure(
        singletons.contains("machine"),
        "pose graph requires a machine node",
    )?;
    let output = output.ok_or_else(|| Error("pose graph requires an output node".into()))?;
    let inputs = Inputs {
        nodes,
        ids,
        clips,
        parameters,
        definitions: &source.parameters,
        slots: names("slot", source.slots.iter().map(|s| &s.name))?,
        masks: names("mask", source.masks.iter().map(|m| &m.name))?,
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

// Validate authoring paths within one stage. A gait and a ground stage can
// share the same skeleton. Joint identity and ancestry require rig binding.
fn validate_legs(pelvis: &str, spine: Option<&str>, legs: &[LegChain]) -> Result<()> {
    ensure(
        (1..=2).contains(&legs.len()),
        "expected one or two leg chains",
    )?;
    let mut used = BTreeSet::new();
    let bones = legs
        .iter()
        .flat_map(|leg| [leg.thigh.as_str(), leg.shin.as_str(), leg.ankle.as_str()]);
    for bone in std::iter::once(pelvis).chain(spine).chain(bones) {
        if !valid_bone(bone) || !used.insert(bone) {
            return Err(Error(format!("invalid or duplicate bone '{bone}'")));
        }
    }
    for leg in legs {
        if !leg.pole.iter().all(|v| v.is_finite()) {
            return Err(Error(format!("leg '{}': non-finite pole", leg.thigh)));
        }
        if !leg.sole_height.is_finite() || leg.sole_height < 0. {
            return Err(Error(format!("leg '{}': invalid sole_height", leg.thigh)));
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
        let op = match &def.kind {
            PoseNodeKind::Machine => PoseOp::Machine,
            PoseNodeKind::Rest => PoseOp::Rest,
            PoseNodeKind::Clip { clip } => PoseOp::Clip {
                clip: lookup(self.clips, "clip", clip)?,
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
                }
            }
            PoseNodeKind::Ik { input } => PoseOp::Ik {
                input: dependency("input", input)?,
            },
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
                validate_legs(pelvis, Some(spine), legs).map_err(|e| error(&e.0))?;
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
                validate_legs(pelvis, None, legs).map_err(|e| error(&e.0))?;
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
