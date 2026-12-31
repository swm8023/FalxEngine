import type {
  Action,
  ActionSegment,
  BlendPoint,
  Clip,
  Condition,
  Curve,
  GraphSource,
  IkConstraint,
  LegChain,
  Marker,
  MotionKey,
  NamedList,
  Notify,
  Pair,
  Parameter,
  Pose,
  PoseGraph,
  PoseNode,
  State,
  StateGroup,
  Transition,
  Value,
  ValueKind,
  Vec3,
} from "./animationGraph";

export type {
  Action,
  ActionSegment,
  BlendPoint,
  Clip,
  Condition,
  Curve,
  GraphSource,
  IkConstraint,
  LegChain,
  Marker,
  MotionKey,
  NamedList,
  Notify,
  Pair,
  Parameter,
  Pose,
  PoseGraph,
  PoseNode,
  State,
  StateGroup,
  Transition,
  Value,
  ValueKind,
  Vec3,
};

// Keep every wire type 100% identical to `engine/runtime/animation/schema.rs`,
// `engine/runtime/fileloader/clip_codec.rs`, and `engine/runtime/animation/retarget.rs`.
// Note: `schema.rs` uses `#[serde(deny_unknown_fields)]` on most structs/enums, so editor-only
// state (such as `CommentBox`) must stay outside the serialized `GraphSource` payload.

export type Quat = [number, number, number, number];

// ---------------------------------------------------------------------------
// Recursive transition boolean expressions (`schema.rs`: Expr, Operand, Op)
// ---------------------------------------------------------------------------

export type CompareOp = "eq" | "ne" | "lt" | "le" | "gt" | "ge";
export type Op = CompareOp;

export type Operand =
  | { kind: "param"; name: string }
  | { kind: "const"; value: Value }
  | { kind: "remaining_time" }
  | { kind: "remaining_ratio" };

export type Expr =
  | { kind: "all"; items: Expr[] }
  | { kind: "any"; items: Expr[] }
  | { kind: "not"; item: Expr }
  | { kind: "compare"; lhs: Operand; op: CompareOp; rhs: Operand };

// ---------------------------------------------------------------------------
// Transition curves & root motion blend (`schema.rs`: TransitionCurve, RootMotionBlend)
// ---------------------------------------------------------------------------

export type TransitionCurve =
  | "linear"
  | "ease_in_out"
  | "cubic"
  | "hermite"
  | "inertialize";

export const TRANSITION_CURVES: readonly TransitionCurve[] = [
  "linear",
  "ease_in_out",
  "cubic",
  "hermite",
  "inertialize",
] as const;

export type RootMotionBlend = "winner_takes_all" | "weighted";

// ---------------------------------------------------------------------------
// V2 authoring extensions to GraphSource sub-structures (`schema.rs`)
// ---------------------------------------------------------------------------

export type V2Parameter = Parameter & {
  /** When true on a `trigger` parameter, clears at the end of every fixed step even if unconsumed. */
  auto_reset?: boolean;
};

export type V2Clip = Clip & {
  sync_group?: string | null;
  streaming?: boolean;
};

export type V2Pose =
  | { kind: "reference"; name: string }
  | { kind: "clip"; clip: string }
  | { kind: "blend1d"; x: string; samples: BlendPoint[] }
  | { kind: "blend2d"; x: string; y: string; samples: BlendPoint[] }
  | { kind: "select"; parameter: string; off: string; on: string; blend?: number };

export type V2State = {
  name: string;
  pose: V2Pose;
};

export type V2Transition = Transition & {
  expr?: Expr | null;
  curve?: TransitionCurve;
  sync_group?: string | null;
};

export type V2ActionSegment = ActionSegment & {
  looping?: boolean;
  next?: string | null;
  sections?: Marker[];
};

export type V2Action = Omit<Action, "segments"> & {
  segments?: V2ActionSegment[];
};

export type V2IkConstraint =
  | { kind: "aim"; name: string; bone: string; axis: Vec3; direction: Vec3; weight: number }
  | {
      kind: "limb";
      name: string;
      root: string;
      mid: string;
      tip: string;
      target: Vec3;
      pole: Vec3;
      normal: Vec3 | null;
      weight: number;
      soft_limit?: number;
      max_stretch?: number;
    };

/** Additional named state machine (`schema.rs`: `StateMachineDef`). */
export type StateMachineDef = {
  name: string;
  initial: string;
  states: V2State[];
  groups?: StateGroup[];
  transitions: V2Transition[];
};

export type MachineDef = StateMachineDef;

// ---------------------------------------------------------------------------
// Curve bindings (`schema.rs`: CurveBinding, CurveTarget)
// ---------------------------------------------------------------------------

export type CurveTarget =
  | { kind: "material_param"; param: string; slot?: number | null }
  | { kind: "parameter"; name: string }
  | { kind: "ik_weight"; name: string }
  | { kind: "morph"; name: string };

export type CurveBinding = {
  curve: string;
  target: CurveTarget;
  scale: number;
  bias: number;
};

// ---------------------------------------------------------------------------
// V2 procedural & modular PoseNode supporting types (`schema.rs`)
// ---------------------------------------------------------------------------

export type SpineWeight = {
  bone: string;
  weight: number;
};

export type ParamMap = {
  /** Parameter name inside the child subgraph. */
  target: string;
  /** Parameter name in the parent graph. */
  source: string;
};

