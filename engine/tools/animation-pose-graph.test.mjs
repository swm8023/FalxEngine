import test from "node:test";
import assert from "node:assert/strict";
import { newGraph, appendClip } from "../editor/ui/src/core/animationGraph.ts";
import { openGraph, closeGraph, editGraph, graphHistory, useGraphDocuments } from "../editor/ui/src/core/animationDocuments.ts";
import {
  addPoseSource, arrangePoseGraph, bypassPoseNode, connectPose, defaultPoseGraph, deletePoseNode,
  inputActive, inputsOf, insertStage, poseProblems, unusedPoseNodes,
} from "../editor/ui/src/core/poseGraph.ts";

const input = (node, port = "input") => ({ node, port });
const find = (graph, id) => graph.nodes.find(n => n.id === id);
const output = input("output");

function fixture() {
  const source = newGraph();
  appendClip(source, crypto.randomUUID(), "Idle", 2);
  appendClip(source, crypto.randomUUID(), "Run", 1);
  source.slots.push({ name: "Body", mask: null, additive: false }, { name: "Hands", mask: null, additive: true });
  source.parameters.push({ name: "speed", default: { float: 0.25 } }, { name: "jump", default: { bool: true } });
  source.masks.push({ name: "Upper", branches: [] });
  return source;
}

test("implicit graph is a pure, deterministic view of every slot in source order", () => {
  const source = fixture();
  const original = structuredClone(source);
  const graph = defaultPoseGraph(source);
  assert.deepEqual(graph, defaultPoseGraph({ ...source, pose_graph: null }));
  assert.deepEqual(graph.nodes.map(n => n.slot ?? n.kind), ["machine", "Body", "Hands", "ik", "output"]);
  assert.equal(new Set(graph.nodes.map(n => n.id)).size, graph.nodes.length);
  for (const [index, node] of graph.nodes.entries()) {
    assert.deepEqual(inputsOf(node).map(p => p.from), index ? [graph.nodes[index - 1].id] : []);
  }
  assert.equal(poseProblems(graph, source).size, 0);
  graph.nodes[0].position[0] = -300;
  assert.deepEqual(source, original);
  assert.deepEqual(defaultPoseGraph(newGraph()).nodes.map(n => n.kind), ["machine", "ik", "output"]);
});

test("one insertion splits exactly the selected connection and creates a real clip or rest branch", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const mix = insertStage(graph, source, input("ik"), "clip");
  assert.equal(mix.kind, "blend");
  assert.equal(mix.alpha, 0.5);
  assert.equal(find(graph, mix.a).slot, "Hands");
  assert.equal(find(graph, mix.b).clip, "Run");
  assert.equal(find(graph, "ik").input, mix.id);
  assert.equal(find(graph, "output").input, "ik");
  const nested = insertStage(graph, source, input(mix.id, "b"), "rest");
  assert.equal(mix.b, nested.id);
  assert.equal(find(graph, nested.a).kind, "clip");
  assert.equal(find(graph, nested.b).kind, "rest");
  assert.equal(poseProblems(graph, source).size, 0);
  assert.equal(new Set(graph.nodes.map(n => n.position.join())).size, graph.nodes.length);
});

test("socket replacement permits fan-out and rejects cycles, invalid ports, missing IDs and output as a source", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const mix = insertStage(graph, source, output, "rest");
  const saved = structuredClone(graph);
  for (const [from, to] of [[mix.id, input("ik")], [mix.id, input(mix.id, "a")], ["output", input("ik")],
    ["machine", input("machine")], ["machine", input("ik", "b")], ["?", output], ["machine", input("?")]]) {
    assert.equal(connectPose(graph, from, to), false);
  }
  assert.deepEqual(graph, saved);
  const rest = mix.b;
  assert.equal(connectPose(graph, "machine", input(mix.id, "b")), true);
  assert.deepEqual([...unusedPoseNodes(graph)], [rest]);
  assert.ok(poseProblems(graph, source).has(rest));
  assert.equal(deletePoseNode(graph, rest), true);
  assert.equal(poseProblems(graph, source).size, 0);
  assert.equal(connectPose(graph, "", input(mix.id, "b")), true);
  assert.ok(poseProblems(graph, source).has(mix.id));
  const clip = addPoseSource(graph, source, input(mix.id, "b"), "clip");
  assert.equal(mix.b, clip.id);
  assert.equal(poseProblems(graph, source).size, 0);
});

