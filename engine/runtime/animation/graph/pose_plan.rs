//! Compile an explicit pose graph to a single postorder evaluation pass.
use super::compile::{Names, names, resolve};
use super::*;
use std::collections::BTreeSet;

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
    let mut has_machine = false;
    let mut has_ik = false;
    let mut used_slots = BTreeSet::new();
    for (index, node) in nodes.iter().enumerate() {
        if !node.position.iter().all(|v| v.is_finite()) {
            return Err(Error(format!(
                "pose node '{}': non-finite position",
                node.id
            )));
        }
        match &node.kind {
            PoseNodeKind::Machine => {
                ensure(!has_machine, "pose graph has multiple machine nodes")?;
                has_machine = true;
            }
            PoseNodeKind::Output { .. } => {
                ensure(output.is_none(), "pose graph has multiple output nodes")?;
                output = Some(index);
            }
            PoseNodeKind::Ik { .. } => {
                ensure(!has_ik, "pose graph has multiple IK nodes")?;
                has_ik = true;
            }
            PoseNodeKind::Slot { slot, .. } if !used_slots.insert(slot) => {
                return Err(Error(format!(
                    "pose node '{}': duplicate slot '{slot}'",
                    node.id
                )));
            }
            _ => {}
        }
    }
    ensure(has_machine, "pose graph requires a machine node")?;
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
                let parameter = parameter
                    .as_ref()
                    .map(|name| {
                        let i = lookup(self.parameters, "parameter", name)?;
                        if !matches!(self.definitions[i].default, Value::Float(_)) {
                            return Err(error(&format!(
                                "blend parameter '{name}' must be a float"
                            )));
                        }
                        Ok(i)
                    })
                    .transpose()?;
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
