// Run with node --test engine/tools/optics.test.mjs after building the editor.
// The source directory and geometry exist only in this test. No UE content.
import test from "node:test";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { startTestEditor } from "./test-cli.mjs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { chromium } from "playwright";

function chart() {
  // Put a narrow red stripe just to the right of centre on an emissive
  // green screen 4.5 m behind a symmetric 1.5 m focal length lens.
  const radius = 1.55, thickness = 0.06;
  const points = [], normals = [], uv = [], triangles = [];
  const rings = 24, count = 80;
  for (const sign of [1, -1]) {
    const first = points.length / 3;
    for (let i = 0; i <= rings; ++i) {
      const r = 0.26 * i / rings, h = Math.sqrt(radius * radius - r * r);
      for (let j = 0; j < (i ? count : 1); ++j) {
        const a = j * 2 * Math.PI / count, x = r * Math.cos(a), y = r * Math.sin(a);
        const b = points.length / 3, c = b - j + (j + 1) % count;
        points.push(x, y, sign * (h + thickness / 2 - radius));
        normals.push(x / radius, y / radius, sign * h / radius);
        uv.push(x + 0.5, y + 0.5);
        if (i === 1) triangles.push(first, b, c);
        if (i > 1) triangles.push(b - count, b, c, b - count, c, c - count);
      }
    }
  }
  const side = triangles.length / 2;
  for (let i = side; i < triangles.length; i += 3) [triangles[i], triangles[i+1]] = [triangles[i+1], triangles[i]];
  return glb([
    [points, normals, uv, triangles],
    quad(0.02, 0.17, 5, -4.5),
    quad(-9, 9, 5, -4.52),
  ], undefined, ["lens", "stripe", "screen"]);
}

function quad(x0, x1, h, z, material, y = 0) {
  return [[x0,y-h,z, x1,y-h,z, x1,y+h,z, x0,y+h,z], [0,0,1, 0,0,1, 0,0,1, 0,0,1],
    [0,0, 1,0, 1,1, 0,1], [0,1,2, 0,2,3], material];
}

function glb(parts, materials, names = ["main"]) {
  const primitives = [], accessors = [], bufferViews = [], chunks = [];
  const low = [Infinity, Infinity, Infinity], high = [-Infinity, -Infinity, -Infinity];
  assert.equal(parts.length, names.length);
  assert.equal(new Set(names).size, names.length);
  let byteLength = 0;
  const stream = (values, type) => {
    const n = type === "SCALAR" ? 1 : Number(type.at(-1));
    const view = type === "SCALAR" ? new Uint32Array(values) : new Float32Array(values);
    bufferViews.push({ buffer: 0, byteOffset: byteLength, byteLength: view.byteLength });
    byteLength += view.byteLength;
    chunks.push(Buffer.from(view.buffer));
    const index = accessors.length;
    accessors.push({ type, count: values.length / n, componentType: n === 1 ? 5125 : 5126, bufferView: index });
    return index;
  };
  for (const [i, [p, n, tex, idx, material]] of parts.entries()) {
    for (let j = 0; j < p.length; ++j) {
      const axis = j % 3, value = Math.fround(p[j]);
      low[axis] = Math.min(low[axis], value);
      high[axis] = Math.max(high[axis], value);
    }
    primitives.push({ attributes: {
      POSITION: stream(p, "VEC3"), NORMAL: stream(n, "VEC3"), TEXCOORD_0: stream(tex, "VEC2")
    }, indices: stream(idx, "SCALAR"), material, extras: { falx_slot: names[i] } });
  }
  const json = JSON.stringify({ asset: { version: "2.0" }, scene: 0, scenes: [{ nodes: [0] }],
    materials, extensionsUsed: materials && ["KHR_materials_transmission"],
    nodes: [{ mesh: 0 }], meshes: [{ primitives }], accessors, bufferViews, buffers: [{ byteLength }] });
  const header = Buffer.from(json.padEnd(Math.ceil(json.length/4)*4));
  const u32 = (...v) => Buffer.from(new Uint32Array(v).buffer);
  const data = Buffer.concat([u32(0x46546c67, 2, 28 + header.length + byteLength, header.length, 0x4e4f534a),
    header, u32(byteLength, 0x004e4942), ...chunks]);
  return { data, low, high, names, primitives };
}

