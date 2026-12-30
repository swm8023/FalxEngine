use super::super::timeline::compile_actions;
use super::*;
use std::mem::discriminant;

pub(super) type Names = BTreeMap<String, usize>;

pub(super) fn names<'a>(kind: &str, items: impl Iterator<Item = &'a String>) -> Result<Names> {
    let mut ids = Names::new();
    for (index, name) in items.enumerate() {
        if name.trim().is_empty() || ids.insert(name.clone(), index).is_some() {
            return Err(Error(format!("empty or duplicate {kind} name '{name}'")));
        }
    }
    Ok(ids)
}

pub(super) fn resolve(ids: &Names, kind: &str, name: &str) -> Result<usize> {
    ids.get(name)
        .copied()
        .ok_or_else(|| Error(format!("unknown {kind} '{name}'")))
}

pub(super) fn validate_value(parameter: &Parameter, value: Value) -> Result<()> {
    if discriminant(&value) != discriminant(&parameter.default) {
        return Err(Error(format!(
            "parameter '{}' expects {:?}, got {value:?}",
            parameter.name, parameter.default
        )));
    }
    if matches!(value, Value::Float(v) if !v.is_finite()) {
        return Err(Error(format!("non-finite parameter '{}'", parameter.name)));
    }
    Ok(())
}

pub(super) fn valid_bone(path: &str) -> bool {
    path.split('/')
        .all(|component| !component.trim().is_empty())
}

fn validate_bindings(source: &GraphSource) -> Result<()> {
    let masks = names("mask", source.masks.iter().map(|m| &m.name))?;
    for mask in &source.masks {
        names("branch", mask.branches.iter().map(|b| &b.bone))?;
        if mask.branches.is_empty()
            || mask
                .branches
                .iter()
                .any(|b| !valid_bone(&b.bone) || !(0.0..=1.0).contains(&b.weight))
        {
            return Err(Error(format!("invalid branches for mask '{}'", mask.name)));
        }
    }
    for slot in &source.slots {
        if let Some(name) = &slot.mask {
            resolve(&masks, "mask", name)
                .map_err(|e| Error(format!("slot '{}': {e}", slot.name)))?;
        }
    }
    names("socket", source.sockets.iter().map(|s| &s.name))?;
    for socket in &source.sockets {
        let norm: f32 = socket.rotation.iter().map(|v| v * v).sum();
        if !valid_bone(&socket.bone)
            || !socket.translation.iter().all(|v| v.is_finite())
            || !norm.is_finite()
            || norm <= 1e-10
        {
            return Err(Error(format!(
                "invalid bone or transform for socket '{}'",
                socket.name
            )));
        }
    }
    Ok(())
}

fn validate_tracks(clip: &Clip) -> Result<()> {
    let err = |msg: &str| Error(format!("clip '{}': {msg}", clip.name));
    if clip.asset.is_nil() {
        return Err(err("missing clip asset UID"));
    }
    if clip
        .motion_bone
        .as_deref()
        .is_some_and(|path| !valid_bone(path))
    {
        return Err(err("invalid motion bone path"));
    }
    let range = 0.0..=clip.end - clip.start;
    if clip.motion.iter().any(|key| {
        !range.contains(&key.time)
            || !key.yaw.is_finite()
            || !key.translation.iter().all(|v| v.is_finite())
    }) || clip
        .motion
        .windows(2)
        .any(|pair| pair[0].time >= pair[1].time)
    {
        return Err(err("invalid or unordered motion keys"));
    }
    names("curve", clip.curves.iter().map(|c| &c.name))?;
    for curve in &clip.curves {
        if curve.keys.is_empty()
            || curve
                .keys
                .iter()
                .any(|[t, v]| !range.contains(t) || !v.is_finite())
            || curve.keys.windows(2).any(|pair| pair[0][0] >= pair[1][0])
        {
            return Err(err(&format!(
                "invalid or unordered keys for curve '{}'",
                curve.name
            )));
        }
    }
    Ok(())
}

fn predicate(c: &Condition, source: &GraphSource, parameters: &Names) -> Result<Predicate> {
    let input = resolve(parameters, "parameter", &c.parameter)?;
    validate_value(&source.parameters[input], c.value)?;
    if matches!(c.value, Value::Bool(_) | Value::Trigger(_)) && !matches!(c.op, Op::Eq | Op::Ne) {
        return Err(Error(format!(
            "parameter '{}' only supports eq and ne",
            c.parameter
        )));
    }
    Ok(Predicate {
        input,
        op: c.op,
        value: c.value,
    })
}