test("a shared producer lights only contributing wires, including the masked or additive base", () => {
  const blend = { kind: "blend", a: "shared", b: "shared" };
  assert.equal(inputActive(blend, "b", 0), false);
  assert.equal(inputActive(blend, "a", 1), false);
  assert.equal(inputActive({ ...blend, mask: "Upper" }, "a", 1), true);
  assert.equal(inputActive({ ...blend, additive: true }, "a", 1), true);
  assert.equal(inputActive({ kind: "slot" }, "input", 0), true);
});

test("bypass keeps the machine and shared inputs, discarding only the private branch", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const original = graph.nodes.map(n => n.id);
  const mix = insertStage(graph, source, output, "clip");
  const branch = insertStage(graph, source, input(mix.id, "b"), "rest");
  assert.equal(bypassPoseNode(graph, mix.id, "b"), false);
  assert.equal(bypassPoseNode(graph, branch.id, "a"), true);
  assert.equal(find(graph, branch.b), undefined);
  const second = insertStage(graph, source, output, "rest");
  const unused = second.b;
  connectPose(graph, mix.b, input(second.id, "b"));
  deletePoseNode(graph, unused);
  assert.equal(bypassPoseNode(graph, mix.id, "a"), true);
  assert.equal(find(graph, second.id).a, "ik");
  assert.equal(find(graph, second.b).kind, "clip");
  assert.equal(bypassPoseNode(graph, second.id, "a"), true);
  assert.deepEqual(graph.nodes.map(n => n.id), original);
  assert.equal(poseProblems(graph, source).size, 0);
});

test("processors can be moved by bypass and reinsertion, respecting singleton and slot limits", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  assert.equal(deletePoseNode(graph, "machine"), false);
  assert.equal(deletePoseNode(graph, "output"), false);
  assert.equal(insertStage(graph, source, output, "slot"), undefined);
  assert.equal(insertStage(graph, source, output, "ik"), undefined);
  const first = graph.nodes[1].id;
  bypassPoseNode(graph, first, "input");
  const slot = insertStage(graph, source, output, "slot");
  assert.equal(slot.slot, "Body");
  assert.equal(slot.input, "ik");
  bypassPoseNode(graph, "ik", "input");
  const ik = insertStage(graph, source, input(slot.id), "ik");
  assert.equal(slot.input, ik.id);
  assert.equal(poseProblems(graph, source).size, 0);
  const full = { nodes: Array.from({ length: 127 }, (_, i) => ({ kind: "rest", id: "r" + i, position: [0, 0] })) };
  full.nodes[126] = { kind: "output", id: "output", position: [0, 0], input: "r0" };
  assert.equal(insertStage(full, source, output, "clip"), undefined);
  assert.equal(full.nodes.length, 127);
});

test("layout is deterministic without changing wires, and diagnostics expose invalid blend bindings and cycles", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const mix = insertStage(graph, source, output, "clip");
  Object.assign(mix, { parameter: "speed", additive: true, mask: "Upper" });
  const wires = graph.nodes.map(inputsOf);
  arrangePoseGraph(graph);
  const once = structuredClone(graph);
  arrangePoseGraph(graph);
  assert.deepEqual(once, graph);
  assert.deepEqual(graph.nodes.map(inputsOf), wires);
  assert.equal(new Set(graph.nodes.map(n => n.position.join())).size, graph.nodes.length);
  assert.equal(poseProblems(graph, source).size, 0);
  mix.parameter = "jump";
  assert.ok(poseProblems(graph, source).has(mix.id));
  mix.parameter = null;
  mix.mask = "missing";
  assert.ok(poseProblems(graph, source).has(mix.id));
  mix.mask = null;
  mix.a = mix.id;
  assert.ok(poseProblems(graph, source).has(mix.id));
  assert.doesNotThrow(() => arrangePoseGraph(graph));
});

test("the first graph edit can be undone back to implicit mode and redone with stable IDs and layout", t => {
  const source = fixture();
  openGraph(source, true);
  t.after(() => closeGraph(source.uid));
  const doc = () => useGraphDocuments.getState()[source.uid];
  const before = source.pose_graph;
  editGraph(source.uid, draft => insertStage(draft.pose_graph ??= defaultPoseGraph(draft), draft, output, "clip"));
  const edited = structuredClone(doc().source.pose_graph);
  assert.equal(doc().undo.length, 1);
  graphHistory(source.uid, "undo");
  assert.equal(doc().source.pose_graph, before);
  graphHistory(source.uid, "redo");
  assert.deepEqual(doc().source.pose_graph, edited);
});
