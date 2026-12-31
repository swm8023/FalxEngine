import test from "node:test";
import assert from "node:assert/strict";
import { courier } from "./character-animation/courier.mjs";
import { newGraph, appendClip, rename } from "../editor/ui/src/core/animationGraph.ts";
import { copyPoseNodes, createV2PoseNode, pastePoseNodes } from "../editor/ui/src/core/animationGraphV2.ts";
import { openGraph, closeGraph, editGraph, graphHistory, useGraphDocuments } from "../editor/ui/src/core/animationDocuments.ts";
import {
  addPoseSource, arrangePoseGraph, bypassPoseNode, connectPose, defaultPoseGraph, deletePoseNode,
  inputActive, inputsOf, insertStage, motionBones, poseProblems, unusedPoseNodes,
} from "../editor/ui/src/core/poseGraph.ts";

const input = (node, port = "input") => ({ node, port });
const find = (graph, id) => graph.nodes.find(n => n.id === id);
const output = input("output");
const bones = courier().nodes.map(n => n.name);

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

test("P2 processors are singletons with one editable input and support bypass, delete and repair", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const stages = ["inertial", "gait", "ground"];
  let from = "ik";
  for (const kind of stages) {
    const node = insertStage(graph, source, output, kind, bones);
    assert.equal(node.kind, kind);
    assert.deepEqual(inputsOf(node), [{ port: "input", from }]);
    assert.equal(find(graph, "output").input, node.id);
    assert.equal(poseProblems(graph, source, bones).size, 0);
    const before = structuredClone(graph);
    assert.equal(insertStage(graph, source, output, kind, bones), undefined);
    assert.deepEqual(graph, before);
    from = node.id;
  }
  for (const kind of stages) {
    assert.equal(bypassPoseNode(graph, kind, "input"), true);
    assert.equal(poseProblems(graph, source, bones).size, 0);
    const previous = find(graph, "output").input;
    const node = insertStage(graph, source, output, kind, bones);
    assert.equal(deletePoseNode(graph, node.id), true);
    assert.ok(poseProblems(graph, source, bones).has("output"));
    assert.equal(connectPose(graph, previous, output), true);
  }
  assert.equal(find(graph, "output").input, "ik");
});

test("P2 binds the generated courier and copies custom leg settings without shared mutable vectors", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const gait = insertStage(graph, source, output, "gait", bones);
  assert.deepEqual([gait.pelvis, gait.spine, gait.stride, gait.yaw], ["Hips", "Spine", 1, 0]);
  assert.deepEqual(gait.legs.map(l => [l.thigh, l.shin, l.ankle]), [
    ["LeftThigh", "LeftKnee", "LeftFoot"], ["RightThigh", "RightKnee", "RightFoot"],
  ]);
  assert.ok(gait.legs[0].pole[0] > 0 && gait.legs[1].pole[0] < 0);
  assert.equal(gait.legs[0].sole_height, 0.11);
  gait.legs[1].pole[2] = 1.5;
  const ground = insertStage(graph, source, output, "ground", bones);
  assert.deepEqual(ground.legs, gait.legs);
  ground.legs[1].pole[2] = 0;
  assert.equal(gait.legs[1].pole[2], 1.5);
  const oneLeg = bones.filter(b => !b.startsWith("Left")).map(b => "Root/" + b);
  const single = insertStage(defaultPoseGraph(source), source, output, "ground", oneLeg);
  assert.equal(single.legs.length, 1);
  assert.equal(single.legs[0].ankle, "Root/RightFoot");
  const draft = defaultPoseGraph(source);
  const missing = insertStage(draft, source, output, "gait", ["Unrelated"]);
  assert.equal(missing.legs[0].ankle, "");
  assert.ok(poseProblems(draft, source).has(missing.id));
});

test("P2 joint lookup derives the courier chain, rejects inverted limbs and resolves duplicate names by path", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const { nodes } = courier();
  const joints = nodes.map(({ name }) => ({ name, parent: null }));
  nodes.forEach((node, id) => node.children?.forEach(child => { joints[child].parent = id; }));
  const rig = motionBones(bones, joints);
  assert.deepEqual(rig.fromFoot("LeftFoot"), { thigh: "LeftThigh", shin: "LeftKnee" });
  const gait = insertStage(graph, source, output, "gait", rig.names);
  assert.equal(poseProblems(graph, source, rig).size, 0);
  const first = gait.legs[0];
  [first.thigh, first.shin] = [first.shin, first.thigh];
  assert.match(poseProblems(graph, source, rig).get(gait.id), /层级/);
  const paths = motionBones([], [
    { name: "Foot", parent: 2 }, { name: "Foot", parent: 3 },
    { name: "Left", parent: null }, { name: "Right", parent: null },
  ]);
  assert.equal(paths.resolve("Foot"), -1);
  assert.equal(paths.resolve("Right/Foot"), 1);
  assert.deepEqual(paths.names.slice(0, 2), ["Left/Foot", "Right/Foot"]);
});