// A group member has at most one parent and an alias has one referent.
// Resolve either forest iteratively, including unused definitions and links
// outside the entry chain. Each new chain is reversed into dependency order.
fn dependency_order(ids: &Names, links: &[Option<usize>], kind: &str) -> Result<Vec<usize>> {
    let mut seen = vec![false; links.len()];
    let mut order = Vec::with_capacity(links.len());
    for start in 0..links.len() {
        let base = order.len();
        let mut next = Some(start);
        while let Some(i) = next {
            if seen[i] {
                if order[base..].contains(&i) {
                    let name = ids.iter().find(|(_, id)| **id == i).unwrap().0;
                    return Err(Error(format!("{kind} cycle at '{name}'")));
                }
                break;
            }
            seen[i] = true;
            order.push(i);
            next = links[i];
        }
        order[base..].reverse();
    }
    Ok(order)
}

// Node indices [0, state_count) refer to leaf states, followed by groups.
struct Hierarchy {
    ids: Names,
    parents: Vec<Option<usize>>,
    entries: Vec<usize>,
    state_count: usize,
}

impl Hierarchy {
    fn new(source: &GraphSource) -> Result<Self> {
        let ids = names(
            "state or group",
            source
                .states
                .iter()
                .map(|s| &s.name)
                .chain(source.groups.iter().map(|g| &g.name)),
        )?;
        ensure(
            !ids.contains_key("*"),
            "'*' is reserved for global transitions",
        )?;
        let state_count = source.states.len();
        let mut parents = vec![None; ids.len()];
        let mut entries: Vec<_> = (0..ids.len()).collect();
        for (i, group) in source.groups.iter().enumerate() {
            let owner = state_count + i;
            for member in &group.members {
                let id = resolve(&ids, "group member", member)?;
                if parents[id].replace(owner).is_some() {
                    return Err(Error(format!(
                        "member '{member}' appears more than once in groups"
                    )));
                }
            }
            let initial = resolve(&ids, "group entry", &group.initial)?;
            if parents[initial] != Some(owner) {
                return Err(Error(format!(
                    "group '{}' entry '{}' must be a direct member",
                    group.name, group.initial
                )));
            }
            entries[owner] = initial;
        }
        for id in dependency_order(&ids, &parents, "group membership")?
            .into_iter()
            .rev()
        {
            entries[id] = entries[entries[id]];
        }
        Ok(Self {
            ids,
            parents,
            entries,
            state_count,
        })
    }

    fn entry(&self, name: &str) -> Result<usize> {
        Ok(self.entries[resolve(&self.ids, "state or group", name)?])
    }

    fn groups(&self, mut node: usize) -> Vec<usize> {
        let mut path = Vec::new();
        while let Some(owner) = self.parents[node] {
            path.push(owner - self.state_count);
            node = owner;
        }
        path.reverse();
        path
    }
}

fn compile_poses(
    source: &GraphSource,
    clips: &Names,
    parameters: &Names,
    origins: &[usize],
) -> Result<(Names, Vec<Pose>)> {
    let ids = names("pose", source.poses.iter().map(|s| &s.name))?;
    let links = source
        .poses
        .iter()
        .map(|s| match &s.pose {
            SourcePose::Reference { name } => resolve(&ids, "pose", name).map(Some),
            _ => Ok(None),
        })
        .collect::<Result<Vec<_>>>()?;
    let mut shared = Names::new();
    let mut poses = Vec::new();
    for i in dependency_order(&ids, &links, "pose reference")? {
        let def = &source.poses[i];
        let compiled = Pose::compile(&def.pose, source, clips, parameters, origins, &shared)
            .map_err(|e| Error(format!("pose '{}': {e}", def.name)))?;
        let index = match compiled {
            Pose::Shared(existing) => existing,
            pose => {
                poses.push(pose);
                poses.len() - 1
            }
        };
        shared.insert(def.name.clone(), index);
    }
    Ok((shared, poses))
}