export type JointLimitKind =
  | { kind: "cone"; axis: Vec3; max_angle: number }
  | { kind: "hinge"; axis: Vec3; min_angle: number; max_angle: number };

export type JointLimitDef = { bone: string } & JointLimitKind;

export type FabrikChainDef = {
  name: string;
  /** Ordered ancestor-to-tip bone names (>= 2 bones). */
  bones: string[];
  target: Vec3;
  max_iterations: number;
  tolerance: number;
  limits: JointLimitDef[];
  weight: number;
};

export type TwistTargetDef = {
  bone: string;
  weight: number;
};

export type TwistRuleDef = {
  /** Source child bone whose local twist around `axis` is extracted. */
  source: string;
  /** Target bones receiving weighted fractions of the extracted twist. */
  targets: TwistTargetDef[];
  axis: Vec3;
};

export type BoneSpace = "local" | "model";
export type BoneModifyMode = "replace" | "add";

export type BoneModifyDef = {
  bone: string;
  space: BoneSpace;
  mode: BoneModifyMode;
  translation: Vec3 | null;
  rotation: Quat | null;
  scale: Vec3 | null;
  weight: number;
};

export type SpringChainDef = {
  name: string;
  /** Ordered root-to-tip bone names (>= 2 bones). */
  bones: string[];
  stiffness: number;
  damping: number;
  gravity: Vec3;
  wind: Vec3;
  max_angle: number;
  radius: number;
  weight: number;
};

export type SpringBoneChainDef = SpringChainDef;

/**
 * SpringBone collider (`schema.rs`: `SpringColliderDef`).
 * Wire format has no `kind` tag: `end_offset == null` defines a sphere at `offset`;
 * a non-null `end_offset` defines a capsule from `offset` to `end_offset` in bone local space.
 */
export type SpringColliderDef = {
  bone: string;
  offset: Vec3;
  end_offset?: Vec3 | null;
  radius: number;
};

export type SpringColliderShape = "sphere" | "capsule";

export function springColliderShape(collider: SpringColliderDef): SpringColliderShape {
  return collider.end_offset != null ? "capsule" : "sphere";
}

// ---------------------------------------------------------------------------
// V2 PoseGraph & all 19 PoseNodeKind variants (`schema.rs`: PoseNode, PoseNodeKind)
// ---------------------------------------------------------------------------

export type V2PoseNodePayload =
  | { kind: "machine"; machine?: string | null }
  | { kind: "rest" }
  | { kind: "clip"; clip: string; looping?: boolean | null; sync_to_machine?: boolean | null }
  | { kind: "slot"; input: string; slot: string }
  | {
      kind: "blend";
      a: string;
      b: string;
      alpha: number;
      parameter?: string | null;
      mask?: string | null;
      additive?: boolean;
      mesh_space?: boolean;
    }
  | {
      kind: "blend_list";
      index: string;
      inputs: string[];
      blend_time: number;
      curve: TransitionCurve;
    }
  | { kind: "cached_pose"; name: string; input: string }
  | { kind: "use_cached_pose"; name: string }
  | {
      kind: "sub_graph";
      graph: string;
      parameters: ParamMap[];
      input?: string | null;
    }
  | {
      kind: "aim_offset";
      input: string;
      x: string;
      y: string;
      samples: BlendPoint[];
      alpha: number;
      alpha_parameter?: string | null;
      mask?: string | null;
    }
  | { kind: "ik"; input: string; constraints?: string[] }
  | { kind: "fabrik"; input: string; chains: FabrikChainDef[] }
  | { kind: "twist"; input: string; rules: TwistRuleDef[] }
  | { kind: "modify_bone"; input: string; ops: BoneModifyDef[] }
  | {
      kind: "spring_bone";
      input: string;
      chains: SpringChainDef[];
      colliders: SpringColliderDef[];
    }
  | { kind: "inertial"; input: string; duration: number }
  | {
      kind: "gait";
      input: string;
      pelvis: string;
      spine: string;
      spines?: SpineWeight[];
      legs: LegChain[];
      stride: number;
      yaw: number;
      stride_parameter?: string | null;
      yaw_parameter?: string | null;
    }
  | {
      kind: "ground";
      input: string;
      pelvis: string;
      legs: LegChain[];
      plant: number;
      release: number;
      max_distance: number;
      max_pelvis: number;
    }
  | { kind: "output"; input: string };

export type V2PoseNode = { id: string; position: Pair } & V2PoseNodePayload;
export type V2PoseNodeKind = V2PoseNode["kind"];
export type V2PoseGraph = { nodes: V2PoseNode[] };

export const V2_POSE_NODE_KINDS: readonly V2PoseNodeKind[] = [
  "machine",
  "rest",
  "clip",
  "slot",
  "blend",
  "blend_list",
  "cached_pose",
  "use_cached_pose",
  "sub_graph",
  "aim_offset",
  "ik",
  "fabrik",
  "twist",
  "modify_bone",
  "spring_bone",
  "inertial",
  "gait",
  "ground",
  "output",
] as const;

/**
 * Editor-only PoseGraph canvas comment/group box.
 * Never attach to `GraphSource` or `PoseGraph` JSON (Rust `schema.rs` uses `deny_unknown_fields`).
 */
export type CommentBox = {
  id: string;
  title: string;
  x: number;
  y: number;
  w: number;
  h: number;
  tone?: string;
};

export type V2GraphSource = Omit<
  GraphSource,
  "parameters" | "clips" | "states" | "poses" | "transitions" | "actions" | "ik" | "pose_graph"
