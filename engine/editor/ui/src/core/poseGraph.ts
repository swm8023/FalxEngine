import type { GraphSource, LegChain, Pair, PoseGraph, PoseNode, Snapshot } from "./animationGraph";

export type InputPort = "input" | "a" | "b" | `in_${number}`;
export type Socket = { node: string; port: InputPort };
export type MotionKind = "inertial" | "gait" | "ground";
export type MotionNode = Extract<PoseNode, { kind: MotionKind }>;
export type Stage = "clip" | "rest" | "slot" | "ik" | MotionKind;
export const POSE_LIMIT = 128;
export const V2_POSE_LIMIT = 512;
const column = 254, row = 178;

// This is also the read-only view of legacy graphs. Nothing here writes
// to the source until the editor explicitly runs a document edit.
export function defaultPoseGraph(source: GraphSource): PoseGraph {
  const nodes: PoseNode[] = [{ id: "machine", kind: "machine", position: [0, 0] }];
  for (const [i, slot] of source.slots.entries()) {
    nodes.push({ id: "slot_" + (i + 1), kind: "slot", slot: slot.name,
      input: nodes.at(-1)!.id, position: [nodes.length * column, 0] });
  }
  nodes.push({ id: "ik", kind: "ik", input: nodes.at(-1)!.id, position: [nodes.length * column, 0] });
  nodes.push({ id: "output", kind: "output", input: "ik", position: [nodes.length * column, 0] });
  return { nodes };
}

export function inputsOf(node: PoseNode): { port: InputPort; from: string }[] {
  if (node.kind === "blend") return [{ port: "a", from: node.a }, { port: "b", from: node.b }];
  if (node.kind === "blend_list") return node.inputs.map((from, i) => ({ port: `in_${i}` as InputPort, from }));
  if (node.kind === "sub_graph") return node.input != null ? [{ port: "input", from: node.input }] : [];
  if ("input" in node && typeof node.input === "string") return [{ port: "input", from: node.input }];
  return [];
}

// One source may fan out to several consumers. Its node flag alone cannot
// tell whether this particular blend input contributed to the result.
export function inputActive(node: PoseNode, port: InputPort, weight: number) {
  if (node.kind !== "blend") return true;
  return port === "b" ? weight > 0 : weight < 1 || !!node.additive || node.mask != null;
}

function writeInput(node: PoseNode, port: InputPort, from: string) {
  if (port === "input" && node.kind === "sub_graph") {
    node.input = from || null;
  } else if (port === "input" && "input" in node && typeof node.input === "string") {
    (node as { input: string }).input = from;
  } else if ((port === "a" || port === "b") && node.kind === "blend") {
    node[port] = from;
  } else if (port.startsWith("in_") && node.kind === "blend_list") {
    const idx = Number(port.slice(3));
    if (Number.isInteger(idx) && idx >= 0 && idx < node.inputs.length) node.inputs[idx] = from;
  }
}

function upstream(graph: PoseGraph, roots: string[], stop?: string) {
  const byId = new Map(graph.nodes.map(n => [n.id, n]));
  const cachedByName = new Map<string, string>();
  for (const n of graph.nodes) {
    if (n.kind === "cached_pose" && n.name) cachedByName.set(n.name, n.id);
  }
  const visited = new Set<string>();
  const pending = [...roots];
  while (pending.length) {
    const node = byId.get(pending.pop()!);
    if (!node || node.id === stop || visited.has(node.id)) continue;
    visited.add(node.id);
    for (const { from } of inputsOf(node)) if (from) pending.push(from);
    if (node.kind === "use_cached_pose") {
      const producer = cachedByName.get(node.name);
      if (producer) pending.push(producer);
    }
  }
  return visited;
}

export function unusedPoseNodes(graph: PoseGraph) {
  const outputs = graph.nodes.filter(n => n.kind === "output").map(n => n.id);
  const connected = upstream(graph, outputs);
  return new Set(graph.nodes.filter(n => !connected.has(n.id)).map(n => n.id));
}

export function canConnect(graph: PoseGraph, from: string, to: Socket) {
  const target = graph.nodes.find(n => n.id === to.node);
  if (!target || !inputsOf(target).some(p => p.port === to.port)) return false;
  if (!from) return true;
  const source = graph.nodes.find(n => n.id === from);
  return !!source && source.kind !== "output" && !upstream(graph, [from]).has(target.id);
}

