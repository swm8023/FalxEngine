use super::super::timeline::compile_actions;
use super::*;
use std::mem::discriminant;

pub(super) type Names = BTreeMap<String, usize>;

fn names<'a>(kind: &str, items: impl Iterator<Item = &'a String>) -> Result<Names> {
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

fn valid_bone(path: &str) -> bool {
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

fn check_paths(source: &GraphSource, states: &[StatePlan], initial: usize) -> Result<()> {
    let mut seen = vec![false; states.len()];
    let mut pending = vec![initial];
    seen[initial] = true;
    while let Some(i) = pending.pop() {
        for edge in &states[i].exits {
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
    for state in states {
        for edge in state.exits.iter().filter(immediate) {
            incoming[edge.target] += 1;
        }
    }
    pending.extend((0..states.len()).filter(|&i| incoming[i] == 0));
    while let Some(i) = pending.pop() {
        for edge in states[i].exits.iter().filter(immediate) {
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
        let ids = names("state", source.states.iter().map(|s| &s.name))?;
        let initial = resolve(&ids, "initial state", &source.initial)?;
        validate_bindings(&source)?;
        // This also checks clip ranges/speeds, slot names, notify sockets and
        // marker bounds before building the synchronization maps.
        let actions = compile_actions(&source)?;
        let mut marker_origins = Vec::with_capacity(source.clips.len());
        for clip in &source.clips {
            validate_tracks(clip)?;
            marker_origins.push(sync::origin(clip)?);
        }
        let mut states = Vec::with_capacity(ids.len());
        for state in &source.states {
            let pose = Pose::compile(&state.pose, &source, &clips, &parameters, &marker_origins)
                .map_err(|e| Error(format!("state '{}': {e}", state.name)))?;
            states.push(StatePlan {
                pose,
                exits: Vec::new(),
            });
        }
        for edge in &source.transitions {
            let from = resolve(&ids, "state", &edge.from)?;
            let target = resolve(&ids, "state", &edge.to)?;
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
            states[from].exits.push(Exit {
                target,
                duration: edge.duration,
                phase,
                conditions,
            });
        }
        check_paths(&source, &states, initial)?;
        Ok(Self {
            source,
            actions,
            parameters,
            initial,
            states,
            marker_origins,
        })
    }
}