test("P2 validation accepts boundary values and only floating point gait parameters", () => {
  const source = fixture(), graph = defaultPoseGraph(source);
  const inertial = insertStage(graph, source, output, "inertial", bones);
  const gait = insertStage(graph, source, output, "gait", bones);
  const ground = insertStage(graph, source, output, "ground", bones);
  const check = (node, key, good, bad) => {
    const original = node[key];
    for (const value of good) {
      node[key] = value;
      assert.equal(poseProblems(graph, source, bones).size, 0, key + " " + value);
    }
    for (const value of bad) {
      node[key] = value;
      assert.ok(poseProblems(graph, source, bones).has(node.id), key + " " + value);
    }
    node[key] = original;
  };
  check(inertial, "duration", [0.01, Math.fround(0.01), 1], [0, 1.01, Infinity]);
  check(gait, "stride", [0.25, 2], [0.24, 2.01, NaN]);
  check(gait, "yaw", [-Math.PI, Math.PI, Math.fround(Math.PI)], [-3.15, 3.15, NaN]);
  for (const key of ["stride_parameter", "yaw_parameter"])
    check(gait, key, [null, undefined, "speed"], ["jump", "missing", ""]);
  check(ground, "plant", [0], [-1, ground.release, NaN]);
  check(ground, "release", [ground.max_distance], [ground.plant, ground.plant + 1e-12, ground.max_distance + 1, Infinity]);
  check(ground, "max_distance", [1], [ground.release / 2, NaN]);
  check(ground, "max_pelvis", [0, ground.max_distance], [-1, ground.max_distance + 1, NaN]);
  check(gait, "spine", ["Spine"], ["Hips", "Missing", " "]);
  const [left, right] = ground.legs;
  check(ground, "legs", [[right]], [[], [left, right, left], [left, left], [{ ...left, shin: left.ankle }],
    [{ ...left, thigh: "Hips" }], [{ ...left, ankle: "" }], [{ ...left, pole: [0, NaN, 1] }],
    [{ ...left, sole_height: -0.1 }], [{ ...left, sole_height: Infinity }]]);
  graph.nodes.push({ ...ground, id: "duplicate" });
  assert.ok(poseProblems(graph, source, bones).has("duplicate"));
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

test("V2 pose nodes validate multi-machine, blend_list, cached_pose, copy/paste, and V2 rename cascade", () => {
  const source = fixture();
  source.parameters.push({ name: "stance", default: { int: 0 } });
  source.machines = [{ name: "Upper", initial: "Aim", states: [{ name: "Aim", pose: { kind: "clip", clip: "Idle" } }], groups: [], transitions: [] }];
  source.curve_bindings = [{ curve: "glow", target: { kind: "parameter", name: "speed" }, scale: 1, bias: 0 }];
  source.transitions.push({
    from: "Idle", to: "Idle", duration: 0.1, exit_phase: null, conditions: [],
    expr: { kind: "compare", lhs: { kind: "param", name: "speed" }, op: "gt", rhs: { kind: "const", value: { float: 0.5 } } },
    curve: "hermite",
  });
  const graph = {
    nodes: [
      createV2PoseNode("machine", "m_main", [0, 0]),
      createV2PoseNode("machine", "m_upper", [0, 180], { machine: "Upper" }),
      createV2PoseNode("cached_pose", "cache_base", [200, 0], { input: "m_main", cacheName: "Base" }),
      createV2PoseNode("use_cached_pose", "use_base", [400, 0], { cacheName: "Base" }),
      createV2PoseNode("blend_list", "blist", [600, 0], { index: "stance", inputs: ["use_base", "m_upper"] }),
      createV2PoseNode("output", "output", [800, 0], { input: "blist" }),
    ],
  };
  source.pose_graph = graph;
  assert.equal(poseProblems(graph, source).size, 0);

  // Copy captures selection; paste skips duplicate output and remaps internal wires & cached pose names
  const clip = copyPoseNodes(graph.nodes, ["cache_base", "use_base", "output"]);
  assert.equal(clip.nodes.length, 3);
  const pasted = pastePoseNodes(graph.nodes, clip, [40, 40]);
  assert.equal(pasted.pasted.length, 2);
  assert.notEqual(pasted.pasted[0].name, "Base");
  assert.equal(pasted.pasted[1].name, pasted.pasted[0].name);

  // Rename parameter cascades into V2 expr, curve_bindings, and blend_list
  rename(source, "parameters", 0, "velocity");
  rename(source, "parameters", 2, "weaponIdx");
  assert.equal(source.curve_bindings[0].target.name, "velocity");
  assert.equal(source.transitions[0].expr.lhs.name, "velocity");
  assert.equal(graph.nodes.find(n => n.id === "blist").index, "weaponIdx");
});