// Replacing an input never destroys the displaced subgraph. It can be
// reconnected to either branch, or removed explicitly after inspection.
export function connectPose(graph: PoseGraph, from: string, to: Socket) {
  if (!canConnect(graph, from, to)) return false;
  const target = graph.nodes.find(n => n.id === to.node)!;
  if (inputsOf(target).some(p => p.port === to.port && p.from === from)) return false;
  writeInput(target, to.port, from);
  return true;
}

function freshId(graph: PoseGraph, kind: string) {
  const ids = new Set(graph.nodes.map(n => n.id));
  let id = kind;
  for (let i = 2; ids.has(id); i++) id = kind + "_" + i;
  return id;
}

function leaf(graph: PoseGraph, source: GraphSource, kind: "clip" | "rest", x: number, y: number): PoseNode {
  for (let i = 0; i < graph.nodes.length; i++) {
    if (!graph.nodes.some(n => Math.abs(n.position[0] - x) < 210 && Math.abs(n.position[1] - y) < 140)) break;
    y += row;
  }
  const id = freshId(graph, kind);
  const position: Pair = [x, y];
  return kind === "rest" ? { id, kind, position }
    : { id, kind, position, clip: (source.clips[1] ?? source.clips[0]).name };
}

export function addPoseSource(graph: PoseGraph, source: GraphSource, to: Socket, kind: "clip" | "rest") {
  const target = graph.nodes.find(n => n.id === to.node);
  if (!target || graph.nodes.length >= POSE_LIMIT || (kind === "clip" && !source.clips.length) ||
    !inputsOf(target).some(p => p.port === to.port && !p.from)) return;
  const node = leaf(graph, source, kind, target.position[0] - column, target.position[1]);
  graph.nodes.push(node);
  writeInput(target, to.port, node.id);
  return node;
}

export function freeSlots(graph: PoseGraph, source: GraphSource, except?: string) {
  const used = new Set(graph.nodes.flatMap(n => n.kind === "slot" && n.id !== except ? [n.slot] : []));
  return source.slots.filter(s => !used.has(s.name));
}

export function stageAllowed(graph: PoseGraph, source: GraphSource, kind: Stage) {
  if (graph.nodes.length >= POSE_LIMIT) return false;
  if (kind === "slot") return freeSlots(graph, source).length > 0;
  if (kind !== "clip" && kind !== "rest") return !graph.nodes.some(n => n.kind === kind);
  return graph.nodes.length + 2 <= POSE_LIMIT && (kind === "rest" || source.clips.length > 0);
}

export function emptyLeg(): LegChain {
  return { thigh: "", shin: "", ankle: "", pole: [0, 0, 1], sole_height: 0 };
}

// Match the courier's actual joint labels, or their unambiguous full paths.
// Its left leg is at +X, the knee bends toward +Z and the sole is 0.11 below the foot.
export function courierBones(bones: readonly string[]) {
  const find = (name: string) => {
    const matches = bones.filter(b => b === name || b.endsWith("/" + name));
    return matches.length === 1 ? matches[0] : "";
  };
  const legs: LegChain[] = [];
  for (const side of ["Left", "Right"]) {
    const thigh = find(side + "Thigh"), shin = find(side + "Knee"), ankle = find(side + "Foot");
    if (thigh && shin && ankle) legs.push({
      thigh, shin, ankle, pole: [side === "Left" ? 0.13 : -0.13, 0.47, 0.65], sole_height: 0.11,
    });
  }
  return { pelvis: find("Hips"), spine: find("Spine"), legs };
}

function motionStage(graph: PoseGraph, kind: MotionKind, input: string, position: Pair, bones: readonly string[]): MotionNode {
  const base = { id: freshId(graph, kind), input, position };
  if (kind === "inertial") return { ...base, kind, duration: 0.16 };
  const preset = courierBones(bones);
  const other = graph.nodes.find(n => n.kind === "gait" || n.kind === "ground");
  const pelvis = other?.pelvis || preset.pelvis;
  const legs = other?.legs.length ? structuredClone(other.legs) : preset.legs.length ? preset.legs : [emptyLeg()];
  return kind === "gait"
    ? { ...base, kind, pelvis, legs, spine: preset.spine, stride: 1, yaw: 0, stride_parameter: null, yaw_parameter: null }
    : { ...base, kind, pelvis, legs, plant: 0.005, release: 0.025, max_distance: 0.24, max_pelvis: 0.1 };
}

