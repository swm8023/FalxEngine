import type { GraphSource, Pair, PoseGraph, PoseNode } from "./animationGraph";

export type InputPort = "input" | "a" | "b";
export type Socket = { node: string; port: InputPort };
export type Stage = "clip" | "rest" | "slot" | "ik";
export const POSE_LIMIT = 128;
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
  if ("input" in node) return [{ port: "input", from: node.input }];
  return [];
}

// One source may fan out to several consumers. Its node flag alone cannot
// tell whether this particular blend input contributed to the result.
export function inputActive(node: PoseNode, port: InputPort, weight: number) {
  if (node.kind !== "blend") return true;
  return port === "b" ? weight > 0 : weight < 1 || !!node.additive || node.mask != null;
}

function writeInput(node: PoseNode, port: InputPort, from: string) {
  if (port === "input" && "input" in node) node.input = from;
  else if (port !== "input" && node.kind === "blend") node[port] = from;
}

function upstream(graph: PoseGraph, roots: string[], stop?: string) {
  const byId = new Map(graph.nodes.map(n => [n.id, n]));
  const visited = new Set<string>();
  const pending = [...roots];
  while (pending.length) {
    const node = byId.get(pending.pop()!);
    if (!node || node.id === stop || visited.has(node.id)) continue;
    visited.add(node.id);
    for (const { from } of inputsOf(node)) if (from) pending.push(from);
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
  if (kind === "ik") return !graph.nodes.some(n => n.kind === "ik");
  return graph.nodes.length + 2 <= POSE_LIMIT && (kind === "rest" || source.clips.length > 0);
}

// Split a single wire, keeping the existing branch on A and all other
// consumers untouched. Move the downstream columns together to make room.
export function insertStage(graph: PoseGraph, source: GraphSource, to: Socket, kind: Stage) {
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

// Immediate, addressable editing hints. The runtime compiler is still the
// authority on whether the document can be saved.
export function poseProblems(graph: PoseGraph, source: GraphSource) {
  const issues = new Map<string, string>();
  const unused = unusedPoseNodes(graph);
  const ids = new Set<string>();
  const slots = new Set<string>();
  let machine = 0, output = 0, ik = 0;
  for (const n of graph.nodes) {
    if (unused.has(n.id)) issues.set(n.id, "未接入最终输出");
    if (!n.id || ids.has(n.id)) issues.set(n.id, "节点 ID 为空或重复");
    ids.add(n.id);
    if (n.kind === "machine") machine++;
    if (n.kind === "output") output++;
    if (n.kind === "ik" && ++ik > 1) issues.set(n.id, "只能有一个 IK 节点");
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
    for (const { from, port } of inputsOf(n)) {
      const label = port === "input" ? "输入" : "输入 " + port.toUpperCase();
      if (!from) issues.set(n.id, label + " 尚未接线");
      else if (!canConnect(graph, from, { node: n.id, port })) issues.set(n.id, label + " 失效或形成循环");
    }
  }
  if (machine !== 1 || output !== 1) issues.set("", "需要一个状态机和一个输出节点");
  if (graph.nodes.length > POSE_LIMIT) issues.set("", "姿态图最多 128 个节点");
  return issues;
}