function modelSource(uid, mesh, embedded) {
  const defaults = mesh.primitives.map(({ material }) =>
    material === undefined ? "69cc0ffa-e38b-5db4-86fd-a51067c1dcfa" : embedded[material].uid);
  const slots = mesh.names.map((id, i) =>
    `{ id = "${id}", display_name = "slot_${i}", default_material = "${defaults[i]}" }`);
  return `uid = "${uid}"
aabb_min = ${JSON.stringify(mesh.low)}
aabb_max = ${JSON.stringify(mesh.high)}
slots = [${slots.join(", ")}]
levels = [{geometry = "${uid}", ranges = ${JSON.stringify(mesh.names)}}]
lod = { metric = "distance", hysteresis_ratio = 0.1, preload_margin_ratio = 0.15, entry_lod = 0, thresholds = [] }
`;
}

function lensChart() {
  const glass = randomUUID(), red = randomUUID(), green = randomUUID();
  const swatch = (uid, rgb) => `schema_version = 2
uid = "${uid}"
shader = "${standardLit}"
[params]
base_color = { type = "vec4", value = [0,0,0,1] }
emissive_factor = { type = "vec4", value = [${rgb},1] }
`;
  return { mesh: chart(), slots: [glass, red, green], files: {
    "assets/materials/red.material.toml": swatch(red, [2,0,0]),
    "assets/materials/green.material.toml": swatch(green, [0,2,0]),
    "assets/materials/lens.material.toml": `schema_version = 2
uid = "${glass}"
shader = "${standardLit}"
[render_state]
blend = "blend"
depth_write = false
[keywords]
USE_TRANSMISSION = true
[params]
roughness = { type = "f32", value = 0.045 }
transmission = { type = "f32", value = 1.0 }
ior = { type = "f32", value = 1.52 }
optics_params = { type = "vec4", value = [0.06, 1.0, 1.55, 0.008] }
`,
  } };
}

// Each pane emits red and transmits a green/blue backing. A missing draw, a solid
// pane and a pane using fractional alpha instead of binary coverage look different.
const paneCenters = [-0.6, -0.3, 0, 0.3, 0.6];
const standardLit = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568";
function windowChart(layered = false) {
  const pane = (name, alphaMode, alpha) => ({
    // A two-sided pane also exercises a missing optional keyword combination
    // when only the compact startup library is available.
    name, alphaMode, alphaCutoff: 0.5, doubleSided: name === "opaque",
    pbrMetallicRoughness: { baseColorFactor: [1,1,1,alpha], metallicFactor: 0, roughnessFactor: 0.05 },
    emissiveFactor: [0.45,0,0],
    extensions: { KHR_materials_transmission: { transmissionFactor: 0.55 } },
  });
  const materials = [
    pane("opaque", "OPAQUE", 0),
    pane("mask", "MASK", 0.65),
    pane("hole", "MASK", 0.35),
    pane("blend", "BLEND", 0.25),
    ...[[0,1,0], [0,0,1]].map((emissiveFactor, i) => ({
      name: `target_${i}`, alphaMode: layered ? "BLEND" : "OPAQUE", emissiveFactor,
      pbrMetallicRoughness: { baseColorFactor: [0,0,0,layered ? 0.75 : 1], metallicFactor: 0 },
    })),
  ];
  const height = 2 * 1.2 * Math.tan(0.67 / 2);
  const parts = paneCenters.map((x, i) => quad((x - 0.12) * height, (x + 0.12) * height, 0.2, 0, i < 4 ? i : undefined));
  parts.push(quad(-3, 3, 1, -0.5, 4, 1), quad(-3, 3, 1, -0.5, 5, -1));
  if (layered) {
    // Only the black wall is in the snapshot. Both colored targets must survive
    // the later glass draw through normal back-to-front compositing.
    parts.push(quad(-3, 3, 2, -0.8, materials.length));
    materials.push({ name: "wall", pbrMetallicRoughness: { baseColorFactor: [0,0,0,1], metallicFactor: 0 } });
  }
  const slots = materials.map(() => randomUUID());
  const embedded = materials.map(({name}, i) => ({ name, uid: slots[i] }));
  const slotNames = materials.map(({name}) => name);
  slotNames.splice(4, 0, "standard_lit");
  const v2 = randomUUID();
  slots.splice(4, 0, v2);
  return { mesh: glb(parts, materials, slotNames), embedded, slots, files: {
    "assets/materials/pane.material.toml": `schema_version = 2
uid = "${v2}"
shader = "${standardLit}"
[keywords]
USE_TRANSMISSION = true
[params]
base_color = { type = "vec4", value = [1,1,1,0] }
roughness = { type = "f32", value = 0.05 }
transmission = { type = "f32", value = 0.55 }
emissive_factor = { type = "vec4", value = [0.45,0,0,1] }
`,
  } };
}