> & {
  parameters: V2Parameter[];
  clips: V2Clip[];
  states: V2State[];
  poses?: V2State[];
  transitions: V2Transition[];
  actions: V2Action[];
  ik?: V2IkConstraint[];
  pose_graph?: V2PoseGraph | null;
  machines?: StateMachineDef[];
  curve_bindings?: CurveBinding[];
  root_motion_blend?: RootMotionBlend;
};

// ---------------------------------------------------------------------------
// Track 4 preview terrain, FLXANM02 compression & offline retarget contracts
// ---------------------------------------------------------------------------

export type PreviewTerrainKind = "flat" | "slope" | "stairs" | "wall";

export type PreviewTerrainPreset =
  | { kind: "flat" }
  | { kind: "slope"; angle_deg: number }
  | { kind: "stairs"; step_height: number; step_depth: number }
  | { kind: "wall"; distance: number };

export const DEFAULT_TERRAIN_PRESETS: Record<PreviewTerrainKind, PreviewTerrainPreset> = {
  flat: { kind: "flat" },
  slope: { kind: "slope", angle_deg: 25 },
  stairs: { kind: "stairs", step_height: 0.16, step_depth: 0.3 },
  wall: { kind: "wall", distance: 1.5 },
};

/** Exact match to `falx_runtime::fileloader::clip_codec::CompressionTier`. */
export type CompressionTier = "lossless" | "high" | "standard" | "compact";

export const COMPRESSION_TIERS: readonly CompressionTier[] = [
  "lossless",
  "high",
  "standard",
  "compact",
] as const;

/** Exact match to `falx_runtime::fileloader::clip_codec::CompressionStats`. */
export type CompressionStats = {
  uncompressed_bytes: number;
  compressed_bytes: number;
  ratio: number;
  max_position_error: number;
  max_rotation_error_deg: number;
  max_scale_error: number;
  tracks_original: number;
  tracks_kept: number;
  tracks_constant: number;
  tracks_stripped: number;
  keyframes_original: number;
  keyframes_kept: number;
};

export type CompressionTierStatsEntry = {
  tier: CompressionTier;
  stats: CompressionStats;
};

export type CompressionStatsReply = {
  clip_uid: string;
  clip_name: string;
  tier: CompressionTier;
  stats: CompressionStats;
  tiers?: CompressionTierStatsEntry[];
};

/** Exact match to `falx_runtime::animation::retarget::RetargetChain`. */
export type RetargetChain = {
  name: string;
  start_bone: string;
  end_bone: string;
  ik_blend: number;
  pole_hint: Vec3 | null;
};

/** Exact match to `falx_runtime::animation::retarget::IkRig` (`.ikrig.json`). */
export type IkRig = {
  version: number;
  name: string;
  skeleton: string;
  root_bone: string;
  pelvis_bone: string;
  reference_pose_offsets: Record<string, Quat>;
  chains: RetargetChain[];
};

/** Exact match to `falx_runtime::animation::retarget::RootScaleMode`. */
export type RootScaleMode = "globally_scaled" | "none" | { manual: number };

/** Exact match to `falx_runtime::animation::retarget::ChainMapping`. */
export type ChainMapping = {
  source_chain: string;
  target_chain: string;
  ik_blend: number | null;
  rotation_alpha: number;
};

/** Exact match to `falx_runtime::animation::retarget::RetargetProfile` (`.retarget.json`). */
export type RetargetProfile = {
  version: number;
  name: string;
  source_rig: string;
  target_rig: string;
  sample_rate: number;
  root_scale_mode: RootScaleMode;
  stride_scale: number;
  chain_mappings: ChainMapping[];
};

/** Exact match to `falx_runtime::animation::retarget::ChainRetargetError`. */
export type ChainRetargetError = {
  chain_name: string;
  max_end_effector_error: number;
  mean_end_effector_error: number;
};

/** Exact match to `falx_runtime::animation::retarget::RetargetReport`. */
export type RetargetReport = {
  frames_sampled: number;
  pelvis_height_ratio: number;
  effective_root_scale: number;
  max_end_effector_error: number;
  chain_reports: ChainRetargetError[];
};

export type RetargetRequest = {
  op: "retarget";
  source_skeleton: string;
  target_skeleton: string;
  clip_uid: string;
  source_ik: IkRig;
  target_ik: IkRig;
  profile: RetargetProfile;
  output_path?: string;
  compression_tier?: CompressionTier;
};

export type RetargetReply = {
  ok: true;
  output_path: string;
  clip_uid?: string;
  report: RetargetReport;
  compression?: CompressionStats;
};

// ---------------------------------------------------------------------------
// Quaternion <-> Euler (XYZ degrees, matching glam::EulerRot::XYZ) helpers
// ---------------------------------------------------------------------------

const DEG_TO_RAD = Math.PI / 180;
const RAD_TO_DEG = 180 / Math.PI;

export function normalizeQuat(q: Quat): Quat {
  const len = Math.hypot(q[0], q[1], q[2], q[3]);
  if (!Number.isFinite(len) || len <= 1e-10) return [0, 0, 0, 1];
  return [q[0] / len, q[1] / len, q[2] / len, q[3] / len];
}

