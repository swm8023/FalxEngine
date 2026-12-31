//! Reachability analysis and LRU residency tracking for streaming animation clips.
use super::{
    Program,
    schema::{PoseNodeKind, SourcePose, State},
};
use crate::{ecs::Resource, fileloader::uid::AssetUid, foundation::collections::HashMap};

/// Default retention window for recently used streaming clips (3 seconds at 60 Hz).
pub const DEFAULT_RETAIN_TICKS: u64 = 180;

fn clip_index_by_name(program: &Program, name: &str) -> Option<usize> {
    program.source.clips.iter().position(|c| c.name == name)
}

fn collect_source_pose_clips(
    program: &Program,
    pose: &SourcePose,
    out: &mut Vec<usize>,
    depth: usize,
) {
    if depth >= 32 {
        return;
    }
    match pose {
        SourcePose::Reference { name } => {
            if let Some(shared) = program.source.poses.iter().find(|p| p.name == *name) {
                collect_source_pose_clips(program, &shared.pose, out, depth + 1);
            }
        }
        SourcePose::Clip { clip } => {
            if let Some(idx) = clip_index_by_name(program, clip) {
                out.push(idx);
            }
        }
        SourcePose::Blend1d { samples, .. } | SourcePose::Blend2d { samples, .. } => {
            for sample in samples {
                if let Some(idx) = clip_index_by_name(program, &sample.clip) {
                    out.push(idx);
                }
            }
        }
        SourcePose::Select { off, on, .. } => {
            if let Some(idx) = clip_index_by_name(program, off) {
                out.push(idx);
            }
            if let Some(idx) = clip_index_by_name(program, on) {
                out.push(idx);
            }
        }
    }
}

/// Inspect a state's `SourcePose` (`Clip`, `Blend1d`, `Blend2d`, `Select`, or
/// shared `Reference`) and append resolved clip indices in `program.source.clips`.
pub fn collect_state_clips(program: &Program, state: &State, out: &mut Vec<usize>) {
    collect_source_pose_clips(program, &state.pose, out, 0);
}

