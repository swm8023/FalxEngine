import assert from "node:assert/strict";
import { test } from "node:test";
import { join, relative } from "node:path";
import { physicsDemo, projectDir } from "./physics-demo.mjs";
import { ball, block } from "./physics-geometry.mjs";
import { cross, dot, plus, unit } from "../editor/ui/src/core/viewportMath.ts";

test("acceptance project is deterministic, self-contained and uses Falx ECS v2 and physical components", () => {
  const { files, entities, models } = physicsDemo();
  assert.deepEqual(physicsDemo().files, files);
  assert.equal(relative(process.cwd(), projectDir), join("build", "verification", "physics-demo", "project"));
  const scene = files["assets/scenes/impact.scene.toml"];
  assert.match(scene, /^format = "falx.ecs"\nversion = 2\nkind = "scene"/);
  assert.equal((scene.match(/^\[\[entities\]\]/gm) ?? []).length, entities.length);
  assert.match(scene, new RegExp("next_id = " + (entities.length + 1)));
  assert.equal(scene.match(/^uid = (.*)$/m)[1], files["project.toml"].match(/^entry_scene = (.*)$/m)[1]);
  assert.doesNotMatch(scene, /examples|falx\.behaviors|falx\.animator/);
  const materials = Object.entries(files).filter(([path]) => path.endsWith(".material.toml"))
    .map(([, text]) => text.match(/^uid = "([^"]+)"/m)[1]);
  for (const id of models) {
    const text = files[`assets/meshes/${id}.mesh.toml`];
    assert.ok(text.includes(`geometry = "${id}"`));
    for (const [, material] of text.matchAll(/default_material = "([^"]+)"/g)) assert.ok(materials.includes(material));
    const path = Object.keys(files).find(k => k.endsWith(".glb.meta") && files[k].includes(id));
    const glb = files[path.slice(0, -5)];
    assert.equal(glb.readUInt32LE(0), 0x46546c67);
    assert.equal(glb.readUInt32LE(8), glb.length);
    const headerSize = glb.readUInt32LE(12);
    const doc = JSON.parse(glb.toString("utf8", 20, 20 + headerSize));
    assert.equal(doc.buffers[0].byteLength + headerSize + 28, glb.length);
    for (const p of doc.meshes[0].primitives) assert.ok(text.includes(`id = "${p.extras.falx_slot}"`));
  }
  for (const { components } of entities) {
    const mesh = components["falx.mesh_renderer"];
    if (!mesh) continue;
    assert.ok(models.includes(mesh.mesh));
    for (const { material } of mesh.material_overrides) assert.ok(materials.includes(material));
  }
});

test("procedural geometry uses finite, outward-facing triangles and no pole degeneracies", () => {
  for (const part of [...block([1,1,1], 0), ...block([4.85,0.2,1.86], 0.024), ...ball(0.52)]) {
    const { indices, positions, normals, uv } = part;
    assert.equal(positions.length, normals.length);
    assert.equal(uv.length / 2, positions.length / 3);
    const point = index => positions.slice(index * 3, index * 3 + 3);
    for (let i = 0; i < indices.length; i += 3) {
      const [a,b,c] = indices.slice(i, i + 3).map(point);
      const face = cross(plus(b, a, -1), plus(c, a, -1));
      const n = normals.slice(indices[i] * 3, indices[i] * 3 + 3);
      assert.ok(Math.abs(Math.hypot(...n) - 1) < 1e-5);
      assert.ok(dot(face, n) > 1e-9, "degenerate or reversed " + part.slot);
    }
  }
});

test("the ball starts above a descending solid ramp, crosses a sensor and hits a dynamic pyramid", () => {
  const rows = physicsDemo().entities.map(e => e.components);
  const get = name => rows.find(e => e["falx.name"].value === name);
  const pos = e => e["falx.transform"].translation;
  const ball = get("Roller"), ramp = get("Ramp"), gate = get("Trigger"), floor = get("Deck");
  const bricks = rows.filter(e => e["falx.rigid_body"]?.kind === "dynamic" && e["falx.collider"].shape === "box");
  assert.equal(bricks.length, 6);
  assert.equal(rows.filter(e => e["falx.collider"]).length, 11);
  assert.equal(ball["falx.rigid_body"].kind, "dynamic");
  assert.equal(gate["falx.collider"].sensor, true);
  const sensor = gate["falx.collider"];
  const clearance = pos(gate)[1] + sensor.offset[1] - sensor.size[1] / 2 -
    (pos(floor)[1] + floor["falx.collider"].size[1] / 2);
  assert.ok(clearance > 0 && clearance < ball["falx.collider"].radius);
  const slope = ramp["falx.transform"].rotation[2];
  assert.ok(slope < 0);
  const uphill = [-Math.cos(slope), -Math.sin(slope), 0];
  const normal = [-Math.sin(slope), Math.cos(slope), 0];
  const [length, thickness] = ramp["falx.collider"].size;
  const start = plus(pos(ball), pos(ramp), -1);
  assert.ok(dot(start, uphill) > 1 && dot(start, uphill) < length / 2);
  assert.ok(dot(start, normal) > thickness / 2 + ball["falx.collider"].radius);
  const exit = plus(plus(pos(ramp), uphill, -length / 2), normal, thickness / 2);
  assert.ok(Math.abs(exit[1] - (pos(floor)[1] + floor["falx.collider"].size[1] / 2)) < 0.02);
  assert.ok(exit[0] < pos(gate)[0] && pos(gate)[0] < pos(bricks[0])[0]);
  const { eye, look_at, fov_y } = get("Overview")["falx.camera"];
  const forward = unit(plus(look_at, eye, -1)), right = unit(cross(forward, [0,1,0]));
  const up = cross(right, forward);
  for (const p of [pos(ball), ...bricks.map(pos), [5.4,-0.4,2.4], [-5.4,0,2.4], [5.4,0,-2.4]]) {
    const d = plus(p, eye, -1), span = dot(d, forward) * Math.tan(fov_y / 2);
    assert.ok(Math.abs(dot(d, up)) < span * 0.9);
    assert.ok(Math.abs(dot(d, right)) < span * 1.3);
  }
});