export function eulerDegToQuat(deg: Vec3): Quat {
  const hx = deg[0] * DEG_TO_RAD * 0.5;
  const hy = deg[1] * DEG_TO_RAD * 0.5;
  const hz = deg[2] * DEG_TO_RAD * 0.5;
  const cx = Math.cos(hx);
  const sx = Math.sin(hx);
  const cy = Math.cos(hy);
  const sy = Math.sin(hy);
  const cz = Math.cos(hz);
  const sz = Math.sin(hz);
  return normalizeQuat([
    sx * cy * cz + cx * sy * sz,
    cx * sy * cz - sx * cy * sz,
    cx * cy * sz + sx * sy * cz,
    cx * cy * cz - sx * sy * sz,
  ]);
}

export function quatToEulerDeg(q: Quat): Vec3 {
  const [x, y, z, w] = normalizeQuat(q);
  const r02 = Math.max(-1, Math.min(1, 2 * (x * z + w * y)));
  const ry = Math.asin(r02);
  let rx: number;
  let rz: number;
  if (Math.abs(r02) < 1 - 1e-6) {
    rx = Math.atan2(2 * (w * x - y * z), 1 - 2 * (x * x + y * y));
    rz = Math.atan2(2 * (w * z - x * y), 1 - 2 * (y * y + z * z));
  } else {
    const r10 = 2 * (x * y + w * z);
    const r11 = 1 - 2 * (x * x + z * z);
    rx = r02 > 0 ? Math.atan2(r10, r11) : Math.atan2(-r10, r11);
    rz = 0;
  }
  return [
    +(rx * RAD_TO_DEG).toFixed(3),
    +(ry * RAD_TO_DEG).toFixed(3),
    +(rz * RAD_TO_DEG).toFixed(3),
  ];
}

// ---------------------------------------------------------------------------
// V2 PoseNode port introspection & factory helpers
// ---------------------------------------------------------------------------

export type V2InputSlot = {
  port: string;
  from: string;
  optional?: boolean;
};

/** Enumerates every node-ID input wire on any V2 PoseNode. */
export function v2InputsOf(node: V2PoseNode): V2InputSlot[] {
  switch (node.kind) {
    case "machine":
    case "rest":
    case "clip":
    case "use_cached_pose":
      return [];
    case "blend":
      return [
        { port: "a", from: node.a },
        { port: "b", from: node.b },
      ];
    case "blend_list":
      return node.inputs.map((from, i) => ({ port: `in_${i}`, from }));
    case "sub_graph":
      return [{ port: "input", from: node.input ?? "", optional: true }];
    default:
      return [{ port: "input", from: node.input }];
  }
}

export function createDefaultJointLimit(
  bone: string,
  kind: JointLimitKind["kind"] = "cone",
): JointLimitDef {
  return kind === "hinge"
    ? { bone, kind: "hinge", axis: [1, 0, 0], min_angle: -Math.PI / 2, max_angle: Math.PI / 2 }
    : { bone, kind: "cone", axis: [0, 1, 0], max_angle: Math.PI / 3 };
}

export function createDefaultFabrikChain(
  name: string,
  bones: readonly string[] = [],
): FabrikChainDef {
  return {
    name,
    bones: [bones[0] ?? "", bones[1] ?? ""],
    target: [0, 1, 0],
    max_iterations: 10,
    tolerance: 0.001,
    limits: [],
    weight: 1,
  };
}

export function createDefaultTwistRule(bones: readonly string[] = []): TwistRuleDef {
  const source = bones[1] ?? "";
  const target = bones[0] && bones[0] !== source ? bones[0] : "";
  return {
    source,
    targets: [{ bone: target, weight: 0.5 }],
    axis: [0, 1, 0],
  };
}

export function createDefaultBoneModify(bone = ""): BoneModifyDef {
  return {
    bone,
    space: "local",
    mode: "add",
    translation: null,
    rotation: [0, 0, 0, 1],
    scale: null,
    weight: 1,
  };
}

export function createDefaultSpringChain(
  name: string,
  bones: readonly string[] = [],
): SpringChainDef {
  return {
    name,
    bones: [bones[0] ?? "", bones[1] ?? ""],
    stiffness: 0.5,
    damping: 0.35,
    gravity: [0, -9.81, 0],
    wind: [0, 0, 0],
    max_angle: Math.PI / 2,
    radius: 0.02,
    weight: 1,
  };
}

export function createDefaultSpringCollider(
  bone = "",
  shape: SpringColliderShape = "sphere",
): SpringColliderDef {
  return {
    bone,
    offset: [0, 0, 0],
    end_offset: shape === "capsule" ? [0, 0.2, 0] : null,
    radius: 0.1,
  };
}

export type V2PoseNodeDefaults = {
  source?: Partial<V2GraphSource>;
  input?: string;
  inputB?: string;
  inputs?: string[];
  machine?: string | null;
  clip?: string;
  slot?: string;
  mask?: string | null;
  parameter?: string | null;
  index?: string;
  cacheName?: string;
  graph?: string;
  x?: string;
  y?: string;
  bones?: readonly string[];
  pelvis?: string;
  spine?: string;
  legs?: LegChain[];
  duration?: number;
  alpha?: number;
  blendTime?: number;
  curve?: TransitionCurve;
};

/**
 * Factory creating a schema-valid V2 PoseNode for any of the 19 `PoseNodeKind` variants
 * in `engine/runtime/animation/schema.rs`.
 */
