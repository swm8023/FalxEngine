import assert from "node:assert/strict";
import test from "node:test";
import { VOLUME_ENTITY_MIME, volumeAddress, volumeJSON } from "./volume.ts";
import { WorldHierarchy } from "./worldHierarchy.ts";
import {
  startEntityDrag, droppedReference, referencePath, sampleLabel, changeMapping,
  allowedOperations, bindingSamples, volumeGesture, volumeComponent,
} from "./volumeScene.ts";
import { Screen } from "./viewportMath.ts";
import { volumeWire, volumeHandles, resizeVolume } from "./sceneTools/volumeGuide.ts";
import { readVolumeOverlay } from "./sceneTools/volumeOverlay.ts";

const root = "d916320b-d947-4444-8540-0830a9e82634";
const camera = volumeAddress(root, 1);
const hard = "application/x-falx-entity";
function drag(row) {
  const values = new Map();
  const transfer = { setData: (type, data) => values.set(type, data), getData: type => values.get(type) ?? "" };
  startEntityDrag(transfer, root, row);
  return transfer;
}

test("document and streamed hierarchy keep the hard ID only for editable root rows", () => {
  for (const row of [2, { key: "2", live: { path: [2], entity: "129" } }]) {
    const transfer = drag(row);
    assert.equal(transfer.getData(hard), "2");
    assert.deepEqual(droppedReference(camera, transfer), { kind: "local", source_id: 2 });
  }
  const cold = drag({ key: "2", cell: "forest" });
  assert.equal(cold.getData(hard), "");
  assert.deepEqual(droppedReference(camera, cold), { kind: "local", source_id: 2 });
  assert.equal(drag({ key: "@77", live: { path: null, entity: "77" } }).getData(VOLUME_ENTITY_MIME), "");
  assert.throws(() => droppedReference(volumeAddress("other", 3), cold), /地图/);
});

test("repeated Player placements survive streaming out and a new handle on remount", () => {
  const tree = new WorldHierarchy();
  tree.subscribe(1);
  const update = (sequence, rows, removed = []) => tree.apply({
    cursor: { world: 1, instance: 4, sequence, version: "v1" }, snapshot: sequence === 1, removed,
    rows: rows.map(([id, entity]) => ({ entity, path: [id, 2], name: "Player", order: 0, parent: null })),
  });
  update(1, [[11, "77"], [12, "81"]]);
  const address = () => droppedReference(camera, drag(tree.get("12/2")));
  const anchor = address();
  assert.deepEqual(anchor, { kind: "instance_path", root, path: [12, 2] });
  assert.notDeepEqual(anchor, droppedReference(camera, drag({ key: "11/2" })));
  assert.equal(drag(tree.get("12/2")).getData(hard), "");
  update(2, [], ["81"]);
  assert.equal(tree.get(referencePath(camera, anchor).join("/")), undefined);
  assert.match(sampleLabel({ position: [1, 2, 3], path: [1], fallback: "AnchorUnavailable" }), /回退 Self/);
  assert.match(sampleLabel({ position: null, fallback: "MissingPosition" }), /回退 World/);
  update(3, [[12, "991"]]);
  assert.deepEqual(address(), anchor);
  assert.match(sampleLabel({ position: [4, 0, -5], path: [12, 2], fallback: null }), /12\/2.*4, 0, -5/);
});

test("a central sampling override can point to its owner even though Self means the target", () => {
  const target = { kind: "instance_path", root, path: [3, 7] };
  assert.deepEqual(droppedReference(camera, drag(1)), { kind: "self" });
  assert.deepEqual(droppedReference(camera, drag(1), target), { kind: "local", source_id: 1 });
  assert.deepEqual(referencePath(camera, { kind: "self" }, target), [3, 7]);
  assert.deepEqual(referencePath(volumeAddress(root, { key: "3/7" }), { kind: "local", source_id: 6 }), [3, 6]);
});

const intensity = { component: "falx.light", field: "intensity" };
const color = { component: "falx.light", field: "color" };
const rotation = { component: "falx.transform", field: "rotation" };
const multiply = { source: "intensity_scale", operation: "multiply", weight: 1 };

