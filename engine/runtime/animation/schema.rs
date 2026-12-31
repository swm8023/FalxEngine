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
fn half() -> f32 {
    0.5
}
fn identity() -> [f32; 4] {
    [0., 0., 0., 1.]
}
fn default_fabrik_iters() -> u32 {
    10
}
fn default_fabrik_tolerance() -> f32 {
    1e-3
}
fn default_spring_stiffness() -> f32 {
    0.5
}
fn default_spring_damping() -> f32 {
    0.35
}
fn default_spring_max_angle() -> f32 {
    std::f32::consts::FRAC_PI_2
}
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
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
    /// Explicit V2 pose DAG. Omission is still accepted for authoring/migration
    /// and executes via the default machine -> slots -> IK -> output chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_graph: Option<PoseGraph>,
    pub initial: String,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    /// Additional named state machines referenced by `PoseNodeKind::Machine { machine: Some(name) }`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<StateMachineDef>,
    #[serde(default)]
    pub masks: Vec<Mask>,
    /// Default layer order when no explicit pose graph is authored.
    #[serde(default)]
    pub slots: Vec<Slot>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub sockets: Vec<Socket>,
    /// Declarative curve bindings driving DynamicMaterial params, graph params, IK weights or morphs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curve_bindings: Vec<CurveBinding>,
    /// Root motion arbitration policy across blended samples and transitions.
    #[serde(default)]
    pub root_motion_blend: RootMotionBlend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootMotionBlend {
    #[default]
    WinnerTakesAll,
    Weighted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateMachineDef {
    pub name: String,
    pub initial: String,
    pub states: Vec<State>,
    #[serde(default)]
    pub groups: Vec<StateGroup>,
    #[serde(default)]
    pub transitions: Vec<Transition>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurveBinding {
    pub curve: String,
    pub target: CurveTarget,
    #[serde(default = "one")]
    pub scale: f32,
    #[serde(default)]
    pub bias: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CurveTarget {
    MaterialParam {
        param: String,
        #[serde(default)]
        slot: Option<u32>,
    },
    Parameter {
        name: String,
    },
    IkWeight {
        name: String,
    },
    Morph {
        name: String,
    },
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpineWeight {
    pub bone: String,
    #[serde(default = "one")]
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamMap {
    /// Parameter name inside the child subgraph.
    pub target: String,
    /// Parameter name in the parent graph.
    pub source: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionCurve {
    #[default]
    Linear,
    EaseInOut,
    Cubic,
    Hermite,
    Inertialize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabrikChainDef {
    pub name: String,
    /// Ordered ancestor-to-tip bone names (>= 2 bones).
    pub bones: Vec<String>,
    pub target: [f32; 3],
    #[serde(default = "default_fabrik_iters")]
    pub max_iterations: u32,
    #[serde(default = "default_fabrik_tolerance")]
    pub tolerance: f32,
    #[serde(default)]
    pub limits: Vec<JointLimitDef>,
    #[serde(default = "one")]
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointLimitDef {
    pub bone: String,
    #[serde(flatten)]
    pub kind: JointLimitKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum JointLimitKind {
    Cone {
        axis: [f32; 3],
        max_angle: f32,
    },
    Hinge {
        axis: [f32; 3],
        min_angle: f32,
        max_angle: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwistRuleDef {
    /// Source child bone whose local twist around `axis` is extracted.
    pub source: String,
    /// Target bones receiving weighted fractions of the extracted twist.
    pub targets: Vec<TwistTargetDef>,
    pub axis: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwistTargetDef {
    pub bone: String,
    #[serde(default = "one")]
    pub weight: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoneSpace {
    #[default]
    Local,
    Model,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoneModifyMode {
    #[default]
    Replace,
    Add,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneModifyDef {
    pub bone: String,
    #[serde(default)]
    pub space: BoneSpace,
    #[serde(default)]
    pub mode: BoneModifyMode,
    #[serde(default)]
    pub translation: Option<[f32; 3]>,
    #[serde(default)]
    pub rotation: Option<[f32; 4]>,
    #[serde(default)]
    pub scale: Option<[f32; 3]>,
    #[serde(default = "one")]
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpringChainDef {
    pub name: String,
    /// Ordered root-to-tip bone names (>= 2 bones).
    pub bones: Vec<String>,
    #[serde(default = "default_spring_stiffness")]
    pub stiffness: f32,
    #[serde(default = "default_spring_damping")]
    pub damping: f32,
    #[serde(default)]
    pub gravity: [f32; 3],
    #[serde(default)]
    pub wind: [f32; 3],
    #[serde(default = "default_spring_max_angle")]
    pub max_angle: f32,
    #[serde(default)]
    pub radius: f32,
    #[serde(default = "one")]
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpringColliderDef {
    pub bone: String,
    #[serde(default)]
    pub offset: [f32; 3],
    /// When `Some`, defines a capsule from `offset` to `end_offset` in bone local space.
    #[serde(default)]
    pub end_offset: Option<[f32; 3]>,
    pub radius: f32,
}

/// Pose connections use stable node IDs. References to authored assets use
/// their names, independent of layout and node identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PoseNodeKind {
    Machine {
        /// `None` evaluates the primary root machine; `Some(name)` selects a machine in `GraphSource::machines`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    Rest,
    Clip {
        clip: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        looping: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync_to_machine: Option<bool>,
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
        #[serde(default)]
        mesh_space: bool,
    },
    BlendList {
        /// Int or Bool parameter selecting the active input index.
        index: String,
        inputs: Vec<String>,
        #[serde(default)]
        blend_time: f32,
        #[serde(default)]
        curve: TransitionCurve,
    },
    CachedPose {
        name: String,
        input: String,
    },
    UseCachedPose {
        name: String,
    },
    SubGraph {
        graph: AssetUid,
        #[serde(default)]
        parameters: Vec<ParamMap>,
        #[serde(default)]
        input: Option<String>,
    },
    AimOffset {
        input: String,
        x: String,
        y: String,
        samples: Vec<BlendPoint>,
        #[serde(default = "one")]
        alpha: f32,
        #[serde(default)]
        alpha_parameter: Option<String>,
        #[serde(default)]
        mask: Option<String>,
    },
    Ik {
        input: String,
        /// Empty selects all authored + dynamic `Player::ik` constraints; non-empty selects named subset.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        constraints: Vec<String>,
    },
    Fabrik {
        input: String,
        chains: Vec<FabrikChainDef>,
    },
    Twist {
        input: String,
        rules: Vec<TwistRuleDef>,
    },
    ModifyBone {
        input: String,
        ops: Vec<BoneModifyDef>,
    },
    SpringBone {
        input: String,
        chains: Vec<SpringChainDef>,
        #[serde(default)]
        colliders: Vec<SpringColliderDef>,
    },
    Inertial {
        input: String,
        duration: f32,
    },
    Gait {
        input: String,
        pelvis: String,
        #[serde(default)]
        spine: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        spines: Vec<SpineWeight>,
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
    /// When true on a `Trigger` parameter, clears at the end of every fixed step even if unconsumed.
    #[serde(default)]
    pub auto_reset: bool,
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
    /// Optional named cross-state synchronization group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_group: Option<String>,
    /// When true, clip residency is leased on demand for active + 1-hop reachable states.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub streaming: bool,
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
        /// Soft knee extension damping zone fraction in `[0.0, 0.5]`. Zero preserves hard clamp.
        #[serde(default)]
        soft_limit: f32,
        /// Maximum uniform limb stretch multiplier (`>= 1.0`, `1.0` disables stretch).
        #[serde(default = "one")]
        max_stretch: f32,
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
        #[serde(default)]
        blend: f32,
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
    /// Optional recursive boolean expression combined with `conditions` (AND when both are present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<Expr>,
    #[serde(default)]
    pub curve: TransitionCurve,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Expr {
    All { items: Vec<Expr> },
    Any { items: Vec<Expr> },
    Not { item: Box<Expr> },
    Compare { lhs: Operand, op: Op, rhs: Operand },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operand {
    Param { name: String },
    Const { value: Value },
    RemainingTime,
    RemainingRatio,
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
    /// Additional segments following the original clip (support looping, branching `next`, sections).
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
    #[serde(default)]
    pub looping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<Marker>,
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
    Tick,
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
    /// Normalized progress `[0.0, 1.0]` inside a ranged notify (`Edge::Tick`).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub progress: f32,
    /// Active wall-clock delta inside the ranged notify during this step (`Edge::Tick`).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub dt: f32,
}