export function createV2PoseNode<K extends V2PoseNodeKind>(
  kind: K,
  id: string,
  position: Pair,
  defaults: V2PoseNodeDefaults = {},
): Extract<V2PoseNode, { kind: K }> {
  const source = defaults.source;
  const pos: Pair = [position[0], position[1]];
  const input = defaults.input ?? "";
  const inputB = defaults.inputB ?? "";
  const bones = defaults.bones ?? [];
  const params = source?.parameters ?? [];
  const clips = source?.clips ?? [];
  const slots = source?.slots ?? [];

  const firstClip = defaults.clip ?? clips[0]?.name ?? "";
  const secondClip = clips[1]?.name ?? firstClip;
  const thirdClip = clips[2]?.name ?? secondClip;
  const firstSlot = defaults.slot ?? slots[0]?.name ?? "";
  const floatParams = params.filter((p) => "float" in p.default);
  const indexParams = params.filter((p) => "int" in p.default || "bool" in p.default);
  const existingCached = source?.pose_graph?.nodes.find((n) => n.kind === "cached_pose");

  const k: V2PoseNodeKind = kind;
  let node: V2PoseNode;
  switch (k) {
    case "machine":
      node = defaults.machine
        ? { id, position: pos, kind: "machine", machine: defaults.machine }
        : { id, position: pos, kind: "machine" };
      break;
    case "rest":
      node = { id, position: pos, kind: "rest" };
      break;
    case "clip":
      node = { id, position: pos, kind: "clip", clip: firstClip };
      break;
    case "slot":
      node = { id, position: pos, kind: "slot", input, slot: firstSlot };
      break;
    case "blend":
      node = {
        id,
        position: pos,
        kind: "blend",
        a: input,
        b: inputB,
        alpha: defaults.alpha ?? 0.5,
        parameter: defaults.parameter ?? null,
        mask: defaults.mask ?? null,
        additive: false,
        mesh_space: false,
      };
      break;
    case "blend_list":
      node = {
        id,
        position: pos,
        kind: "blend_list",
        index: defaults.index ?? indexParams[0]?.name ?? "",
        inputs: defaults.inputs ? [...defaults.inputs] : input ? [input] : [""],
        blend_time: defaults.blendTime ?? 0.15,
        curve: defaults.curve ?? "linear",
      };
      break;
    case "cached_pose":
      node = {
        id,
        position: pos,
        kind: "cached_pose",
        name: defaults.cacheName ?? id,
        input,
      };
      break;
    case "use_cached_pose":
      node = {
        id,
        position: pos,
        kind: "use_cached_pose",
        name: defaults.cacheName ?? (existingCached?.kind === "cached_pose" ? existingCached.name : ""),
      };
      break;
    case "sub_graph":
      node = {
        id,
        position: pos,
        kind: "sub_graph",
        graph: defaults.graph ?? "",
        parameters: [],
        input: defaults.input ?? null,
      };
      break;
    case "aim_offset": {
      const x = defaults.x ?? floatParams[0]?.name ?? "";
      const y = defaults.y ?? floatParams.find((p) => p.name !== x)?.name ?? "";
      const samples: BlendPoint[] = firstClip
        ? [
            { x: -1, y: 0, clip: firstClip },
            { x: 1, y: 0, clip: secondClip },
            { x: 0, y: 1, clip: thirdClip },
          ]
        : [];
      node = {
        id,
        position: pos,
        kind: "aim_offset",
        input,
        x,
        y,
        samples,
        alpha: defaults.alpha ?? 1,
        alpha_parameter: null,
        mask: defaults.mask ?? null,
      };
      break;
    }
    case "ik":
      node = { id, position: pos, kind: "ik", input, constraints: [] };
      break;
    case "fabrik":
      node = {
        id,
        position: pos,
        kind: "fabrik",
        input,
        chains: [createDefaultFabrikChain("Chain_1", bones)],
      };
      break;
    case "twist":
      node = {
        id,
        position: pos,
        kind: "twist",
        input,
        rules: [createDefaultTwistRule(bones)],
      };
      break;
    case "modify_bone":
      node = {
        id,
        position: pos,
        kind: "modify_bone",
        input,
        ops: [createDefaultBoneModify(bones[0] ?? "")],
      };
      break;
    case "spring_bone":
      node = {
        id,
        position: pos,
        kind: "spring_bone",
        input,
        chains: [createDefaultSpringChain("Spring_1", bones)],
        colliders: [],
      };
      break;
    case "inertial":
      node = {
        id,
        position: pos,
        kind: "inertial",
        input,
        duration: defaults.duration ?? 0.16,
      };
      break;
    case "gait":
      node = {
        id,
        position: pos,
        kind: "gait",
        input,
        pelvis: defaults.pelvis ?? "",
        spine: defaults.spine ?? "",
        spines: [],
        legs: defaults.legs
          ? structuredClone(defaults.legs)
          : [{ thigh: "", shin: "", ankle: "", pole: [0, 0, 1], sole_height: 0 }],
        stride: 1,
        yaw: 0,
        stride_parameter: null,
        yaw_parameter: null,
      };
      break;
    case "ground":
      node = {
        id,
        position: pos,
        kind: "ground",
        input,
        pelvis: defaults.pelvis ?? "",
        legs: defaults.legs
          ? structuredClone(defaults.legs)
          : [{ thigh: "", shin: "", ankle: "", pole: [0, 0, 1], sole_height: 0 }],
        plant: 0.005,
        release: 0.025,
        max_distance: 0.24,
        max_pelvis: 0.1,
      };
      break;
    case "output":
      node = { id, position: pos, kind: "output", input };
      break;
    default: {
      const exhaustive: never = k;
      throw new Error(`Unsupported PoseNode kind: ${String(exhaustive)}`);
    }
  }
  return node as Extract<V2PoseNode, { kind: K }>;
}

