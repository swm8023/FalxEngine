import type { EngineBridge } from "./engineBridge";
import type { ModelInspection } from "./types";
import {
  renameV2References,
  type BoneModifyDef,
  type CurveBinding,
  type Expr,
  type FabrikChainDef,
  type PreviewTerrainPreset,
  type RootMotionBlend,
  type SpineWeight,
  type SpringChainDef,
  type SpringColliderDef,
  type StateMachineDef,
  type TransitionCurve,
  type TwistRuleDef,
  type V2GraphSource,
} from "./animationGraphV2.ts";
import type { ViewportOverlayData } from "../panels/animation/ViewportGizmoOverlay";
import type { SkinMode } from "../panels/animation/AnimationToolsPanel";

export type {
  BoneModifyDef,
  CurveBinding,
  Expr,
  FabrikChainDef,
  PreviewTerrainPreset,
  RootMotionBlend,
  SpineWeight,
  SpringChainDef,
  SpringColliderDef,
  StateMachineDef,
  TransitionCurve,
  TwistRuleDef,
  ViewportOverlayData,
  SkinMode,
};

// Keep the wire format identical to runtime/animation/schema.rs. Editor selection,
// playback overrides and undo history never travel in the source document.
export type Value = { float: number } | { bool: boolean } | { int: number } | { trigger: boolean };
export type ValueKind = "float" | "int" | "bool" | "trigger";
export type Parameter = { name: string; default: Value; auto_reset?: boolean };
export type Marker = { name: string; time: number };
export type Notify = Marker & { end: number | null; socket: string | null; payload: unknown };
export type Pair = [number, number];
export type Vec3 = [number, number, number];
export type Curve = { name: string; keys: Pair[] };
export type MotionKey = { time: number; translation: Vec3; yaw: number };
export type Clip = {
  name: string; asset: string; start: number; end: number; speed: number; looping: boolean;
  markers: Marker[]; events: Notify[]; curves: Curve[]; motion: MotionKey[]; motion_bone: string | null;
  sync_group?: string | null; streaming?: boolean;
};
export type BlendPoint = { x: number; y: number; clip: string };
export type Pose =
  | { kind: "reference"; name: string }
  | { kind: "clip"; clip: string }
  | { kind: "blend1d"; x: string; samples: BlendPoint[] }
  | { kind: "blend2d"; x: string; y: string; samples: BlendPoint[] }
  | { kind: "select"; parameter: string; off: string; on: string };
export type State = { name: string; pose: Pose };
export type StateGroup = { name: string; initial: string; members: string[] };
export type IkConstraint =
  | { kind: "aim"; name: string; bone: string; axis: Vec3; direction: Vec3; weight: number }
  | { kind: "limb"; name: string; root: string; mid: string; tip: string; target: Vec3; pole: Vec3; normal: Vec3 | null; weight: number; soft?: number; max_stretch?: number };