// Split a single wire, keeping the existing branch on A and all other
// consumers untouched. Move the downstream columns together to make room.
export function insertStage(graph: PoseGraph, source: GraphSource, to: Socket, kind: Stage, bones: readonly string[] = []) {
  const target = graph.nodes.find(n => n.id === to.node);
  const from = target && inputsOf(target).find(p => p.port === to.port)?.from;
  if (!target || !from || !canConnect(graph, from, to) || !stageAllowed(graph, source, kind)) return;
  const [x, y] = target.position;
  for (const n of graph.nodes) if (n.position[0] >= x) n.position[0] += column;
  const position: Pair = [x, y];
  let node: PoseNode;
  if (kind === "slot") {
    node = { id: freshId(graph, kind), kind, input: from, position, slot: freeSlots(graph, source)[0].name };
  } else if (kind === "ik") {
    node = { id: freshId(graph, kind), kind, input: from, position };
  } else if (kind === "inertial" || kind === "gait" || kind === "ground") {
    node = motionStage(graph, kind, from, position, bones);
  } else {
    const b = leaf(graph, source, kind, x - column, y + row);
    graph.nodes.push(b);
    node = { id: freshId(graph, "blend"), kind: "blend", a: from, b: b.id, position,
      alpha: 0.5, parameter: null, mask: null, additive: false };
  }
  graph.nodes.push(node);
  writeInput(target, to.port, node.id);
  return node;
}

export function deletePoseNode(graph: PoseGraph, id: string) {
  const node = graph.nodes.find(n => n.id === id);
  if (!node || node.kind === "machine" || node.kind === "output") return false;
  graph.nodes = graph.nodes.filter(n => n !== node);
  for (const n of graph.nodes) {
    for (const { port, from } of inputsOf(n)) if (from === id) writeInput(n, port, "");
  }
  return true;
}

// Only the bypassed node and exclusively-owned dependencies of its
// discarded branch may be removed. Preserve unrelated drafts and fan-out.
export function bypassPoseNode(graph: PoseGraph, id: string, port: InputPort) {
  const node = graph.nodes.find(n => n.id === id);
  if (!node || node.kind === "output") return false;
  const keep = inputsOf(node).find(p => p.port === port)?.from;
  if (!keep || !canConnect(graph, keep, { node: id, port })) return false;
  const branch = upstream(graph, [id]);
  const other = graph.nodes.filter(n => !branch.has(n.id)).map(n => n.id);
  const retained = upstream(graph, [...other, keep], id);
  if (graph.nodes.some(n => n.kind === "machine" && !retained.has(n.id))) return false;
  graph.nodes = graph.nodes.filter(n => retained.has(n.id));
  for (const n of graph.nodes) {
    for (const input of inputsOf(n)) if (input.from === id) writeInput(n, input.port, keep);
  }
  return true;
}

// Walk backwards from output to put a shared source in the leftmost
// column that satisfies every consumer. Keep unfinished nodes on a shelf.
export function arrangePoseGraph(graph: PoseGraph) {
  const byId = new Map(graph.nodes.map(n => [n.id, n]));
  const depth = new Map<string, number>();
  const visiting = new Set<string>();
  const visit = (id: string, d: number) => {
    const node = byId.get(id);
    if (!node || visiting.has(id) || d <= (depth.get(id) ?? -1)) return;
    visiting.add(id);
    depth.set(id, d);
    for (const { from } of inputsOf(node)) visit(from, d + 1);
    visiting.delete(id);
  };
  for (const node of graph.nodes) if (node.kind === "output") visit(node.id, 0);
  const left = Math.max(0, ...depth.values());
  const columns = Array.from({ length: left + 1 }, () => [] as PoseNode[]);
  for (const [id, d] of depth) columns[left - d].push(byId.get(id)!);
  columns.forEach((items, x) => items.forEach((n, y) => {
    n.position = [x * column, (y - (items.length - 1) / 2) * row];
  }));
  const bottom = (Math.max(...columns.map(items => items.length)) + 1) / 2;
  graph.nodes.filter(n => !depth.has(n.id)).forEach((n, i) => {
    n.position = [i % 4 * column, (bottom + Math.floor(i / 4)) * row];
  });
}