fn check_paths(program: &Program) -> Result<()> {
    let states = &program.states;
    let source = &program.source;
    let initial = program.initial;
    let mut seen = vec![false; states.len()];
    let mut pending = vec![initial];
    seen[initial] = true;
    while let Some(i) = pending.pop() {
        for edge in program.exits(i) {
            if !seen[edge.target] {
                seen[edge.target] = true;
                pending.push(edge.target);
            }
        }
    }
    if let Some(i) = seen.iter().position(|&found| !found) {
        return Err(Error(format!(
            "unreachable state '{}'",
            source.states[i].name
        )));
    }

    // Only unconditional, ungated cuts are guaranteed to spin. Opposing
    // guarded exits (e.g. speed < 1 and speed >= 1) are normal state changes.
    // Topological peeling avoids recursion on long authoring graphs.
    let immediate =
        |edge: &&Exit| edge.duration == 0. && edge.phase == 0. && edge.conditions.is_empty();
    let mut incoming = vec![0usize; states.len()];
    for i in 0..states.len() {
        for edge in program.exits(i).filter(immediate) {
            incoming[edge.target] += 1;
        }
    }
    pending.extend((0..states.len()).filter(|&i| incoming[i] == 0));
    while let Some(i) = pending.pop() {
        for edge in program.exits(i).filter(immediate) {
            incoming[edge.target] -= 1;
            if incoming[edge.target] == 0 {
                pending.push(edge.target);
            }
        }
    }
    if let Some(i) = incoming.iter().position(|&n| n > 0) {
        return Err(Error(format!(
            "zero-time transition cycle at or before state '{}'",
            source.states[i].name
        )));
    }
    Ok(())
}

impl Program {
    /// Resolve all names used by playback once. An in-memory graph may bind
    /// directly to a rig, so the skeleton UID is required by Cook, not here.
    pub fn compile(source: GraphSource) -> Result<Self> {
        ensure(!source.uid.is_nil(), "missing animation graph UID")?;
        let parameters = names("parameter", source.parameters.iter().map(|p| &p.name))?;
        for parameter in &source.parameters {
            validate_value(parameter, parameter.default)?;
        }
        let clips = names("clip", source.clips.iter().map(|c| &c.name))?;
        let hierarchy = Hierarchy::new(&source)?;
        let initial = hierarchy.entry(&source.initial)?;
        ensure(
            source.layout.values().flatten().all(|v| v.is_finite()),
            "invalid graph layout coordinates",
        )?;
        validate_bindings(&source)?;
        // This also checks clip ranges/speeds, slot names, notify sockets and
        // marker bounds before building the synchronization maps.
        let actions = compile_actions(&source)?;
        let pose_plan = pose_plan::compile(&source, &clips, &parameters)?;
        let mut marker_origins = Vec::with_capacity(source.clips.len());
        for clip in &source.clips {
            validate_tracks(clip)?;
            marker_origins.push(sync::origin(clip)?);
        }
        let (shared, poses) = compile_poses(&source, &clips, &parameters, &marker_origins)?;
        let mut states = Vec::with_capacity(source.states.len());
        for (i, state) in source.states.iter().enumerate() {
            let pose = Pose::compile(
                &state.pose,
                &source,
                &clips,
                &parameters,
                &marker_origins,
                &shared,
            )
            .map_err(|e| Error(format!("state '{}': {e}", state.name)))?;
            states.push(StatePlan {
                pose,
                exits: Vec::new(),
                groups: hierarchy.groups(i),
            });
        }
        let mut group_exits = vec![Vec::new(); source.groups.len()];
        let mut global_exits = Vec::new();
        for edge in &source.transitions {
            let target = hierarchy.entry(&edge.to)?;
            let exits = if edge.from == "*" {
                &mut global_exits
            } else {
                let from = resolve(&hierarchy.ids, "state or group", &edge.from)?;
                if from < states.len() {
                    &mut states[from].exits
                } else {
                    &mut group_exits[from - states.len()]
                }
            };
            let phase = edge.exit_phase.unwrap_or(0.);
            let error = |msg: &str| {
                Error(format!(
                    "transition '{}' -> '{}': {msg}",
                    edge.from, edge.to
                ))
            };
            if !edge.duration.is_finite() || edge.duration < 0. || !(0.0..=1.0).contains(&phase) {
                return Err(error("invalid duration or exit phase"));
            }
            let conditions = edge
                .conditions
                .iter()
                .map(|c| predicate(c, &source, &parameters))
                .collect::<Result<_>>()
                .map_err(|e| error(&e.0))?;
            exits.push(Exit {
                target,
                duration: edge.duration,
                phase,
                conditions,
                interrupt: edge.interrupt,
            });
        }
        let program = Self {
            source,
            actions,
            pose_plan,
            parameters,
            initial,
            states,
            marker_origins,
            poses,
            group_exits,
            global_exits,
        };
        check_paths(&program)?;
        Ok(program)
    }
}