export type Condition = { parameter: string; op: "eq" | "ne" | "lt" | "le" | "gt" | "ge"; value: Value };
export type Transition = {
  from: string; to: string; duration: number; exit_phase: number | null; conditions: Condition[];
  interrupt?: boolean; expr?: Expr | null; curve?: TransitionCurve;
};
export type ActionSegment = { name: string; clip: string; blend: number; cancel: Pair[] };
export type Action = {
  name: string; slot: string; clip: string; priority: number; fade_in: number; fade_out: number;
  sections: Marker[]; cancel: Pair[]; blocks: string[];
  segments?: ActionSegment[]; looping?: boolean;
};
export type LegChain = { thigh: string; shin: string; ankle: string; pole: Vec3; sole_height: number };
export type PoseNode = { id: string; position: Pair } & (
  | { kind: "machine"; machine?: string | null }
  | { kind: "rest" }
  | { kind: "clip"; clip: string; looping?: boolean; sync_to_machine?: boolean }
  | { kind: "slot"; input: string; slot: string }
  | { kind: "blend"; a: string; b: string; alpha: number; parameter?: string | null;
      mask?: string | null; additive?: boolean; mesh_space?: boolean }
  | { kind: "blend_list"; index: string; inputs: string[]; blend_time?: number; curve?: TransitionCurve }
  | { kind: "cached_pose"; name: string; input: string }
  | { kind: "use_cached_pose"; name: string }
  | { kind: "sub_graph"; graph: string; parameters?: { target: string; source: string }[]; input?: string | null }
  | { kind: "aim_offset"; input: string; x: string; y: string; samples: BlendPoint[]; alpha?: number; alpha_parameter?: string | null; mask?: string | null }
  | { kind: "ik"; input: string; constraints?: string[] }
  | { kind: "fabrik"; input: string; chains: FabrikChainDef[] }
  | { kind: "twist"; input: string; rules: TwistRuleDef[] }
  | { kind: "modify_bone"; input: string; ops: BoneModifyDef[] }
  | { kind: "spring_bone"; input: string; chains: SpringChainDef[]; colliders: SpringColliderDef[] }
  | { kind: "inertial"; input: string; duration: number }
  | { kind: "gait"; input: string; pelvis: string; spine: string; spines?: SpineWeight[]; legs: LegChain[];
      stride: number; yaw: number; stride_parameter?: string | null; yaw_parameter?: string | null }
  | { kind: "ground"; input: string; pelvis: string; legs: LegChain[];
      plant: number; release: number; max_distance: number; max_pelvis: number }
  | { kind: "output"; input: string }
);
export type PoseGraph = { nodes: PoseNode[] };
export type GraphSource = {
  version?: number;
  uid: string; skeleton: string; parameters: Parameter[]; clips: Clip[];
  states: State[]; initial: string; transitions: Transition[];
  groups?: StateGroup[]; poses?: State[]; layout?: Record<string, Pair>; ik?: IkConstraint[];
  pose_graph?: PoseGraph | null;
  machines?: StateMachineDef[];
  curve_bindings?: CurveBinding[];
  root_motion_blend?: RootMotionBlend;
  masks: { name: string; branches: { bone: string; weight: number }[] }[];
  slots: { name: string; mask: string | null; additive: boolean }[];
  actions: Action[];
  sockets: { name: string; bone: string; translation: Vec3; rotation: [number, number, number, number] }[];
};
export type Snapshot = {
  quality?: { joint_delta_deg: number; hand_error: number; slip: number; pelvis: number;
    locked: number; inertia: number; stride: number; yaw: number } | null;
  uid: string;
  pose_graph?: { nodes: { id: string; weight: number; active: boolean }[]; buffers: number } | null;
  tick?: number; version?: number; last_solved_tick?: number; error?: string | null;
  actual?: { translation: Vec3; yaw: number };
  joints?: { name: string; parent: number | null; position: Vec3 }[];
  overlay?: ViewportOverlayData;
  graph: {
    path?: string[]; triangles?: number[][][];
    state: string; parameters: Inputs; leader: string; phase: number; time: number; marker: string | null;
    transition: { from: string; to: string; progress: number } | null;
  };
  samples: { clip: number; time: number; weight: number; slot: number | null }[];
  events: { clip: number; notify: number; token: number; cycle: number; edge: string; offset: number; socket?: number[] | null }[];
  actions: {
    active: { name: string; token: number; slot: string; clip: string; section: string | null; cancel_window: boolean; weight: number;
      segment?: string; segment_index?: number; segment_time?: number }[];
    windows: unknown[]; markers: { name: string; offset: number }[];
  };
  motion: { translation: Vec3; yaw: number };
  sockets: Record<string, number[]>;
  ik?: { aim: number; limbs: number; aim_errors?: (number | null)[] };
};
export type BudgetSettings = { max_visual_solves: number | null; hidden_stride: number };
export type Budget = BudgetSettings & { active: number; solved: number; event_solves: number; tracks: number; bones: number };
export type Instance = {
  entity: string; name: string; graph: string; error: string | null; snapshot: Snapshot | null;
  history?: Snapshot[]; budget?: Budget;
};
export type Inputs = Record<string, Value>;
export type GraphRequest =
  | { op: "read"; uid: string }
  | { op: "write" | "validate"; source: GraphSource }
  | {
      op: "preview"; source: GraphSource; time: number; parameters: Inputs;
      action?: string; section?: string;
      terrain?: PreviewTerrainPreset;
      morph_overrides?: Record<string, number>;
      skin_mode?: SkinMode;
      mask_name?: string;
      aspect?: number;
    }
  | { op: "inspect"; entity?: string; budget?: BudgetSettings };