// ---------------------------------------------------------------------------
// Subgraph clipboard helpers: copyPoseNodes & pastePoseNodes
// ---------------------------------------------------------------------------

export type PoseNodeClipboard = {
  format: "falx.pose-nodes/2";
  nodes: V2PoseNode[];
  origin: Pair;
};

export type PastePoseNodesResult = {
  /** Newly cloned & ID-remapped nodes. */
  pasted: V2PoseNode[];
  /** Merged array `[...existingNodes, ...pasted]` without mutating `existingNodes`. */
  nodes: V2PoseNode[];
  /** Newly allocated node IDs for immediate editor selection. */
  pastedIds: string[];
  /** Mapping from clipboard source ID -> newly allocated ID. */
  idMap: Record<string, string>;
};

function remapNodeWireRefs(
  node: V2PoseNode,
  resolveId: (id: string) => string,
  resolveOptionalId: (id: string | null | undefined) => string | null,
) {
  switch (node.kind) {
    case "machine":
    case "rest":
    case "clip":
    case "use_cached_pose":
      return;
    case "blend":
      node.a = resolveId(node.a);
      node.b = resolveId(node.b);
      return;
    case "blend_list":
      node.inputs = node.inputs.map(resolveId);
      return;
    case "sub_graph":
      node.input = resolveOptionalId(node.input);
      return;
    default:
      node.input = resolveId(node.input);
  }
}

function allocateUniqueId(used: Set<string>, baseId: string): string {
  const stem = baseId.replace(/_\d+$/, "") || baseId || "node";
  if (!used.has(baseId)) {
    used.add(baseId);
    return baseId;
  }
  let suffix = 2;
  let candidate = `${stem}_${suffix}`;
  while (used.has(candidate)) {
    suffix += 1;
    candidate = `${stem}_${suffix}`;
  }
  used.add(candidate);
  return candidate;
}

/**
 * Copies a selected subset of PoseNodes into a self-contained clipboard payload.
 * Internal wires between selected nodes are preserved; wires coming from unselected
 * nodes outside the selection are cleared (`""` or `null` for `sub_graph.input`) so
 * pasted subgraphs never carry dangling external references.
 */
export function copyPoseNodes(
  nodes: readonly V2PoseNode[],
  selectedIds: Iterable<string>,
): PoseNodeClipboard {
  const selected = new Set(selectedIds);
  const picked = nodes.filter((n) => selected.has(n.id));
  const internalIds = new Set(picked.map((n) => n.id));

  let minX = Infinity;
  let minY = Infinity;
  const cloned = picked.map((sourceNode) => {
    const copy = structuredClone(sourceNode);
    minX = Math.min(minX, copy.position[0]);
    minY = Math.min(minY, copy.position[1]);
    remapNodeWireRefs(
      copy,
      (ref) => (internalIds.has(ref) ? ref : ""),
      (ref) => (ref && internalIds.has(ref) ? ref : null),
    );
    return copy;
  });

  return {
    format: "falx.pose-nodes/2",
    nodes: cloned,
    origin: cloned.length ? [minX, minY] : [0, 0],
  };
}

/**
 * Pastes a copied subgraph into `existingNodes` (immutably):
 * - Skips duplicate `output` nodes if `existingNodes` already contains an `output`.
 * - Allocates collision-free IDs for all pasted nodes and remaps all internal wire IDs.
 * - Clears any wire reference not present in the pasted ID map so pasted nodes never dangle.
 * - Deduplicates pasted `cached_pose` names and remaps matching pasted `use_cached_pose` readers
 *   (while preserving external `use_cached_pose` references if their producer exists in `existingNodes`).
 */
export function pastePoseNodes(
  existingNodes: readonly V2PoseNode[],
  clipboard: PoseNodeClipboard | readonly V2PoseNode[],
  offset: Pair = [48, 48],
): PastePoseNodesResult {
  const rawNodes: readonly V2PoseNode[] =
    "nodes" in clipboard ? clipboard.nodes : clipboard;
  const hasOutput = existingNodes.some((n) => n.kind === "output");
  const usedIds = new Set(existingNodes.map((n) => n.id));
  const existingCacheNames = new Set(
    existingNodes.flatMap((n) => (n.kind === "cached_pose" ? [n.name] : [])),
  );
  const usedCacheNames = new Set(existingCacheNames);

  // Filter out duplicate output nodes when the target graph already has one.
  let outputIncluded = hasOutput;
  const eligible = rawNodes.filter((n) => {
    if (n.kind !== "output") return true;
    if (outputIncluded) return false;
    outputIncluded = true;
    return true;
  });

  const idMap = new Map<string, string>();
  const cacheNameMap = new Map<string, string>();
  for (const node of eligible) {
    idMap.set(node.id, allocateUniqueId(usedIds, node.id));
    if (node.kind === "cached_pose" && node.name.trim()) {
      const nextCacheName = allocateUniqueId(usedCacheNames, node.name);
      cacheNameMap.set(node.name, nextCacheName);
    }
  }

  const dx = Number.isFinite(offset[0]) ? offset[0] : 0;
  const dy = Number.isFinite(offset[1]) ? offset[1] : 0;

  const pasted = eligible.map((sourceNode) => {
    const copy = structuredClone(sourceNode);
    copy.id = idMap.get(sourceNode.id)!;
    copy.position = [Math.round(copy.position[0] + dx), Math.round(copy.position[1] + dy)];
    remapNodeWireRefs(
      copy,
      (ref) => idMap.get(ref) ?? "",
      (ref) => (ref ? idMap.get(ref) ?? null : null),
    );
    if (copy.kind === "cached_pose" && cacheNameMap.has(copy.name)) {
      copy.name = cacheNameMap.get(copy.name)!;
    } else if (copy.kind === "use_cached_pose") {
      if (cacheNameMap.has(copy.name)) {
        copy.name = cacheNameMap.get(copy.name)!;
      } else if (!existingCacheNames.has(copy.name)) {
        copy.name = "";
      }
    }
    return copy;
  });

  const idRecord: Record<string, string> = {};
  for (const [oldId, nextId] of idMap) idRecord[oldId] = nextId;

  return {
    pasted,
    nodes: [...existingNodes, ...pasted],
    pastedIds: pasted.map((n) => n.id),
    idMap: idRecord,
  };
}