test("both entry points retain accepted keys, disabled fields and a single explicit replacement across reopen", () => {
  for (const target of [{ kind: "self" }, { kind: "instance_path", root, path: [11, 5] }]) {
    const initial = { group: "Light", target };
    let d = changeMapping(initial, intensity, "accept");
    d = changeMapping(d, color, "accept");
    d = changeMapping(d, color, "disable");
    d = changeMapping(d, rotation, { source: "rotation", operation: "lerp", weight: 0 });
    d = changeMapping(d, intensity, { source: "intensity", operation: "add" });
    d = changeMapping(d, intensity, multiply);
    d = JSON.parse(volumeJSON(d));
    assert.deepEqual(d.accepted, [intensity, color]);
    assert.deepEqual(d.rules, [
      { target: rotation, source: "rotation", operation: "lerp", weight: 0 },
      { target: intensity, ...multiply },
    ]);
    assert.deepEqual(d.disabled, [color]);
    assert.deepEqual(changeMapping(d, color, "enable").disabled, []);
    assert.deepEqual(changeMapping(d, intensity, "automatic").rules.map(r => r.target), [rotation]);
    assert.deepEqual(changeMapping(d, intensity, "clear").accepted, [color]);
    assert.deepEqual(d.target, target);
    assert.deepEqual(initial, { group: "Light", target });
  }
});

test("mapping choices respect kind, semantics, units and both operation lists", () => {
  const scalar = { key: "intensity_scale", default: { float: 1 }, semantic: "scale", operations: ["multiply"] };
  const meta = { key: "intensity", kind: "float", unit: "", semantic: "intensity", operations: ["override", "multiply"] };
  assert.deepEqual(allowedOperations(scalar, meta), ["multiply"]);
  assert.deepEqual(allowedOperations(scalar, { ...meta, kind: "color", semantic: "linear_rgb" }), []);
  assert.deepEqual(allowedOperations({ ...scalar, unit: "m" }, meta), []);
  assert.deepEqual(allowedOperations({ ...scalar, operations: ["override"] }, meta), []);
  assert.deepEqual(allowedOperations({ ...scalar, semantic: "intensity", operations: ["override", "lerp"] }, meta), ["override"]);
});

test("mixed pose and Light rules display each published point, not another owner's or the post-pose default", () => {
  const owners = [{ path: [1], index: 0 }, { path: [2], index: 1 }];
  const before = { position: [1, 0, 0] }, after = { position: [0, 1, 0] };
  const trace = {
    declarations: [{ index: 0, point: after }, { index: 1, point: null }],
    bindings: [
      { ...rotation, point: before, owners }, { ...color, point: after, owners },
      { ...intensity, point: before, owners: [{ path: [2], index: 0 }] },
    ],
  };
  const owned = bindingSamples(trace, [1]);
  assert.deepEqual(owned.get(0).map(b => b.point), [before, after]);
  assert.equal(owned.has(1), false);
});

test("overlay follows published field positions and only asks for locally contributing shapes once", () => {
  const eye = { position: [1, 0, 0], mask: 1, path: [1], entity: "99", fallback: null };
  const before = { ...eye, position: [-3, 0, 0], path: [3], entity: "33" };
  const after = { ...before, position: [3, 0, 0] };
  const owners = [{ path: [1], index: 0, entity: "99", group: "Light" }];
  const candidates = [
    { local: true, path: [12, 1], entity: "13" },
    { local: false, path: [5], entity: "15" },
    { local: true, path: [1], entity: "99" },
  ];
  const api = {
    geometry: paths => paths.map(path => path.length === 1
      ? { path, active: true, entity: "99", point: eye }
      : { path, active: true, entity: "13", shape: sphere, volume: base }),
    trace: () => ({
      declarations: [{ index: 0, point: eye }],
      bindings: [{ ...rotation, owners, point: before, candidates }, { ...color, owners, point: after, candidates }],
    }),
  };
  const overlay = readVolumeOverlay(api, [1], { "falx.volume_binding": {} });
  assert.deepEqual(overlay.samples, [before, after]);
  assert.deepEqual(overlay.others.map(o => o.path), [[12, 1]]);
  assert.equal(readVolumeOverlay(api, [1], { "falx.transform": {} }), undefined);
  const missing = readVolumeOverlay({ geometry: () => [{ path: [1], error: "missing Volume world pose" }] },
    [1], { "falx.volume": {} });
  assert.match(missing.error, /world pose/);
  assert.deepEqual(missing.samples, []);
});

test("a light with a binding Anchor draws the actual field sample, without a phantom Self marker", () => {
  const self = { position: [1, 0, 0], mask: 1, path: [1], entity: "99", fallback: null };
  const anchor = { ...self, position: [-3, 0, 0], path: [3], entity: "33" };
  const api = {
    geometry: () => [{ path: [1], active: true, entity: "99", point: self }],
    trace: () => ({
      declarations: [], candidates: [],
      bindings: [{ ...intensity, entity: "99", owners: [{ path: [5], index: 0 }], point: anchor, candidates: [] }],
    }),
  };
  const overlay = readVolumeOverlay(api, [1], { "falx.light": { kind: "point" } });
  assert.deepEqual(overlay.samples, [anchor]);
});