// Joint arrays need not be in hierarchy order. Resolve duplicate names by full
// path when a preview skeleton is available. Failed previews still allow edits
// against the list of names from the bound model.
export function motionBones(bones: readonly string[] = [], joints?: Snapshot["joints"]) {
  const names = joints?.length ? joints.map(j => j.name) : bones;
  const ids = new Map<string, number>();
  const track = (name: string, id: number) => {
    if (name) ids.set(name, ids.has(name) ? -1 : id);
  };
  names.forEach(track);
  const paths = names.map((name, id) => {
    if (!joints?.length) return name;
    const parts = [name];
    let parent = joints[id].parent;
    while (parent != null && joints[parent] && parts.length < names.length) {
      parts.push(joints[parent].name);
      parent = joints[parent].parent;
    }
    const path = parts.reverse().join("/");
    if (path !== name) track(path, id);
    return path;
  });
  const options = names.map((name, id) => ids.get(name) === id ? name : ids.get(paths[id]) === id ? paths[id] : "");
  const resolve = (name: string) => ids.get(name) ?? (!joints?.length ? ids.get(name.split("/").at(-1)!) : undefined) ?? -1;
  const fromFoot = (name: string) => {
    const shin = joints?.[resolve(name)]?.parent;
    const thigh = shin == null ? null : joints?.[shin]?.parent;
    if (thigh != null && shin != null && options[thigh] && options[shin])
      return { thigh: options[thigh], shin: options[shin] };
  };
  const ordered = (parent: string, child: string) => {
    if (!joints?.length) return true;
    const a = resolve(parent), b = resolve(child);
    return a >= 0 && b >= 0 && paths[b].startsWith(paths[a] + "/");
  };
  return { names: options.filter(Boolean), bound: !!names.length, hierarchy: !!joints?.length, resolve, fromFoot, ordered };
}

export type MotionBones = ReturnType<typeof motionBones>;

function motionProblem(node: MotionNode, source: GraphSource, rig: MotionBones) {
  // The compiler and the saved document use f32. Compare in the same
  // precision, including round-tripped boundary values like PI and 0.01.
  const between = (n: number, min: number, max = Infinity) => Number.isFinite(n) && Number.isFinite(Math.fround(n)) &&
    Math.fround(n) >= Math.fround(min) && Math.fround(n) <= Math.fround(max);
  if (node.kind === "inertial") return between(node.duration, 0.01, 1) ? "" : "惯性时长应为 0.01 至 1 秒";
  if (node.kind === "gait") {
    if (!between(node.stride, 0.25, 2)) return "步幅倍率应为 0.25 至 2";
    if (!between(node.yaw, -Math.PI, Math.PI)) return "朝向应在 −π 至 π 弧度之间";
    for (const param of [node.stride_parameter, node.yaw_parameter]) {
      if (param != null && !source.parameters.some(p => p.name === param && "float" in p.default))
        return "步幅和朝向只能绑定已有浮点参数";
    }
  } else {
    if (!between(node.max_distance, 0) || !between(node.plant, 0) ||
      !between(node.release, 0, node.max_distance) || Math.fround(node.plant) >= Math.fround(node.release))
      return "接触高度需非负且低于释放高度，释放高度不能超过最大距离";
    if (!between(node.max_pelvis, 0, node.max_distance)) return "骨盆修正上限应在 0 和最大距离之间";
  }
  if (node.legs.length < 1 || node.legs.length > 8) return "需要 1 至 8 条腿链";
  const used = new Set<number | string>();
  const names = [node.pelvis, ...(node.kind === "gait" ? [node.spine] : [])];
  for (const leg of node.legs) {
    if (leg.pole.length !== 3 || !leg.pole.every(v => between(v, -Infinity))) return "极点必须包含三个有限坐标";
    if (!between(leg.sole_height, 0)) return "脚底高度必须非负";
    names.push(leg.thigh, leg.shin, leg.ankle);
  }
  for (const name of names) {
    if (!name?.trim() || name.split("/").some(s => !s.trim())) return "请补齐骨骼名称或路径";
    const id = rig.resolve(name);
    if (rig.bound && id < 0) return "未找到唯一骨骼 · " + name;
    const key = id < 0 ? name : id;
    if (used.has(key)) return "骨骼不能重复 · " + name;
    used.add(key);
  }
  if (!rig.hierarchy) return "";
  if (node.kind === "gait" && !rig.ordered(node.pelvis, node.spine)) return "脊柱应位于骨盆下级";
  const roots = node.kind === "gait" ? [node.spine] : [];
  for (const leg of node.legs) {
    if (!rig.ordered(node.pelvis, leg.thigh) || !rig.ordered(leg.thigh, leg.shin) || !rig.ordered(leg.shin, leg.ankle))
      return "请按骨盆、大腿、小腿、脚踝的层级取骨";
    if (roots.some(root => rig.ordered(root, leg.thigh) || rig.ordered(leg.thigh, root)))
      return "脊柱与各腿链需要独立分支";
    roots.push(leg.thigh);
  }
  return "";
}