// ---------------------------------------------------------------------------
// V2 cascade rename helper (`renameV2References`)
// ---------------------------------------------------------------------------

export type V2ReferenceDomain =
  | NamedList
  | "machines"
  | "curve"
  | "curves"
  | "sync_group"
  | "sync_groups"
  | "cached_pose"
  | "cached_poses";

/** Recursively renames parameter references inside a transition `Expr` tree. */
export function renameExprReferences(
  expr: Expr | null | undefined,
  oldName: string,
  nextName: string,
): void {
  if (!expr || !oldName || oldName === nextName) return;
  switch (expr.kind) {
    case "all":
    case "any":
      for (const item of expr.items) renameExprReferences(item, oldName, nextName);
      return;
    case "not":
      renameExprReferences(expr.item, oldName, nextName);
      return;
    case "compare":
      if (expr.lhs.kind === "param" && expr.lhs.name === oldName) expr.lhs.name = nextName;
      if (expr.rhs.kind === "param" && expr.rhs.name === oldName) expr.rhs.name = nextName;
      return;
  }
}

function renamePoseReferences(
  pose: V2Pose,
  domain: "clips" | "parameters" | "poses",
  oldName: string,
  nextName: string,
) {
  if (domain === "poses") {
    if (pose.kind === "reference" && pose.name === oldName) pose.name = nextName;
    return;
  }
  if (domain === "clips") {
    if (pose.kind === "clip") {
      if (pose.clip === oldName) pose.clip = nextName;
    } else if (pose.kind === "select") {
      if (pose.on === oldName) pose.on = nextName;
      if (pose.off === oldName) pose.off = nextName;
    } else if ("samples" in pose) {
      for (const sample of pose.samples) {
        if (sample.clip === oldName) sample.clip = nextName;
      }
    }
    return;
  }
  // domain === "parameters"
  if ("x" in pose && pose.x === oldName) pose.x = nextName;
  if ("y" in pose && pose.y === oldName) pose.y = nextName;
  if ("parameter" in pose && pose.parameter === oldName) pose.parameter = nextName;
}

function renameTransitionsParam(
  transitions: readonly V2Transition[],
  oldName: string,
  nextName: string,
) {
  for (const t of transitions) {
    for (const c of t.conditions) {
      if (c.parameter === oldName) c.parameter = nextName;
    }
    renameExprReferences(t.expr, oldName, nextName);
  }
}

/**
 * Cascades a symbol rename across all V1 + V2 reference domains in `graph` (mutates in place):
 * - `machines`: `PoseNode(machine).machine`
 * - `parameters`: root & extra `machines[]` states/transitions/`conditions`/`expr`, `curve_bindings`
 *   (`kind: "parameter"`), and V2 PoseNodes (`blend`, `blend_list`, `aim_offset`, `sub_graph.parameters[].source`, `gait`)
 * - `clips`: root & extra `machines[]` states, `poses`, `actions` & `segments`, `PoseNode(clip)`, `PoseNode(aim_offset).samples`
 * - `poses`: root & extra `machines[]` states & `poses`
 * - `masks`: `slots`, `PoseNode(blend)`, `PoseNode(aim_offset)`
 * - `slots`: `actions` (`slot` & `blocks`), `PoseNode(slot)`
 * - `sockets`: `clips[].events[].socket`
 * - `ik`: `curve_bindings` (`kind: "ik_weight"`), `PoseNode(ik).constraints[]`
 * - `sync_group` / `sync_groups`: `clips[].sync_group`, root & extra `machines[]` `transitions[].sync_group`
 * - `curve` / `curves`: `curve_bindings[].curve`
 * - `cached_pose` / `cached_poses`: `PoseNode(use_cached_pose).name`
 * - `states` / `groups`: scoped to primary machine (when `machineName` omitted/empty) or named `machines[]` entry
 */
