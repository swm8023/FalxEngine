// Run with node --test engine/tools/optics.test.mjs after building the editor.
// The source directory and geometry exist only in this test. No UE content.
import test from "node:test";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { spawn, execFileSync } from "node:child_process";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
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
  const primitives = [], accessors = [], bufferViews = [], chunks = [];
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
  const add = (p, n, tex, idx) => primitives.push({ attributes: {
    POSITION: stream(p, "VEC3"), NORMAL: stream(n, "VEC3"), TEXCOORD_0: stream(tex, "VEC2")
  }, indices: stream(idx, "SCALAR") });
  add(points, normals, uv, triangles);
  for (const [x0, x1] of [[0.02, 0.17], [-9, 9]]) {
    const z = x0 < 0 ? -4.52 : -4.5;
    add([x0,-5,z, x1,-5,z, x1,5,z, x0,5,z], [0,0,1, 0,0,1, 0,0,1, 0,0,1],
      [0,0, 1,0, 1,1, 0,1], [0,1,2, 0,2,3]);
  }
  const json = JSON.stringify({ asset: { version: "2.0" }, scene: 0, scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }], meshes: [{ primitives }], accessors, bufferViews, buffers: [{ byteLength }] });
  const header = Buffer.from(json.padEnd(Math.ceil(json.length/4)*4));
  const u32 = (...v) => Buffer.from(new Uint32Array(v).buffer);
  return Buffer.concat([u32(0x46546c67, 2, 28 + header.length + byteLength, header.length, 0x4e4f534a),
    header, u32(byteLength, 0x004e4942), ...chunks]);
}

function fixture() {
  const scene = randomUUID(), model = randomUUID(), glass = randomUUID(), red = randomUUID(), green = randomUUID();
  const pose = z => ({ eye: [0,0,z], look_at: [0,0,0], fov_y: 0.67, near: 0.03, far: 50 });
  const frames = [{ shot: "near", ...pose(1.2) }, { shot: "far", ...pose(3.5), cut: true }];
  const views = { scene, aspect: 2, fps: 24, frames, bookmarks: frames.map(p => ({ id:p.shot, label:p.shot, pose:p })) };
  const swatch = (uid, rgb) => `uid = "${uid}"\nbase_color = [0,0,0,1]\nemissive_factor = [${rgb}]\n`;
  const files = {
    "project.toml": `name = "Lens"\nengine_version = "0.2"\nentry_scene = "${scene}"\n`,
    "settings/views.json": JSON.stringify(views),
    "settings/render.toml": "shadow_map_size = 512\nmax_lights = 8\ndefault_exposure = 1.0\n[post_process]\ntaa = true\n",
    "assets/models/chart.glb": chart(),
    "assets/models/chart.glb.meta": `uid = "${model}"
importer_version = 1
kind = "model"
[model]
scale = 1.0
generate_tangents = true
`,
    "assets/materials/red.material.toml": swatch(red, [2,0,0]),
    "assets/materials/green.material.toml": swatch(green, [0,2,0]),
    "assets/materials/lens.material.toml": `uid = "${glass}"
base_color = [1,1,1,1]
roughness = 0.045
alpha_mode = "blend"
[transmission]
amount = 1.0
ior = 1.52
thickness = 0.06
attenuation_distance = 1.0
lens_radius = 1.55
dispersion = 0.008
`,
    "assets/scenes/chart.scene.toml": `format = "falx.ecs"
version = 1
kind = "scene"
uid = "${scene}"
name = "Optics"
next_id = 3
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
[[entities]]
id = 2
[entities.components]
"falx.name" = { version = 1, value = "Lens and target" }
"falx.hierarchy" = { version = 1, order = 1 }
"falx.transform" = { version = 1 }
[entities.components."falx.mesh_renderer"]
version = 1
mesh = "${model}"
materials = ["${glass}", "${red}", "${green}"]
`
  };
  return files;
}

async function startServer(projectDir) {
  const targetDir = process.env.FALX_TEST_TARGET_DIR || "target";
  execFileSync("cargo", ["build", "--locked", "--release", "--quiet", "-p", "falx-cli", "--target-dir", targetDir], { stdio: "inherit" });
  const exe = resolve(targetDir, "release/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
  const child = spawn(exe, ["serve", "--project", projectDir, "--host", "127.0.0.1", "--port", "0", "--read-only"], {
    stdio: ["ignore", "pipe", "pipe"], windowsHide: true,
  });
  let out = "", err = "";
  child.stderr.on("data", b => { err += b; });
  const base = await new Promise((ok, fail) => {
    const timer = setTimeout(() => fail(new Error("server timeout: " + err)), 60000);
    timer.unref();
    child.once("exit", code => { clearTimeout(timer); fail(new Error("server exited " + code + ": " + err)); });
    child.stdout.on("data", b => {
      out += b;
      const m = out.match(/http:\/\/(?:127\.0\.0\.1|localhost|0\.0\.0\.0):(\d+)/);
      if (m) { clearTimeout(timer); ok("http://127.0.0.1:" + m[1]); }
    });
  });
  return { base, close: () => child.kill() };
}

async function captureStripe(canvas) {
  await canvas.evaluate(async () => {
    for (let i=0; i<20; ++i) await new Promise(resolve => requestAnimationFrame(resolve));
  });
  const png = await canvas.screenshot();
  return canvas.evaluate(async (_, data) => {
    const bitmap = await createImageBitmap(new Blob([data], { type: "image/png" }));
    const { width, height } = bitmap;
    const ctx = new OffscreenCanvas(width, height).getContext("2d");
    ctx.drawImage(bitmap, 0, 0);
    const measure = y => {
      const row = ctx.getImageData(0, Math.floor(y*height), width, 1).data;
      const stripe = [];
      for (let x=0; x<width; x++) if (row[x*4] > row[x*4+1] + 60) stripe.push(x - width/2);
      return { count: stripe.length, center: stripe.reduce((a,b)=>a+b,0) / stripe.length };
    };
    return { glass: measure(0.5), outside: measure(0.09) };
  }, new Uint8Array(png));
}

test("WebGPU glass resolves both focal regions and camera preview stays transient", { timeout: 90000 }, async t => {
  await mkdir("build/verification", { recursive: true });
  const projectDir = await mkdtemp("build/verification/optics-");
  const files = fixture();
  for (const [rel, data] of Object.entries(files)) {
    const full = resolve(projectDir, rel);
    await mkdir(dirname(full), { recursive: true });
    await writeFile(full, data);
  }
  const server = await startServer(projectDir);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({viewport:{width:880, height:560}});
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    page.on("console", e => { if (e.type() === "error") errors.push(e.text()); });
    await page.goto(server.base + "/?screen=1&view=near");
    const canvas = page.locator("#viewport"), views = page.locator("#view-bookmarks");
    await views.waitFor({timeout:25000}).catch(async err => {
      throw new Error(err.message + " " + errors.join(" ") + " " + (await page.locator("body").innerText()).slice(-800));
    });
    // The first render can settle the mesh before the transmission pipeline is ready.
    await page.waitForFunction(() => {
      const state = document.querySelector("#viewport")?.dataset;
      return state?.assetsSettled === "true" && state.psoWarm === "true";
    }, undefined, { timeout: 45000 });
    assert.match(await canvas.getAttribute("data-backend"), /BrowserWebGpu/);
    assert.equal(await views.inputValue(), "near");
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
    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    server.close();
  }
});