function fixture({ mesh, embedded = [], slots, files, mirror = false }) {
  const scene = randomUUID(), model = randomUUID();
  const pose = z => ({ eye: [0,0,z], look_at: [0,0,0], fov_y: 0.67, near: 0.03, far: 50 });
  const frames = [{ shot: "near", ...pose(1.2) }, { shot: "far", ...pose(3.5), cut: true }];
  const views = { scene, aspect: 2, fps: 24, frames, bookmarks: frames.map(p => ({ id:p.shot, label:p.shot, pose:p })) };
  const meta = (uid, materials = []) => `uid = "${uid}"
importer_version = 1
kind = "model"
[model]
scale = 1.0
generate_tangents = true
sub_assets = [${materials.map(({name, uid}, i) =>
    `{ kind = "Material", sub_name = "${name}", source_index = ${i}, uid = "${uid}" }`).join(",\n")}]
`;
  const instance = (id, name, meshId, slots, materials, transform = "") => {
    assert.equal(slots.length, materials.length);
    const overrides = slots.map((slot, i) => `{ slot = "${slot}", material = "${materials[i]}" }`);
    return `[[entities]]
id = ${id}
[entities.components]
"falx.name" = { version = 1, value = "${name}" }
"falx.hierarchy" = { version = 1, order = ${id - 1} }
"falx.transform" = { version = 1${transform} }
[entities.components."falx.mesh_renderer"]
version = 1
mesh = "${meshId}"
material_overrides = [${overrides.join(", ")}]
`;
  };
  const extra = {};
  let transform = "", receiver = "";
  if (mirror) {
    // The chart faces away from the camera behind its eye. Only the mirror can see it.
    // Its distance to the reflected eye is 2.5 times the original camera distance.
    transform = `, translation = [0,0,1.8], rotation = [0,${Math.PI},0], scale = [2.5,2.5,2.5]`;
    const plane = randomUUID(), metal = randomUUID();
    const reflector = glb([quad(-3, 3, 2, 0)]);
    extra["assets/models/mirror.glb"] = reflector.data;
    extra[`assets/meshes/${plane}.mesh.toml`] = modelSource(plane, reflector, []);
    extra["assets/models/mirror.glb.meta"] = meta(plane);
    extra["assets/materials/mirror.material.toml"] = `schema_version = 2
uid = "${metal}"
shader = "${standardLit}"
[params]
metallic = { type = "f32", value = 1.0 }
roughness = { type = "f32", value = 0.04 }
`;
    receiver = instance(3, "Mirror", plane, reflector.names, [metal]) + '[entities.components."falx.planar_reflection"]\nversion = 1\nplane = [0,0,1,0]\n';
  }
  return {
    ...files,
    ...extra,
    "project.toml": `name = "Lens"\nengine_version = "0.2"\nentry_scene = "${scene}"\n`,
    "settings/views.json": JSON.stringify(views),
    "settings/render.toml": "shadow_map_size = 512\nmax_lights = 8\ndefault_exposure = 1.0\n[post_process]\ntaa = true\n",
    "assets/models/chart.glb": mesh.data,
    "assets/models/chart.glb.meta": meta(model, embedded),
    [`assets/meshes/${model}.mesh.toml`]: modelSource(model, mesh, embedded),
    "assets/scenes/chart.scene.toml": `format = "falx.ecs"
version = 2
kind = "scene"
uid = "${scene}"
name = "Optics"
next_id = ${mirror ? 4 : 3}
[[entities]]
id = 1
[entities.components]
"falx.name" = { version = 1, value = "Camera" }
"falx.hierarchy" = { version = 1, order = 0 }
"falx.transform" = { version = 1, translation = [0,0,1.2] }
[entities.components."falx.camera"]
version = 1
eye = [0,0,1.2]
look_at = [0,0,0]
fov_y = 0.67
near = 0.03
far = 50.0
is_main = true
exposure = 1.0
${instance(2, "Optics chart", model, mesh.names, slots, transform)}${receiver}`
  };
}