const box = { kind: "box", center: [1, 2, 3], axes: [[0, 1, 0], [-1, 0, 0], [0, 0, -1]], half_extents: [2, 6, 1] };
const sphere = { kind: "sphere", center: [0, 0, 0], radius: 8 };
const base = { enabled: true, layer_mask: 3, weight: .6, priority: -3, blend_distance: 2, falloff: "linear" };
const local = { kind: "box", half_extents: [1, 2, 1], radius: 2, version: 1 };
const view = new Screen(new Float32Array([.05,0,0,0, 0,.05,0,0, 0,0,.01,0, 0,0,.5,1]), 600, 600);
test("wire vertices follow exact world distance, including rounded corners, reflections and sphere scale", () => {
  for (const width of [0, 2]) {
    const points = volumeWire(box, width).flat();
    assert.ok(points.length >= 24);
    for (const [x, y, z] of points) {
      const exterior = [Math.abs(y-2)-2, Math.abs(x-1)-6, Math.abs(z-3)-1].map(n => Math.max(0, n));
      assert.ok(Math.abs(Math.hypot(...exterior) - width) < 1e-6);
    }
    if (width) assert.ok(points.some(([x,y]) => x > 7 && y > 4));
    const circle = volumeWire(sphere, width).flat();
    assert.ok(circle.length >= 96);
    for (const p of circle) assert.ok(Math.abs(Math.hypot(...p) - 8 - width) < 1e-6);
  }
  assert.deepEqual(volumeWire({kind:"global"}, 2), []);
});

test("handle deltas convert world distances to authored extents and radius, never scale the blend distance", () => {
  const geometry = { path: [7], shape: box, volume: base };
  const handles = volumeHandles(view, geometry);
  const y = handles.find(h => h.field === "half_extents" && h.axis === 1);
  assert.deepEqual(resizeVolume(geometry, local, y, 3), {
    path: [7], components: { "falx.volume_shape": { ...local, half_extents: [1, 3, 1] } },
  });
  const ball = { ...geometry, shape: sphere };
  const controls = volumeHandles(view, ball);
  const radius = controls.find(h => h.field === "radius");
  const blend = controls.find(h => h.field === "blend_distance");
  assert.equal(resizeVolume(ball, { ...local, kind: "sphere" }, radius, 4).components["falx.volume_shape"].radius, 3);
  assert.deepEqual(resizeVolume(ball, local, blend, -7).components["falx.volume"], { ...base, blend_distance: 0 });
  assert.equal(resizeVolume(ball, local, blend, 3).components["falx.volume"].blend_distance, 5);
  assert.deepEqual(volumeHandles(view, { path: [7], error: "shear" }), []);
});

test("multiple immediate previews produce one final scene edit, cancellation and duplicate pointer events never commit", async () => {
  const history = [];
  let preview;
  const scene = async (edit, options) => {
    if (options?.cancelPreview) preview = undefined;
    else if (options?.commit === false) preview = edit;
    else { history.push(edit); preview = undefined; }
  };
  const move = (gesture, width) => gesture.preview({ path: [7], components: { "falx.volume": { ...base, blend_distance: width } } });
  const gesture = volumeGesture({ scene });
  await move(gesture, 3);
  await move(gesture, 4);
  assert.equal(preview.components["falx.volume"].blend_distance, 4);
  assert.equal(history.length, 0);
  await gesture.finish(true);
  await gesture.finish(false);
  await gesture.finish(true);
  const cancelled = volumeGesture({ scene });
  await move(cancelled, 9);
  await cancelled.finish(false);
  await cancelled.finish(true);
  assert.equal(preview, undefined);
  assert.deepEqual(history, [{ path: [7], components: { "falx.volume": { ...base, blend_distance: 4 } } }]);
});

test("sparse scene values expand runtime defaults without losing explicit zero or false", () => {
  assert.deepEqual(volumeComponent("falx.volume", { enabled: false, weight: 0, layer_mask: 0 }),
    { enabled: false, priority: 0, layer_mask: 0, weight: 0, blend_distance: 0, falloff: "smoothstep" });
  assert.deepEqual(volumeComponent("falx.volume_shape", {}), { kind: "global", half_extents: [1, 1, 1], radius: 1 });
  assert.deepEqual(volumeComponent("falx.volume_binding", {}), { declarations: [] });
});
