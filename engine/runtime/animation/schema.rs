//! Versioned authoring data shared by Cook, Gameplay and both editors.
//! Clip ranges are absolute source seconds. Timeline entries use seconds from range start.
use crate::fileloader::uid::AssetUid;
use serde::{Deserialize, Serialize};

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}
fn identity() -> [f32; 4] {
    [0., 0., 0., 1.]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphSource {
    pub uid: AssetUid,
    /// Geometry subasset containing the Rig. Optional for in-memory graphs.
    #[serde(default)]
    pub skeleton: AssetUid,
    #[serde(default)]
    pub parameters: Vec<Parameter>,
    pub clips: Vec<Clip>,
    pub states: Vec<State>,
    #[serde(default)]
    pub groups: Vec<StateGroup>,
    #[serde(default)]
    pub poses: Vec<State>,
    #[serde(default)]
    pub layout: std::collections::BTreeMap<String, [f32; 2]>,
    #[serde(default)]
    pub ik: Vec<IkConstraint>,
    /// Omission preserves the original machine, ordered slots and IK pipeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_graph: Option<PoseGraph>,
    pub initial: String,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    #[serde(default)]
    pub masks: Vec<Mask>,
    /// Default layer order when no explicit pose graph is authored.
    #[serde(default)]
    pub slots: Vec<Slot>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub sockets: Vec<Socket>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseGraph {
    pub nodes: Vec<PoseNode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoseNode {
    pub id: String,
    pub position: [f32; 2],
    #[serde(flatten)]
    pub kind: PoseNodeKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegChain {
    pub thigh: String,
    pub shin: String,
    pub ankle: String,
    /// Knee hint in model space.
    pub pole: [f32; 3],
    pub sole_height: f32,
}

fn half() -> f32 {
    0.5
}

/// Pose connections use stable node IDs. References to authored assets use
/// their names, independent of layout and node identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PoseNodeKind {
    Machine,
    Rest,
    Clip {
        clip: String,
    },
    Slot {
        input: String,
        slot: String,
    },
    Blend {
        a: String,
        b: String,
        #[serde(default = "half")]
        alpha: f32,
        #[serde(default)]
        parameter: Option<String>,
        #[serde(default)]
        mask: Option<String>,
        #[serde(default)]
        additive: bool,
    },
    Ik {
        input: String,
    },
    Inertial {
        input: String,
        duration: f32,
    },
    Gait {
        input: String,
        pelvis: String,
        spine: String,
        legs: Vec<LegChain>,
        stride: f32,
        yaw: f32,
        #[serde(default)]
        stride_parameter: Option<String>,
        #[serde(default)]
        yaw_parameter: Option<String>,
    },
    Ground {
        input: String,
        pelvis: String,
        legs: Vec<LegChain>,
        plant: f32,
        release: f32,
        max_distance: f32,
        max_pelvis: f32,
    },
    Output {
        input: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    pub default: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    Float(f32),
    Bool(bool),
    Int(i32),
    Trigger(bool),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub name: String,
    pub asset: AssetUid,
    #[serde(default)]
    pub start: f32,
    pub end: f32,
    #[serde(default = "one")]
    pub speed: f32,
    #[serde(default = "yes")]
    pub looping: bool,
    #[serde(default)]
    pub markers: Vec<Marker>,
    #[serde(default)]
    pub events: Vec<Notify>,
    #[serde(default)]
    pub curves: Vec<Curve>,
    /// Explicit motion track in character space, or extract from this bone.
    #[serde(default)]
    pub motion: Vec<MotionKey>,
    #[serde(default)]
    pub motion_bone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub name: String,
    pub time: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notify {
    pub name: String,
    pub time: f32,
    #[serde(default)]
    pub end: Option<f32>,
    #[serde(default)]
    pub socket: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub name: String,
    pub keys: Vec<[f32; 2]>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionKey {
    pub time: f32,
    pub translation: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    pub pose: SourcePose,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateGroup {
    pub name: String,
    pub initial: String,
    pub members: Vec<String>,
}

/// Character model space, after blending and before socket evaluation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IkConstraint {
    Aim {
        name: String,
        bone: String,
        axis: [f32; 3],
        direction: [f32; 3],
        #[serde(default = "one")]
        weight: f32,
    },
    Limb {
        name: String,
        root: String,
        mid: String,
        tip: String,
        target: [f32; 3],
        pole: [f32; 3],
        #[serde(default)]
        normal: Option<[f32; 3]>,
        #[serde(default = "one")]
        weight: f32,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourcePose {
    Reference {
        name: String,
    },
    Clip {
        clip: String,
    },
    Blend1d {
        x: String,
        samples: Vec<BlendPoint>,
    },
    Blend2d {
        x: String,
        y: String,
        samples: Vec<BlendPoint>,
    },
    Select {
        parameter: String,
        off: String,
        on: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlendPoint {
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    pub clip: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub interrupt: bool,
    #[serde(default)]
    pub duration: f32,
    #[serde(default)]
    pub exit_phase: Option<f32>,
    #[serde(default)]
    pub conditions: Vec<Condition>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    pub parameter: String,
    pub op: Op,
    pub value: Value,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub name: String,
    pub branches: Vec<Branch>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Branch {
    pub bone: String,
    #[serde(default = "one")]
    pub weight: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub name: String,
    #[serde(default)]
    pub mask: Option<String>,
    #[serde(default)]
    pub additive: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub name: String,
    pub slot: String,
    pub clip: String,
    /// Additional one-shot segments following the original clip.
    #[serde(default)]
    pub segments: Vec<ActionSegment>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub fade_in: f32,
    #[serde(default)]
    pub fade_out: f32,
    #[serde(default)]
    pub sections: Vec<Marker>,
    #[serde(default)]
    pub cancel: Vec<[f32; 2]>,
    /// While active, block these other slots except during cancel windows.
    #[serde(default)]
    pub blocks: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionSegment {
    pub name: String,
    pub clip: String,
    #[serde(default)]
    pub blend: f32,
    #[serde(default)]
    pub cancel: Vec<[f32; 2]>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Socket {
    pub name: String,
    pub bone: String,
    #[serde(default)]
    pub translation: [f32; 3],
    #[serde(default = "identity")]
    pub rotation: [f32; 4],
}

/// A single weighted contribution at source time. None for base blend, Some for ordered overlays.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Sample {
    pub clip: usize,
    pub time: f32,
    pub weight: f32,
    pub slot: Option<usize>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Motion {
    pub translation: [f32; 3],
    pub yaw: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Edge {
    Point,
    Begin,
    End,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Event {
    pub clip: usize,
    pub notify: usize,
    pub token: u64,
    pub cycle: i64,
    /// Seconds from beginning of this step.
    pub offset: f32,
    pub edge: Edge,
}