export function renameV2References(
  graph: V2GraphSource,
  list: V2ReferenceDomain,
  oldName: string,
  nextName: string,
  machineName?: string | null,
): void {
  if (!oldName || oldName === nextName) return;

  const extraMachines = graph.machines ?? [];
  const poseNodes = graph.pose_graph?.nodes ?? [];
  const bindings = graph.curve_bindings ?? [];

  if (list === "machines") {
    for (const node of poseNodes) {
      if (node.kind === "machine" && node.machine === oldName) {
        node.machine = nextName;
      }
    }
    return;
  }

  if (list === "sync_group" || list === "sync_groups") {
    for (const clip of graph.clips) {
      if (clip.sync_group === oldName) clip.sync_group = nextName;
    }
    for (const t of graph.transitions) {
      if (t.sync_group === oldName) t.sync_group = nextName;
    }
    for (const machine of extraMachines) {
      for (const t of machine.transitions) {
        if (t.sync_group === oldName) t.sync_group = nextName;
      }
    }
    return;
  }

  if (list === "curve" || list === "curves") {
    for (const binding of bindings) {
      if (binding.curve === oldName) binding.curve = nextName;
    }
    return;
  }

  if (list === "cached_pose" || list === "cached_poses") {
    for (const node of poseNodes) {
      if (node.kind === "use_cached_pose" && node.name === oldName) {
        node.name = nextName;
      }
    }
    return;
  }

  if (list === "ik") {
    for (const binding of bindings) {
      if (binding.target.kind === "ik_weight" && binding.target.name === oldName) {
        binding.target.name = nextName;
      }
    }
    for (const node of poseNodes) {
      if (node.kind === "ik" && node.constraints?.length) {
        node.constraints = node.constraints.map((name) => (name === oldName ? nextName : name));
      }
    }
    return;
  }

  if (list === "parameters") {
    for (const state of [...graph.states, ...(graph.poses ?? [])]) {
      renamePoseReferences(state.pose, "parameters", oldName, nextName);
    }
    renameTransitionsParam(graph.transitions, oldName, nextName);
    for (const machine of extraMachines) {
      for (const state of machine.states) {
        renamePoseReferences(state.pose, "parameters", oldName, nextName);
      }
      renameTransitionsParam(machine.transitions, oldName, nextName);
    }
    for (const binding of bindings) {
      if (binding.target.kind === "parameter" && binding.target.name === oldName) {
        binding.target.name = nextName;
      }
    }
    for (const node of poseNodes) {
      switch (node.kind) {
        case "blend":
          if (node.parameter === oldName) node.parameter = nextName;
          break;
        case "blend_list":
          if (node.index === oldName) node.index = nextName;
          break;
        case "aim_offset":
          if (node.x === oldName) node.x = nextName;
          if (node.y === oldName) node.y = nextName;
          if (node.alpha_parameter === oldName) node.alpha_parameter = nextName;
          break;
        case "sub_graph":
          for (const mapping of node.parameters) {
            if (mapping.source === oldName) mapping.source = nextName;
          }
          break;
        case "gait":
          if (node.stride_parameter === oldName) node.stride_parameter = nextName;
          if (node.yaw_parameter === oldName) node.yaw_parameter = nextName;
          break;
      }
    }
    return;
  }

  if (list === "clips") {
    for (const state of [...graph.states, ...(graph.poses ?? [])]) {
      renamePoseReferences(state.pose, "clips", oldName, nextName);
    }
    for (const machine of extraMachines) {
      for (const state of machine.states) {
        renamePoseReferences(state.pose, "clips", oldName, nextName);
      }
    }
    for (const action of graph.actions) {
      if (action.clip === oldName) action.clip = nextName;
      for (const segment of action.segments ?? []) {
        if (segment.clip === oldName) segment.clip = nextName;
      }
    }
    for (const node of poseNodes) {
      if (node.kind === "clip" && node.clip === oldName) {
        node.clip = nextName;
      } else if (node.kind === "aim_offset") {
        for (const sample of node.samples) {
          if (sample.clip === oldName) sample.clip = nextName;
        }
      }
    }
    return;
  }

  if (list === "poses") {
    for (const state of [...graph.states, ...(graph.poses ?? [])]) {
      renamePoseReferences(state.pose, "poses", oldName, nextName);
    }
    for (const machine of extraMachines) {
      for (const state of machine.states) {
        renamePoseReferences(state.pose, "poses", oldName, nextName);
      }
    }
    return;
  }

  if (list === "masks") {
    for (const slot of graph.slots) {
      if (slot.mask === oldName) slot.mask = nextName;
    }
    for (const node of poseNodes) {
      if ((node.kind === "blend" || node.kind === "aim_offset") && node.mask === oldName) {
        node.mask = nextName;
      }
    }
    return;
  }

  if (list === "slots") {
    for (const action of graph.actions) {
      if (action.slot === oldName) action.slot = nextName;
      action.blocks = action.blocks.map((slot) => (slot === oldName ? nextName : slot));
    }
    for (const node of poseNodes) {
      if (node.kind === "slot" && node.slot === oldName) node.slot = nextName;
    }
    return;
  }

  if (list === "sockets") {
    for (const clip of graph.clips) {
      for (const event of clip.events) {
        if (event.socket === oldName) event.socket = nextName;
      }
    }
    return;
  }

  if (list === "states" || list === "groups") {
    const target = machineName
      ? extraMachines.find((m) => m.name === machineName)
      : graph;
    if (!target) return;
    if (target.initial === oldName) target.initial = nextName;
    for (const group of target.groups ?? []) {
      if (group.initial === oldName) group.initial = nextName;
      group.members = group.members.map((member) => (member === oldName ? nextName : member));
    }
    for (const t of target.transitions) {
      if (t.from === oldName) t.from = nextName;
      if (t.to === oldName) t.to = nextName;
    }
    if (!machineName && graph.layout && Object.hasOwn(graph.layout, oldName)) {
      graph.layout = { ...graph.layout, [nextName]: graph.layout[oldName] };
      delete graph.layout[oldName];
    }
  }
}