export type GraphReply = {
  read: GraphSource;
  validate: { ok: true };
  write: { path: string; content: string };
  preview: Snapshot;
  inspect: Instance[];
};

export function newGraph(skeleton = ""): GraphSource {
  return {
    uid: crypto.randomUUID(), skeleton, parameters: [], clips: [], states: [], initial: "",
    transitions: [], masks: [], slots: [], actions: [], sockets: [],
  };
}

export function unique(items: { name: string }[], name: string) {
  const names = new Set(items.map(item => item.name));
  let suffix = 1;
  let candidate = name;
  while (names.has(candidate)) candidate = name + "_" + ++suffix;
  return candidate;
}

export function appendClip(graph: GraphSource, asset: string, label: string, duration: number) {
  const name = unique(graph.clips, label || "Clip");
  graph.clips.push({
    name, asset, start: 0, end: duration, speed: 1, looping: true,
    markers: [], events: [], curves: [], motion: [], motion_bone: null,
  });
  if (!graph.states.length) {
    graph.states.push({ name, pose: { kind: "clip", clip: name } });
    graph.initial = name;
  }
}

export type NamedList = Exclude<
  keyof GraphSource,
  "uid" | "skeleton" | "initial" | "transitions" | "layout" | "pose_graph" | "version" | "curve_bindings" | "root_motion_blend"
>;

// Rename only the appropriate reference domain. For example, an event name
// or an arbitrary payload string is never a reference to a clip.
export function rename(graph: GraphSource, list: NamedList, index: number, next: string) {
  const item = graph[list]?.[index];
  if (!item || item.name === next) return;
  const old = item.name;
  item.name = next;
  renameV2References(graph as unknown as V2GraphSource, list, old, next);
  for (const node of graph.pose_graph?.nodes ?? []) {
    if (list === "clips" && node.kind === "clip" && node.clip === old) node.clip = next;
    if (list === "slots" && node.kind === "slot" && node.slot === old) node.slot = next;
    if (list === "parameters" && node.kind === "blend" && node.parameter === old) node.parameter = next;
    if (list === "parameters" && node.kind === "gait") {
      if (node.stride_parameter === old) node.stride_parameter = next;
      if (node.yaw_parameter === old) node.yaw_parameter = next;
    }
    if (list === "masks" && node.kind === "blend" && node.mask === old) node.mask = next;
  }
  const poses = [...graph.states, ...graph.poses ?? []];
  if (list === "states" || list === "groups") {
    if (graph.initial === old) graph.initial = next;
    for (const group of graph.groups ?? []) {
      if (group.initial === old) group.initial = next;
      group.members = group.members.map(name => name === old ? next : name);
    }
    if (graph.layout && Object.hasOwn(graph.layout, old)) {
      graph.layout = { ...graph.layout, [next]: graph.layout[old] };
      delete graph.layout[old];
    }
    for (const t of graph.transitions) {
      if (t.from === old) t.from = next;
      if (t.to === old) t.to = next;
    }
  } else if (list === "poses") {
    for (const { pose } of poses)
      if (pose.kind === "reference" && pose.name === old) pose.name = next;
  } else if (list === "clips") {
    for (const { pose } of poses) {
      if (pose.kind === "clip") {
        if (pose.clip === old) pose.clip = next;
      } else if (pose.kind === "select") {
        if (pose.on === old) pose.on = next;
        if (pose.off === old) pose.off = next;
      } else if ("samples" in pose) {
        for (const s of pose.samples) if (s.clip === old) s.clip = next;
      }
    }
    for (const action of graph.actions) {
      if (action.clip === old) action.clip = next;
      for (const segment of action.segments ?? []) if (segment.clip === old) segment.clip = next;
    }
  } else if (list === "parameters") {
    for (const { pose } of poses) {
      if ("x" in pose && pose.x === old) pose.x = next;
      if ("y" in pose && pose.y === old) pose.y = next;
      if ("parameter" in pose && pose.parameter === old) pose.parameter = next;
    }
    for (const t of graph.transitions)
      for (const c of t.conditions) if (c.parameter === old) c.parameter = next;
  } else if (list === "slots") {
    for (const a of graph.actions) {
      if (a.slot === old) a.slot = next;
      a.blocks = a.blocks.map(s => s === old ? next : s);
    }
  } else if (list === "masks") {
    for (const s of graph.slots) if (s.mask === old) s.mask = next;
  } else if (list === "sockets") {
    for (const clip of graph.clips)
      for (const event of clip.events) if (event.socket === old) event.socket = next;
  }
}