// Immediate, addressable editing hints. The runtime compiler is still the
// authority on whether the document can be saved.
export function poseProblems(graph: PoseGraph, source: GraphSource, bones: readonly string[] | MotionBones = []) {
  const issues = new Map<string, string>();
  const rig = "resolve" in bones ? bones : motionBones(bones);
  const processors = new Set<MotionKind>();
  const unused = unusedPoseNodes(graph);
  const ids = new Set<string>();
  const slots = new Set<string>();
  const cachedNames = new Set<string>();
  for (const n of graph.nodes) {
    if (n.kind === "cached_pose" && n.name) cachedNames.add(n.name);
  }
  const hasV2 = graph.nodes.some(n =>
    n.kind === "blend_list" || n.kind === "cached_pose" || n.kind === "use_cached_pose" ||
    n.kind === "sub_graph" || n.kind === "aim_offset" || n.kind === "fabrik" ||
    n.kind === "twist" || n.kind === "modify_bone" || n.kind === "spring_bone" ||
    (n.kind === "machine" && !!n.machine) || (n.kind === "ik" && !!(n.constraints && n.constraints.length))
  );
  const limit = hasV2 ? V2_POSE_LIMIT : POSE_LIMIT;
  let machine = 0, output = 0, fullIk = 0;
  for (const n of graph.nodes) {
    if (unused.has(n.id) && n.kind !== "cached_pose") issues.set(n.id, "未接入最终输出");
    if (!n.id || ids.has(n.id)) issues.set(n.id, "节点 ID 为空或重复");
    ids.add(n.id);
    if (n.kind === "machine") {
      if (!n.machine) machine++;
      else if (!(source.machines ?? []).some(m => m.name === n.machine)) issues.set(n.id, "未找到次级状态机 · " + n.machine);
    }
    if (n.kind === "output") output++;
    if (n.kind === "ik" && (!n.constraints || !n.constraints.length) && ++fullIk > 1) issues.set(n.id, "只能有一个全量 IK 节点");
    if (n.kind === "inertial" || n.kind === "gait" || n.kind === "ground") {
      const issue = motionProblem(n, source, rig);
      if (issue) issues.set(n.id, issue);
      if (processors.has(n.kind)) issues.set(n.id, "每种运动节点只能插入一次");
      processors.add(n.kind);
    }
    if (n.kind === "clip" && !source.clips.some(c => c.name === n.clip)) issues.set(n.id, "请选择有效片段");
    if (n.kind === "slot") {
      if (slots.has(n.slot) || !source.slots.some(s => s.name === n.slot)) issues.set(n.id, "动作槽缺失或重复");
      slots.add(n.slot);
    }
    if (n.kind === "blend") {
      if (n.parameter != null && !source.parameters.some(p => p.name === n.parameter && "float" in p.default))
        issues.set(n.id, "混合参数必须是浮点数");
      if (n.mask != null && !source.masks.some(m => m.name === n.mask)) issues.set(n.id, "骨骼遮罩已失效");
      const alpha = n.alpha ?? 0.5;
      if (!Number.isFinite(alpha) || alpha < 0 || alpha > 1) issues.set(n.id, "混合权重应在 0 到 1 之间");
    }
    if (n.kind === "blend_list") {
      if (!source.parameters.some(p => p.name === n.index && ("int" in p.default || "bool" in p.default)))
        issues.set(n.id, "切换参数必须是整数或布尔");
      if (n.inputs.length < 2) issues.set(n.id, "至少需要 2 个分支输入");
    }
    if (n.kind === "cached_pose" && !n.name.trim()) issues.set(n.id, "请指定缓存姿态名称");
    if (n.kind === "use_cached_pose" && !cachedNames.has(n.name)) issues.set(n.id, "找不到对应的缓存姿态 · " + n.name);
    if (n.kind === "sub_graph" && !n.graph) issues.set(n.id, "请选择引用的子动画图");
    for (const { from, port } of inputsOf(n)) {
      const label = port === "input" ? "输入" : port.startsWith("in_") ? "分支 " + port.slice(3) : "输入 " + port.toUpperCase();
      if (!from) issues.set(n.id, label + " 尚未接线");
      else if (!canConnect(graph, from, { node: n.id, port })) issues.set(n.id, label + " 失效或形成循环");
    }
  }
  if (machine !== 1 || output !== 1) issues.set("", "需要一个主状态机和一个输出节点");
  if (graph.nodes.length > limit) issues.set("", `姿态图最多 ${limit} 个节点`);
  return issues;
}
