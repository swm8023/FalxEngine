import test from "node:test";
import assert from "node:assert/strict";
import { BODY, COLLIDER, MOTOR, fitCollider, physicsFields } from "./physicsScene.ts";
import { Screen } from "./viewportMath.ts";
import { componentToPropertyFields } from "./propertySchema.ts";
import {
  editPhysics, physicsGesture, physicsGuide, physicsHandles, physicsWire,
} from "./sceneTools/physicsGuide.ts";
import { drawPhysicsDebug, wireReader } from "./sceneTools/physicsDebug.ts";

const screen = new Screen(Float32Array.of(
  0.1,0,0,0, 0,0.1,0,0, 0,0,0.01,0, 0,0,0.5,1
), 1000, 1000);
const matrix = [0,2,0,0, -3,0,0,0, 0,0,-4,0, 1,2,3,1];
const bounds = { aabb_min: [-1,1,-2], aabb_max: [3,11,0] };
const box = { version: 1, shape: "box", size: [2,2,2], offset: [1,0,1], sensor: true, mask: 0x80000000 };
const close = (a, b) => assert.ok(Math.abs(a - b) < 1e-5, `${a} != ${b}`);

test("fit uses model-space dimensions and preserves unrelated physical properties", () => {
  const fit = shape => fitCollider({ ...box, shape }, bounds);
  assert.deepEqual(fit("box"), { ...box, size: [4,10,2], offset: [1,6,-1] });
  assert.equal(fit("sphere").radius, 5);
  assert.equal(fit("capsule").radius, 2);
  assert.equal(fit("capsule").half_height, 3);
  assert.equal(fit("cylinder").half_height, 5);
  assert.equal(fit("convex_hull"), undefined);
  assert.equal(fit("tri_mesh"), undefined);
  assert.equal(fitCollider(box), undefined);
  assert.equal(fitCollider(box, { aabb_min: [0,1,0], aabb_max: [1,0,1] }), undefined);
  assert.equal(fitCollider(box, { aabb_min: [0,0,0], aabb_max: [0,0,0] }), undefined);
  assert.deepEqual(fitCollider({}, { aabb_min: [0,0,0], aabb_max: [1,0,2] }).size, [1,0.0001,2]);
  assert.deepEqual(box.offset, [1,0,1]);
});

test("reflected widgets expose only effective dimensions and preserve enum wire values", () => {
  const type = { key: COLLIDER, fields: [
    ["shape","ColliderShape"], ["radius","f32"], ["half_height","f32"], ["size","[f32; 3]"],
    ["offset","[f32; 3]"], ["sensor","bool"], ["layer","u32"], ["mask","u32"], ["friction","f32"],
  ], hints: [{ field: "shape", choices: ["box","sphere","capsule","cylinder","convex_hull","tri_mesh"] }] };
  const fields = (shape, motor) => physicsFields(COLLIDER, { shape }, componentToPropertyFields(type, box), motor);
  const dimensions = shape => fields(shape).filter(f => ["size","radius","half_height"].includes(f.name));
  assert.equal(dimensions("box")[0].min, 0.0001);
  assert.equal(dimensions("box")[0].widget, "vector");
  assert.deepEqual(dimensions("sphere").map(f => f.name), ["radius"]);
  assert.deepEqual(dimensions("capsule").map(f => f.name), ["radius","half_height"]);
  assert.deepEqual(dimensions("tri_mesh"), []);
  assert.deepEqual(fields("box")[0].choices[2], { value: "capsule", label: "胶囊" });
  assert.deepEqual(fields("box", true).map(f => f.name), ["layer","mask","friction"]);
  const [kind] = physicsFields(BODY, {}, [{ name: "kind", value: "dynamic" }], true);
  assert.equal(kind.value, "kinematic");
  assert.equal(kind.readOnly, true);
});

test("rotated non-uniform and mirrored parents transform offset once and box size is a full length", () => {
  const g = physicsGuide(COLLIDER, box, matrix);
  assert.deepEqual(g.center, [1,4,-1]);
  assert.deepEqual(g.half, [2,3,4]);
  const corners = new Set(physicsWire(g).flat().map(p => p.join()));
  assert.equal(corners.size, 8);
  assert.ok(corners.has("4,6,3") && corners.has("-2,2,-5"));
  const handles = physicsHandles(screen, g);
  assert.equal(handles.length, 5, "view-aligned Z is hidden");
  const x = handles.find(h => h.field === "size" && h.axis === 0 && h.point[1] < 300);
  const edited = editPhysics(x, [0, -25]);
  close(edited.size[0], 2.5);
  assert.deepEqual(edited.offset, box.offset);
  assert.equal(edited.mask, box.mask);
  assert.equal(editPhysics(x, [0, 500]).size[0], 0.0001);
  const offset = handles.find(h => h.field === "offset");
  const moved = editPhysics(offset, [75, -50], 0.1);
  assert.deepEqual(moved.offset, [1.5,-0.5,1]);
  assert.deepEqual(moved.size, box.size);
  assert.deepEqual(box.size, [2,2,2]);
  assert.equal(physicsGuide(COLLIDER, box, Array(16).fill(0)), undefined);
});