export const valueKind = (v: Value) => Object.keys(v)[0] as ValueKind;
export const scalar = (v: Value) => Number(Object.values(v)[0]);
export function asValue(kind: ValueKind, number = 0): Value {
  switch (kind) {
    case "bool": return { bool: !!number };
    case "trigger": return { trigger: !!number };
    case "int": return { int: Math.trunc(number) };
    case "float": return { float: number };
  }
}

export function previewInputs(graph: GraphSource, overrides: Inputs): Inputs {
  return Object.fromEntries(graph.parameters.map(p => {
    const v = Object.hasOwn(overrides, p.name) && overrides[p.name];
    return [p.name, v && valueKind(v) === valueKind(p.default) ? v : p.default];
  }));
}

export const clamp = (n: number, lo: number, hi: number) => Math.max(lo, Math.min(n, hi));
export function duration(clip?: Clip) {
  // Rust subtracts two f32 source times. Matching it prevents an end key
  // on a trimmed range from rounding past the accepted interval on save.
  return clip ? Math.max(0, Math.fround(Math.fround(clip.end) - Math.fround(clip.start))) : 0;
}

export type PreviewCycle = { state: string; leader: string; period: number; since: number };

// Only loop a settled directional blend. Its followers share the leader's
// phase, including marker remapping and reverse playback.
export function previewCycle(source: GraphSource, frame: Snapshot, time: number, last?: PreviewCycle): PreviewCycle | undefined {
  const { state, leader, triangles, transition } = frame.graph;
  if (!triangles?.length || transition || frame.quality?.inertia || !frame.samples.length) return;
  for (const sample of frame.samples) {
    const clip = source.clips[sample.clip];
    if (sample.slot != null || !clip?.looping || clip.motion.length || clip.motion_bone) return;
  }
  const clip = source.clips.find(c => c.name === leader);
  if (!clip || !clip.speed) return;
  const period = duration(clip) / Math.abs(clip.speed);
  if (!(period > 0 && Number.isFinite(period))) return;
  const since = last?.state === state ? Math.min(last.since, time) : time;
  return { state, leader, period, since };
}

export type PreviewSample = { frame: Snapshot; time: number };

// Changing the blend leader changes the period of an absolute seek. Keep the
// pose that the new leader was already contributing, including marker sync.
export function handoffTime(source: GraphSource, previous: PreviewSample, frame: Snapshot, time: number, total: number) {
  const before = previous.frame;
  const next = previewCycle(source, frame, time);
  if (!next || before.graph.state !== next.state || before.graph.leader === next.leader) return time;
  const index = source.clips.findIndex(c => c.name === next.leader);
  const clip = source.clips[index];
  const sample = before.samples.find(s => s.slot == null && s.clip === index);
  const phase = sample ? (sample.time - clip.start) / duration(clip) : before.graph.phase;
  const elapsed = Math.max(0, time - previous.time);
  const shift = (phase - frame.graph.phase) * Math.sign(clip.speed) + elapsed / next.period;
  let target = time + (shift - Math.round(shift)) * next.period;
  if (target < 0) target += next.period;
  if (target > total) target -= next.period;
  return target >= 0 && target <= total && Math.abs(target - time) > 1e-5 ? target : time;
}