/// Compute the sorted, deduplicated set of clip indices that should remain
/// resident for an actor:
/// - Always includes every non-streaming clip (`!is_streaming(idx)`).
/// - For streaming clips, includes clips used by:
///   1. Primary machine `active_states`, their 1-hop direct/group exits, and any
///      `any_state` (`global_exits`) transitions.
///   2. Extra machine `(extra_machine_index, state_index)` entries (where
///      `extra_machine_index` indexes `program.source.machines`, i.e.
///      `0..program.extra_machines.len()`) and their 1-hop direct/group/global exits.
///   3. Explicit `PoseNodeKind::Clip` and `PoseNodeKind::AimOffset` nodes in `pose_graph`.
///   4. Active `actions` (indices into `program.source.actions`), including all montage `segments`.
pub fn reachable_clip_indices(
    program: &Program,
    active_states: &[usize],
    extra_machine_states: &[(usize, usize)],
    active_actions: &[usize],
    is_streaming: impl Fn(usize) -> bool,
) -> Vec<usize> {
    let mut out = Vec::new();
    for idx in 0..program.source.clips.len() {
        if !is_streaming(idx) {
            out.push(idx);
        }
    }

    // 1. Primary state machine active states + 1-hop exits + any_state transitions.
    if !active_states.is_empty() {
        for &state_idx in active_states {
            let (Some(plan), Some(source_state)) = (
                program.states.get(state_idx),
                program.source.states.get(state_idx),
            ) else {
                continue;
            };
            collect_state_clips(program, source_state, &mut out);
            for exit in &plan.exits {
                if let Some(target) = program.source.states.get(exit.target) {
                    collect_state_clips(program, target, &mut out);
                }
            }
            for &group in &plan.groups {
                if let Some(group_exits) = program.group_exits.get(group) {
                    for exit in group_exits {
                        if let Some(target) = program.source.states.get(exit.target) {
                            collect_state_clips(program, target, &mut out);
                        }
                    }
                }
            }
        }
        for exit in &program.global_exits {
            if let Some(target) = program.source.states.get(exit.target) {
                collect_state_clips(program, target, &mut out);
            }
        }
    }

    // 2. Extra state machines: active states + 1-hop exits + machine-local global exits.
    for &(extra_idx, state_idx) in extra_machine_states {
        let (Some(compiled), Some(source_machine)) = (
            program.extra_machines.get(extra_idx),
            program.source.machines.get(extra_idx),
        ) else {
            continue;
        };
        let (Some(plan), Some(source_state)) = (
            compiled.states.get(state_idx),
            source_machine.states.get(state_idx),
        ) else {
            continue;
        };
        collect_state_clips(program, source_state, &mut out);
        for exit in &plan.exits {
            if let Some(target) = source_machine.states.get(exit.target) {
                collect_state_clips(program, target, &mut out);
            }
        }
        for &group in &plan.groups {
            if let Some(group_exits) = compiled.group_exits.get(group) {
                for exit in group_exits {
                    if let Some(target) = source_machine.states.get(exit.target) {
                        collect_state_clips(program, target, &mut out);
                    }
                }
            }
        }
        for exit in &compiled.global_exits {
            if let Some(target) = source_machine.states.get(exit.target) {
                collect_state_clips(program, target, &mut out);
            }
        }
    }

    // 3. Explicit Clip / AimOffset nodes inside the pose graph.
    if let Some(pose_graph) = &program.source.pose_graph {
        for node in &pose_graph.nodes {
            match &node.kind {
                PoseNodeKind::Clip { clip, .. } => {
                    if let Some(idx) = clip_index_by_name(program, clip) {
                        out.push(idx);
                    }
                }
                PoseNodeKind::AimOffset { samples, .. } => {
                    for sample in samples {
                        if let Some(idx) = clip_index_by_name(program, &sample.clip) {
                            out.push(idx);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // 4. Active actions (primary clip + all montage segments).
    for &action_idx in active_actions {
        let Some(action) = program.source.actions.get(action_idx) else {
            continue;
        };
        if let Some(idx) = clip_index_by_name(program, &action.clip) {
            out.push(idx);
        }
        for segment in &action.segments {
            if let Some(idx) = clip_index_by_name(program, &segment.clip) {
                out.push(idx);
            }
        }
    }

    out.sort_unstable();
    out.dedup();
    out
}

/// Tick-based LRU residency window for streaming animation clips so recently
/// departed clips stay resident for `retain_ticks` before release.
#[derive(Resource, Clone, Debug)]
pub struct StreamingClipLru {
    retain_ticks: u64,
    last_seen: HashMap<AssetUid, u64>,
}

impl Default for StreamingClipLru {
    fn default() -> Self {
        Self::new(DEFAULT_RETAIN_TICKS)
    }
}

impl StreamingClipLru {
    pub fn new(retain_ticks: u64) -> Self {
        Self {
            retain_ticks,
            last_seen: HashMap::new(),
        }
    }

    pub fn touch(&mut self, uid: AssetUid, tick: u64) {
        if uid.is_nil() {
            return;
        }
        self.last_seen
            .entry(uid)
            .and_modify(|last| *last = (*last).max(tick))
            .or_insert(tick);
    }

    /// Drop entries with `tick.saturating_sub(last) > self.retain_ticks` and
    /// append all retained UIDs to `out` in deterministic sorted order.
    pub fn prune_and_collect(&mut self, tick: u64, out: &mut Vec<AssetUid>) {
        let retain = self.retain_ticks;
        self.last_seen
            .retain(|_, last| tick.saturating_sub(*last) <= retain);
        let start = out.len();
        out.extend(self.last_seen.keys().copied());
        out[start..].sort_unstable();
    }

    pub fn retain_ticks(&self) -> u64 {
        self.retain_ticks
    }

    pub fn len(&self) -> usize {
        self.last_seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.last_seen.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::schema::GraphSource;
    use serde_json::json;

    fn uid(tag: &str) -> AssetUid {
        AssetUid::deterministic("streaming-test", tag)
    }

    fn chained_program() -> Program {
        let source: GraphSource = serde_json::from_value(json!({
            "uid": uid("graph_chain"),
            "parameters": [
                {"name": "phase", "default": {"int": 0}},
                {"name": "blend", "default": {"float": 0.0}},
                {"name": "toggle", "default": {"bool": false}}
            ],
            "clips": [
                {"name": "always_resident", "asset": uid("always"), "end": 1.0},
                {"name": "clip_a", "asset": uid("clip_a"), "end": 1.0},
                {"name": "clip_b_lo", "asset": uid("clip_b_lo"), "end": 1.0},
                {"name": "clip_b_hi", "asset": uid("clip_b_hi"), "end": 1.0},
                {"name": "clip_c_off", "asset": uid("clip_c_off"), "end": 1.0},
                {"name": "clip_c_on", "asset": uid("clip_c_on"), "end": 1.0}
            ],
            "initial": "A",
            "states": [
                {"name": "A", "pose": {"kind": "clip", "clip": "clip_a"}},
                {"name": "B", "pose": {"kind": "blend1d", "x": "blend", "samples": [
                    {"x": 0.0, "clip": "clip_b_lo"},
                    {"x": 1.0, "clip": "clip_b_hi"}
                ]}},
                {"name": "C", "pose": {"kind": "select", "parameter": "toggle", "off": "clip_c_off", "on": "clip_c_on"}}
            ],
            "transitions": [
                {"from": "A", "to": "B", "duration": 0.2, "conditions": [
                    {"parameter": "phase", "op": "eq", "value": {"int": 1}}
                ]},
                {"from": "B", "to": "C", "duration": 0.2, "conditions": [
                    {"parameter": "phase", "op": "eq", "value": {"int": 2}}
                ]},
                {"from": "C", "to": "A", "duration": 0.2, "conditions": [
                    {"parameter": "phase", "op": "eq", "value": {"int": 0}}
                ]}
            ]
        }))
        .unwrap();
        Program::compile(source).unwrap()
    }

    #[test]
    fn chained_states_reach_one_hop_and_lru_retains_before_eviction() {
        let program = chained_program();
        // Clip 0 is non-streaming; clips 1..=5 are streaming.
        let is_streaming = |idx: usize| idx >= 1;

        // State A (0) reaches non-streaming (0) + A (1) + 1-hop B (2, 3), NOT C (4, 5).
        let at_a = reachable_clip_indices(&program, &[0], &[], &[], is_streaming);
        assert_eq!(at_a, vec![0, 1, 2, 3]);

        // Moving to state B (1) reaches non-streaming (0) + B (2, 3) + 1-hop C (4, 5), NOT A (1).
        let at_b = reachable_clip_indices(&program, &[1], &[], &[], is_streaming);
        assert_eq!(at_b, vec![0, 2, 3, 4, 5]);

        // Moving to state C (2) reaches non-streaming (0) + C (4, 5) + 1-hop A (1), NOT B (2, 3).
        let at_c = reachable_clip_indices(&program, &[2], &[], &[], is_streaming);
        assert_eq!(at_c, vec![0, 1, 4, 5]);

        // StreamingClipLru holds A's clip for `retain_ticks` after transitioning to B, then evicts it.
        let mut lru = StreamingClipLru::new(10);
        let clip_a_uid = program.source.clips[1].asset;
        let clip_b_lo_uid = program.source.clips[2].asset;
        let clip_c_off_uid = program.source.clips[4].asset;

        // Tick 100: in state A -> touch all streaming clips reachable from A.
        for &idx in &at_a {
            if is_streaming(idx) {
                lru.touch(program.source.clips[idx].asset, 100);
            }
        }
        let mut resident = Vec::new();
        lru.prune_and_collect(100, &mut resident);
        assert!(resident.contains(&clip_a_uid));
        assert!(resident.contains(&clip_b_lo_uid));
        assert!(!resident.contains(&clip_c_off_uid));

        // Tick 110 (elapsed == 10 == retain_ticks): in state B -> touch B+C; A is still retained!
        for &idx in &at_b {
            if is_streaming(idx) {
                lru.touch(program.source.clips[idx].asset, 110);
            }
        }
        resident.clear();
        lru.prune_and_collect(110, &mut resident);
        assert!(
            resident.contains(&clip_a_uid),
            "clip A should remain resident at exact retain_ticks boundary"
        );
        assert!(resident.contains(&clip_b_lo_uid));
        assert!(resident.contains(&clip_c_off_uid));

        // Tick 111 (elapsed == 11 > retain_ticks): clip A is evicted while B+C remain!
        resident.clear();
        lru.prune_and_collect(111, &mut resident);
        assert!(
            !resident.contains(&clip_a_uid),
            "clip A should be evicted once age exceeds retain_ticks"
        );
        assert!(resident.contains(&clip_b_lo_uid));
        assert!(resident.contains(&clip_c_off_uid));
        assert_eq!(lru.len(), 4);
        assert!(!lru.is_empty());
    }

    #[test]
    fn reachable_includes_any_state_extra_machines_pose_graph_and_montage_actions() {
        let source: GraphSource = serde_json::from_value(json!({
            "uid": uid("graph_full"),
            "parameters": [
                {"name": "go", "default": {"bool": false}},
                {"name": "hit", "default": {"trigger": false}},
                {"name": "aim_x", "default": {"float": 0.0}},
                {"name": "aim_y", "default": {"float": 0.0}}
            ],
            "clips": [
                {"name": "c_idle", "asset": uid("c0"), "end": 1.0},
                {"name": "c_hit", "asset": uid("c1"), "end": 0.5, "looping": false},
                {"name": "c_extra0", "asset": uid("c2"), "end": 1.0},
                {"name": "c_extra1", "asset": uid("c3"), "end": 1.0},
                {"name": "c_extra2", "asset": uid("c4"), "end": 1.0},
                {"name": "c_pg_clip", "asset": uid("c5"), "end": 1.0},
                {"name": "c_aim_0", "asset": uid("c6"), "end": 1.0},
                {"name": "c_aim_1", "asset": uid("c7"), "end": 1.0},
                {"name": "c_aim_2", "asset": uid("c8"), "end": 1.0},
                {"name": "c_act_base", "asset": uid("c9"), "end": 0.6, "looping": false},
                {"name": "c_act_seg", "asset": uid("c10"), "end": 0.4, "looping": false},
                {"name": "c_unused_act", "asset": uid("c11"), "end": 0.5, "looping": false}
            ],
            "initial": "Idle",
            "states": [
                {"name": "Idle", "pose": {"kind": "clip", "clip": "c_idle"}},
                {"name": "Hit", "pose": {"kind": "clip", "clip": "c_hit"}}
            ],
            "transitions": [
                {"from": "*", "to": "Hit", "duration": 0.1, "conditions": [
                    {"parameter": "hit", "op": "eq", "value": {"trigger": true}}
                ]},
                {"from": "Hit", "to": "Idle", "duration": 0.1, "exit_phase": 1.0}
            ],
            "machines": [{
                "name": "Upper",
                "initial": "E0",
                "states": [
                    {"name": "E0", "pose": {"kind": "clip", "clip": "c_extra0"}},
                    {"name": "E1", "pose": {"kind": "clip", "clip": "c_extra1"}},
                    {"name": "E2", "pose": {"kind": "clip", "clip": "c_extra2"}}
                ],
                "transitions": [
                    {"from": "E0", "to": "E1", "duration": 0.1, "conditions": [
                        {"parameter": "go", "op": "eq", "value": {"bool": true}}
                    ]},
                    {"from": "E1", "to": "E2", "duration": 0.1, "conditions": [
                        {"parameter": "go", "op": "eq", "value": {"bool": false}}
                    ]}
                ]
            }],
            "slots": [{"name": "Attack"}],
            "actions": [
                {
                    "name": "Combo",
                    "slot": "Attack",
                    "clip": "c_act_base",
                    "segments": [{"name": "follow", "clip": "c_act_seg"}]
                },
                {
                    "name": "Other",
                    "slot": "Attack",
                    "clip": "c_unused_act"
                }
            ],
            "pose_graph": {"nodes": [
                {"id": "m0", "position": [0, 0], "kind": "machine"},
                {"id": "m1", "position": [0, 1], "kind": "machine", "machine": "Upper"},
                {"id": "clip_node", "position": [0, 2], "kind": "clip", "clip": "c_pg_clip"},
                {"id": "mix0", "position": [1, 0], "kind": "blend", "a": "m0", "b": "m1", "alpha": 0.5},
                {"id": "mix1", "position": [2, 0], "kind": "blend", "a": "mix0", "b": "clip_node", "alpha": 0.25},
                {"id": "aim", "position": [3, 0], "kind": "aim_offset", "input": "mix1", "x": "aim_x", "y": "aim_y", "samples": [
                    {"x": 0.0, "y": 0.0, "clip": "c_aim_0"},
                    {"x": 1.0, "y": 0.0, "clip": "c_aim_1"},
                    {"x": 0.0, "y": 1.0, "clip": "c_aim_2"}
                ]},
                {"id": "slot", "position": [4, 0], "kind": "slot", "input": "aim", "slot": "Attack"},
                {"id": "out", "position": [5, 0], "kind": "output", "input": "slot"}
            ]}
        }))
        .unwrap();
        let program = Program::compile(source).unwrap();

        // All clips streaming; active primary = Idle (0), active extra machine 0 = E0 (0), active action = Combo (0).
        // Expected:
        // - 0 (Idle) + 1 (any_state -> Hit)
        // - 2 (E0) + 3 (1-hop E1), NOT 4 (2-hop E2)
        // - 5 (PoseNodeKind::Clip) + 6, 7, 8 (AimOffset)
        // - 9, 10 (Combo base + montage segment), NOT 11 (inactive action Other)
        let reached = reachable_clip_indices(&program, &[0], &[(0, 0)], &[0], |_| true);
        assert_eq!(reached, vec![0, 1, 2, 3, 5, 6, 7, 8, 9, 10]);

        // Without active actions, action clips 9 and 10 drop out.
        let no_actions = reachable_clip_indices(&program, &[0], &[(0, 0)], &[], |_| true);
        assert_eq!(no_actions, vec![0, 1, 2, 3, 5, 6, 7, 8]);
    }
}