async function captureStripe(canvas, panes) {
  await canvas.evaluate(async canvas => {
    // The mirror and transmission passes can enqueue new pipelines on a
    // later frame. Count settled frames after that last warm-up transition.
    const deadline = performance.now() + 45000;
    for (let stable = 0; stable < 20;) {
      await new Promise(resolve => requestAnimationFrame(resolve));
      if (performance.now() > deadline) throw Error("Optics pipelines did not settle");
      const { psoWarm, assetsSettled, shaderState } = canvas.dataset;
      stable = psoWarm === "true" && assetsSettled === "true" && shaderState !== "pending" ? stable + 1 : 0;
    }
  });
  const png = await canvas.screenshot();
  return canvas.evaluate(async (_, {data, panes}) => {
    const bitmap = await createImageBitmap(new Blob([data], { type: "image/png" }));
    const { width, height } = bitmap;
    const ctx = new OffscreenCanvas(width, height).getContext("2d");
    ctx.drawImage(bitmap, 0, 0);
    if (panes) {
      const pixel = (x, y) => [...ctx.getImageData(
        Math.round(width / 2 + x * height), Math.round(height * y), 1, 1).data].slice(0, 3);
      return panes.map(x => [pixel(x, 0.4), pixel(x, 0.6)]);
    }
    const measure = y => {
      const row = ctx.getImageData(0, Math.floor(y*height), width, 1).data;
      const stripe = [];
      for (let x=0; x<width; x++) if (row[x*4] > row[x*4+1] + 60) stripe.push(x - width/2);
      return { count: stripe.length, center: stripe.reduce((a,b)=>a+b,0) / stripe.length };
    };
    return { glass: measure(0.5), outside: measure(0.09) };
  }, {data: new Uint8Array(png), panes});
}