export function wrapPreview(time: number, total: number, cycle?: PreviewCycle): number {
  if (time < total) return time;
  if (cycle) {
    // Absolute seeks are bounded by the history limit. Rewind by an integral
    // number of strides inside the steady interval, retaining frame overshoot.
    const length = Math.floor((total - cycle.since) / cycle.period) * cycle.period;
    if (length > 0) return total - length + (time - total) % length;
  }
  return time % total;
}

export type Handle = "move" | "start" | "end";
export function retime(
  range: { time: number; end?: number | null }, target: number, length: number, handle: Handle
) {
  if (range.end == null) return { time: clamp(target, 0, length), end: null };
  const gap = Math.min(length, 0.001);
  const start = clamp(range.time, 0, length - gap);
  const end = clamp(range.end, start + gap, length);
  if (handle === "end") return { time: start, end: clamp(target, start + gap, length) };
  if (handle === "start") return { time: clamp(target, 0, end - gap), end };
  const width = end - start;
  const time = clamp(target, 0, length - width);
  return { time, end: Math.min(length, time + width) };
}

export function sortTrack<T extends Pair | { time: number }>(track: T[], item: T) {
  const time = (key: T) => Array.isArray(key) ? key[0] : key.time;
  track.sort((a, b) => time(a) - time(b));
  return track.indexOf(item);
}

// For a single-clip scrub the UI clock is clip-relative, regardless of machine
// transitions, speed or looping. Use the same isolated player and binding path.
export function soloClip(source: GraphSource, index: number): GraphSource {
  const clip = source.clips[index];
  return {
    ...source, clips: [{ ...clip, speed: 1, looping: false }],
    states: [{ name: clip.name, pose: { kind: "clip", clip: clip.name } }], initial: clip.name,
    transitions: [], actions: [], slots: [], masks: [], parameters: [],
    groups: [], poses: [], layout: {}, pose_graph: undefined,
    machines: undefined, curve_bindings: undefined,
  };
}

export function geometryUid(parts: ModelInspection["sub_assets"], requested: string) {
  const meshes = parts.filter(a => a.kind === "Mesh" && a.sub_name);
  return (meshes.find(a => a.uid === requested) ?? meshes.find(a => a.source_index === 0) ?? meshes[0])?.uid ?? "";
}

export async function prepareRig(
  bridge: EngineBridge, skeleton: string, clips: string[], active: () => boolean
) {
  if (!bridge.openRig || !bridge.loadPreviewAsset) throw Error("当前后端不支持骨架预览");
  const model: ModelInspection = await bridge.inspectModel(skeleton);
  if (!active()) return;
  if (model.binding_error) throw Error(model.binding_error);
  const parts = model.sub_assets.filter(a => a.kind === "Mesh");
  const index = parts.find(a => a.uid === skeleton)?.source_index ?? 0;
  const meshes: [number, string][] = [[index, skeleton]];
  for (const part of parts) {
    if (part.source_index !== index) meshes.push([part.source_index, part.uid]);
  }
  // The first mesh owns the rig, but each visible node resolves by glTF index.
  const assets = [...new Set([...meshes.map(([, uid]) => uid), ...clips.filter(Boolean)])];
  // WebView2 allows 32 outstanding calls shared with thumbnails, input and rendering.
  // Stop scheduling the next batch as soon as the owner changes.
  const batch = 6;
  for (let i = 0; i < assets.length; i += batch) {
    await Promise.all(assets.slice(i, i + batch).map(uid => bridge.loadPreviewAsset!(uid)));
    if (!active()) return;
  }
  bridge.activatePreview("model", skeleton);
  return { model, rig: bridge.openRig(meshes) };
}