test("sphere, cylinder, capsule and character match runtime radial and vertical scale rules", () => {
  const m = [2,0,0,0, 0,5,0,0, 0,0,-3,0, 0,0,0,1];
  const shape = name => physicsGuide(COLLIDER, { shape: name, radius: 1, half_height: 0.5 }, m);
  const sphere = shape("sphere");
  assert.equal(sphere.radius, 5);
  assert.equal(physicsWire(sphere).length, 3);
  const r = physicsHandles(screen, sphere).find(h => h.field === "radius" && h.point[0] > 500);
  close(editPhysics(r, [25, 0]).radius, 1.1);
  const yTop = guide => Math.max(...physicsWire(guide).flat().map(p => p[1]));
  const capsule = shape("capsule");
  assert.equal(capsule.radius, 3);
  close(yTop(capsule), 5.5);
  close(yTop(shape("cylinder")), 2.5);
  const cap = physicsHandles(screen, capsule).find(h => h.field === "half_height" && h.point[1] < 500);
  close(editPhysics(cap, [0, -50]).half_height, 0.7);
  const motor = physicsGuide(MOTOR, { radius: 1, half_height: 0.5, gravity: 9.81 }, m);
  const handles = physicsHandles(screen, motor);
  assert.ok(handles.every(h => h.field !== "offset"));
  const bottom = handles.find(h => h.field === "half_height" && h.point[1] > 500);
  assert.deepEqual(editPhysics(bottom, [0,-200]), { radius: 1, half_height: 0, gravity: 9.81 });
});

test("mesh and hull guides use offset local bounds and never invent a missing mesh", () => {
  for (const shape of ["convex_hull", "tri_mesh"]) {
    const component = { shape, offset: [0.5,0,0] };
    const g = physicsGuide(COLLIDER, component, matrix, bounds);
    assert.deepEqual(g.center, [-17,5,7]);
    assert.deepEqual(g.half, [4,15,4]);
    assert.deepEqual(physicsHandles(screen, g).map(h => h.field), ["offset"]);
    assert.deepEqual(physicsWire(physicsGuide(COLLIDER, component, matrix)), []);
  }
});

test("cooked collision edges supersede model bounds and are reused across mirrored instances", () => {
  const reads = [];
  const edges = [[[0,0,0],[1,0,0]], [[1,0,0],[0,1,0]]];
  const maps = { command(op, fields) { reads.push([op, fields]); return edges; } };
  const first = wireReader(maps)("10", "hull-v1");
  const second = wireReader(maps)("11", "hull-v1");
  assert.equal(first, second);
  assert.deepEqual(reads, [["physics_mesh", { entity: "10", wire: "hull-v1" }]]);
  const g = physicsGuide(COLLIDER, { ...box, shape: "convex_hull" }, matrix, bounds, first);
  assert.deepEqual(physicsWire(g), [[[1,4,-1],[1,6,-1]], [[1,6,-1],[-2,4,-1]]]);
  wireReader(maps)("10", "hull-v2");
  assert.equal(reads.length, 2);
});

test("previews always start at the original offset, cancel restores it, release creates one undo entry", () => {
  const g = physicsGuide(COLLIDER, box, matrix);
  const handle = physicsHandles(screen, g).find(h => h.field === "offset");
  let value = box, original;
  const history = [];
  const bridge = {
    changeComponent(id, key, next, options) {
      assert.equal(id, 8);
      assert.equal(key, COLLIDER);
      original ??= value;
      if (options.cancelPreview) {
        value = original;
        original = undefined;
        return;
      }
      value = next;
      if (options.commit) {
        history.push(original);
        original = undefined;
      }
    },
  };
  const begin = () => physicsGesture(bridge, 8, handle);
  let gesture = begin();
  gesture.preview([3, 0], 0.1);
  gesture.preview([60, 0], 0.1);
  assert.deepEqual(value.offset, [1, -0.4, 1]);
  gesture.finish(false);
  gesture.finish(true);
  assert.equal(value, box);
  assert.deepEqual(history, []);
  gesture = begin();
  gesture.preview([60, 0], 0.1);
  gesture.preview([0, 0], 0.1);
  gesture.finish(true);
  assert.equal(value, box);
  assert.deepEqual(history, []);
  gesture = begin();
  gesture.preview([30, 0], 0.1);
  gesture.preview([60, 0], 0.1);
  gesture.finish(true);
  gesture.finish(true);
  assert.deepEqual(value.offset, [1, -0.4, 1]);
  assert.deepEqual(history, [box]);
  value = history.pop();
  assert.deepEqual(value, box);
});

test("failed commits cancel the pending session gesture", () => {
  const g = physicsGuide(COLLIDER, box, matrix);
  const writes = [];
  const gesture = physicsGesture({ changeComponent(_id, _key, _data, options) {
    writes.push(options);
    if (options.commit) throw Error("commit failed");
  } }, 2, physicsHandles(screen, g)[0]);
  gesture.preview([50, 0], 0);
  assert.throws(() => gesture.finish(true), /commit failed/);
  assert.deepEqual(writes, [{ commit: false }, { commit: true }, { cancelPreview: true }]);
});

test("global debug is passive, excludes the selected wire and draws sensor dashes plus live contact normals", () => {
  let lines = 0, contacts = 0, dashed = 0;
  const ctx = {
    save() {}, restore() {}, beginPath() {}, moveTo() {}, stroke() {}, fill() {},
    lineTo() { lines++; }, arc() { contacts++; }, setLineDash(d) { if (d.length) dashed++; },
    strokeText() {}, fillText() {},
  };
  const row = { matrix, kind: "static", value: box, motor: false };
  drawPhysicsDebug(ctx, 1000, 1000, {
    vp: screen.vp, rows: [{ ...row, entity: "10" }, { ...row, entity: "20" }], total: 2,
    stats: { contacts: 1 }, contacts: [[[0,0,0],[1,0,0]]],
  }, "10");
  assert.equal(dashed, 1);
  assert.equal(contacts, 1);
  assert.ok(lines > 1);
});