async function renderChart(t, chart, check) {
  const root = resolve(process.env.FALX_TEST_VERIFICATION_DIR || "build/verification");
  await mkdir(root, { recursive: true });
  const projectDir = await mkdtemp(resolve(root, "optics-"));
  t.after(() => rm(projectDir, { recursive: true, force: true, maxRetries: 3 }));
  const files = fixture(chart);
  for (const [rel, data] of Object.entries(files)) {
    const full = resolve(projectDir, rel);
    await mkdir(dirname(full), { recursive: true });
    await writeFile(full, data);
  }
  const server = await startTestEditor(projectDir);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({viewport:{width:880, height:560}});
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    page.on("console", e => { if (e.type() === "error") errors.push(e.text()); });
    if (chart.builtin) {
      // An incomplete manifest leaves the editor's built-in library installed.
      await page.route("**/api/shaders/manifest?*", route => route.fulfill({ json: { shaders: [] } }));
    }
    await page.goto(server.base + "/?screen=1&view=near");
    const canvas = page.locator("#viewport"), views = page.locator("#view-bookmarks");
    const explain = async err => {
      throw new Error(err.message + " " + errors.join(" ") + " " + (await page.locator("body").innerText()).slice(-800));
    };
    await views.waitFor({timeout:25000}).catch(explain);
    // An empty request queue can look settled before the streamed Map has
    // submitted both the chart and its mirror to the GPU.
    const geometry = Object.keys(files).filter(path => path.endsWith(".mesh.toml"))
      .map(path => path.slice("assets/meshes/".length, -".mesh.toml".length));
    await page.waitForFunction(async ids => {
      const state = document.querySelector("#viewport")?.dataset;
      if (state?.assetsSettled !== "true" || state.psoWarm !== "true" ||
          !["ready", "fallback"].includes(state.shaderState)) return false;
      const api = await import("./editor-runtime.js");
      const { memory } = await api.default();
      if (api.editor_streaming_snapshot() !== 0) return false;
      const bytes = new Uint8Array(memory.buffer, api.engine_output_ptr(), api.engine_output_len());
      const { budget } = JSON.parse(new TextDecoder().decode(bytes));
      return ids.every(id => budget.files.some(f => f.uid === id && f.stage === "GPU"));
    }, geometry, { timeout: 45000, polling: 100 }).catch(explain);
    assert.match(await canvas.getAttribute("data-backend"), /BrowserWebGpu/);
    assert.equal(await views.inputValue(), "near");
    await check({ page, canvas, views });
    assert.equal(await canvas.getAttribute("data-shader-state"), chart.builtin ? "fallback" : "ready");
    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    server.process.kill();
  }
}

for (const {view, mirror = false, layered = false, builtin = false} of [
  { view: "over an opaque target" },
  { view: "over an earlier BLEND target", layered: true },
  { view: "in a planar reflection", mirror: true },
  { view: "with built-in shaders", builtin: true },
  { view: "in a planar reflection with built-in shaders", mirror: true, builtin: true },
]) {
  test(`WebGPU glTF and Material V2 glass preserve coverage ${view}`, { timeout: 90000 }, async t => {
    await renderChart(t, { ...windowChart(layered), mirror, builtin }, async ({ canvas }) => {
      const centers = mirror ? paneCenters.map(x => -x) : paneCenters;
      const samples = await captureStripe(canvas, centers);
      t.diagnostic(JSON.stringify(samples));
      const [opaque, mask, hole, blend, v2] = samples;
      for (const [top, bottom] of samples) {
        assert.ok(top[1] > bottom[1] + 15 && bottom[2] > top[2] + 15, "both backing colors must transmit");
      }
      for (const side of [0, 1]) {
        const red = opaque[side][0];
        assert.ok(hole[side][0] < 25, "below-cutoff MASK must discard the red pane");
        assert.ok(blend[side][0] > red * 0.45 && blend[side][0] < red * 0.75, "BLEND must retain 25% coverage");
        assert.ok(Math.abs(mask[side][0] - red) < 10, "above-cutoff MASK must have full coverage");
        assert.ok(Math.abs(v2[side][0] - red) < 10, "Material V2 and glTF must agree on OPAQUE coverage");
      }
    });
  });
}

test("WebGPU glass resolves both focal regions and camera preview stays transient", { timeout: 90000 }, async t => {
  await renderChart(t, lensChart(), async ({ page, canvas, views }) => {
    const near = await captureStripe(canvas);
    await page.locator("#view-timeline").fill("1");
    assert.equal(await views.inputValue(), "far");
    const far = await captureStripe(canvas);
    t.diagnostic(JSON.stringify({near,far}));
    for (const {glass, outside} of [near,far]) {
      assert.ok(outside.center > 0 && outside.count > 5);
      assert.ok(glass.count > 1.6*outside.count && glass.count < 4.7*outside.count);
    }
    assert.ok(near.glass.center > near.outside.center);
    assert.ok(far.glass.center < -far.outside.center);
    await page.keyboard.press("Escape");
    assert.equal(await page.locator("#immersive-views").getAttribute("aria-pressed"), "false");
    await page.locator("#vt-views").click();
    await page.locator("#reset-views").click();
    assert.equal(await views.inputValue(), "");
  });
});
