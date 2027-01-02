// Windows, opt in explicitly. Builds the release CLI and plays local Web exports.
// $env:FALX_RENDER_PLAYER_WEB='1'; node --test engine/tools/render-player-web.test.mjs
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdir, mkdtemp, readFile, realpath, rm, rmdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { block, glb } from "./physics-geometry.mjs";
import { start } from "./test-cli.mjs";
import { extractExport } from "./zip-test-utils.mjs";

const repo = fileURLToPath(new URL("../../", import.meta.url));
const base = join(repo, "build/verification/render-player-web");
const cli = join(repo, "target/release/falx-cli.exe");
const wasm = join(repo, "target/wasm32-unknown-unknown/release/falx_web.wasm");
const scene = "c0310000-0000-4000-8000-000000000001";
const material = "c0310000-0000-4000-8000-000000000002";
const custom = "c0310000-0000-4000-8000-000000000003";
const mesh = "c0310000-0000-4000-8000-000000000004";
const budget = {
  soft_vram_bytes: 201326592, hard_vram_bytes: 268435456,
  soft_cpu_bytes: 134217728, hard_cpu_bytes: 201326592,
  grace_ttl_frames: 123, max_evictions_per_frame: 5,
};
const MiB = 1024 * 1024;
const webDefaults = {
  soft_vram_bytes: 512 * MiB, hard_vram_bytes: 768 * MiB,
  soft_cpu_bytes: 256 * MiB, hard_cpu_bytes: 384 * MiB,
  grace_ttl_frames: 300, max_evictions_per_frame: 8,
};
const viewport = { width: 512, height: 320 };
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const fingerprint = async path => sha(await readFile(path));
const report = (event, data) => console.log(JSON.stringify({ event, ...data }));

function command(binary, args, dir) {
  const env = { ...process.env, CARGO_BUILD_JOBS: "1", CARGO_NET_OFFLINE: "true",
    TMP: dir, TEMP: dir, TMPDIR: dir };
  delete env.CARGO_TARGET_DIR;
  delete env.FALX_TEST_TARGET_DIR;
  report("command", { binary, args });
  execFileSync(binary, args, { env, cwd: repo, windowsHide: true, stdio: "inherit" });
}

function inline(value) {
  if (Array.isArray(value)) return "[" + value.map(inline).join(", ") + "]";
  if (typeof value !== "object") return JSON.stringify(value);
  return "{ " + Object.entries(value).map(([k,v]) => k + " = " + inline(v)).join(", ") + " }";
}

function projectFiles({ path = "deferred", lite = false, override = false, local = true,
                        count = 1, caster = "center" }) {
  const entities = [];
  function entity(value, translation, component, fields, transform = {}) {
    const id = entities.length + 1;
    const components = { name: { value }, hierarchy: { order: id - 1 },
      transform: { translation, ...transform }, [component]: fields };
    entities.push(`[[entities]]\nid = ${id}\n[entities.components]\n` +
      Object.entries(components).map(([k,v]) => `"falx.${k}" = ${inline({ version: 1, ...v })}\n`).join(""));
  }
  const eye = [0, 0, 0];
  entity("Main", eye, "camera", { eye, look_at: [0, 0, -1], is_main: true, exposure: 1,
    near: 0.1, far: 200, fov_y: 0.10 });
  // At 72 m the horizontal half-frustum is 5.77 m. The whole caster is
  // outside it. The angled sun projects its center onto (0, 0, -80).
  entity("Wall", [0, 0, -80.125], "mesh_renderer", { mesh, cast_shadow: false },
    { scale: [40, 20, 0.25] });
  entity("Block", [caster === "moved" ? 22 : 10, 0, -72], "mesh_renderer",
    { mesh, cast_shadow: caster !== "off" }, { scale: [2, 2, 2] });
  entity("Sun", eye, "light", { kind: "directional", color: [1, 0, 0], intensity: 4,
    cast_shadow: true, source_radius: 0 }, { rotation: [0, Math.atan2(10, 8), 0] });
  if (local) entity("Lamp", [-3, 0, -77], "light", { kind: "point", color: [0, 1, 0],
    intensity: 45, range: 7, cast_shadow: false });
  const files = {
    "project.toml": `name = "Web lighting probe"\nengine_version = "0.2"\nentry_scene = "${scene}"\n`,
    "assets/scenes/main.scene.toml": `format = "falx.ecs"\nversion = 2\nkind = "scene"\nuid = "${scene}"\nname = "Main"\nnext_id = ${entities.length + 1}\n\n${entities.join("\n")}`,
    "settings/render.toml": `lighting_path = "${path}"\nshadow_map_size = 512\ndefault_exposure = 1.0\n` +
      (count === 1 ? "" : `[sun_cascades]\ncount = ${count}\ndistance = 100.0\noverlap = 0.1\n`) +
      (override ? "[streaming.budget.web]\n" + Object.entries(budget).map(([k,v]) => k + " = " + v + "\n").join("") : ""),
  };
  const parts = block([1, 1, 1], 0);
  const { data, min, max } = glb(parts);
  files["assets/models/cube.glb"] = data;
  files["assets/models/cube.glb.meta"] = `uid = "${mesh}"\nimporter_version = 1\nkind = "model"\n[model]\nscale = 1.0\ngenerate_tangents = true\n`;
  files[`assets/meshes/${mesh}.mesh.toml`] = `uid = "${mesh}"
aabb_min = ${inline(min)}
aabb_max = ${inline(max)}
slots = ${inline(parts.map(({ slot }) => ({ id: slot, display_name: slot, default_material: material })))}
levels = [{ geometry = "${mesh}", ranges = ${inline(parts.map(p => p.slot))} }]
lod = { metric = "distance", thresholds = [], entry_lod = 0, hysteresis_ratio = 0.1, preload_margin_ratio = 0.15 }
`;
  if (lite) {
    // Project-local CustomForward material goes through the exporter's own
    // cooker. Built-in Unlit also has a GBuffer variant and cannot test this gate.
    files["assets/shaders/lite.shader.toml"] = `uid = "${custom}"\nname = "Lite"\nsource = "lite.wesl"\n`;
    files["assets/shaders/lite.wesl"] = `import falx::surface::{FragmentIn, SurfaceData, LightingContext, default_surface};
@shader(shading_model(custom_forward), blend(opaque), cull(back))
@material_params struct MaterialParams { @default(0.42) gain: f32 };
fn eval_surface(f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(f);
    s.base_color = vec3<f32>(mat.gain, 0.05, 0.08);
    return s;
}
fn eval_custom_lighting(f: FragmentIn, s: SurfaceData, ctx: LightingContext) -> vec4<f32> {
    return vec4<f32>(s.base_color, s.alpha);
}
`;
    files["assets/materials/lite.material.toml"] = `schema_version = 2\nuid = "${material}"\nshader = "${custom}"\n[params]\ngain = { type = "f32", value = 0.42 }\n`;
  } else {
    files["assets/materials/wall.material.toml"] = `schema_version = 2
uid = "${material}"
shader = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568"
[params]
base_color = { type = "vec4", value = [0.75, 0.75, 0.75, 1.0] }
roughness = { type = "f32", value = 0.8 }
metallic = { type = "f32", value = 0.0 }
`;
  }
  return files;
}

async function bundle(dir, spec) {
  const root = join(dir, spec.name);
  const project = join(root, "project"), archive = join(root, "player.zip"), player = join(root, "player");
  const files = projectFiles(spec);
  for (const [file, text] of Object.entries(files)) {
    const dest = join(project, file);
    await mkdir(dirname(dest), { recursive: true });
    await writeFile(dest, text, { flag: "wx" });
  }
  command(cli, ["export", "--platform", "web", "--project", project, "--output", archive], dir);
  const entries = await extractExport(archive, player, "web");
  const boot = JSON.parse(entries.get("boot.json"));
  assert.equal(boot.platform, "web");
  assert.equal(boot.entry_scene, scene);
  assert.equal(boot.lighting_path, spec.path ?? "deferred");
  assert.equal(boot.shadow_map_size, 512);
  assert.ok(!boot.cloud && !boot.release && boot.paks.length > 0);
  assert.ok(boot.paks.includes("game.fpak"));
  assert.deepEqual(boot.streaming_budget, spec.override ? budget : undefined);
  assert.deepEqual(boot.sun_cascades, spec.count > 1
    ? { count: spec.count, distance: 100, overlap: Math.fround(0.1) } : undefined);
  const hashes = Object.fromEntries(["boot.json", "runtime_bg.wasm", "shaders.fshader", "FalxWebServer.exe", ...boot.paks]
    .map(k => [k, sha(entries.get(k))]));
  report("export", { name: spec.name, sources: sha(JSON.stringify(files)), zip: await fingerprint(archive),
    cargoWasm: await fingerprint(wasm), hashes, budget: boot.streaming_budget ?? "omitted",
    cascades: boot.sun_cascades ?? "default" });
  return { ...spec, player, hashes };
}

// Installed before runtime.js. Preserve arguments, receiver, return value
// (including promise identity) and native call order. Only follow groups used
// by draws/dispatches whose command buffers reach GPUQueue.submit.
function observeGpu(commands) {
  const state = window.falxProbe = { devices: [], errors: [], submitted: 0, recent: [] };
  const fail = e => state.errors.push(String(e?.message ?? e));
  window.addEventListener("unhandledrejection", e => fail(e.reason));
  // Capture the actual player message in the tick that emits it. In particular,
  // do not call back into Wasm here or wait for a Playwright round trip.
  const info = console.info;
  console.info = function (...args) {
    const result = Reflect.apply(info, this, args);
    const text = args[0];
    if (typeof text === "string" && text.includes("[falx::render] lighting view_key=")) {
      const key = text.match(/\bview_key=(\d+)\b/)?.[1];
      const actual = text.match(/\bactual=(\w+)\b/)?.[1];
      if (!key || !actual) fail("invalid player lighting log: " + text);
      state.signal = { key, actual };
      if (state.timeline?.stable) fail("lighting log after stability: " + text);
    }
    return result;
  };
  const observe = (type, method, after) => {
    const original = type.prototype[method];
    type.prototype[method] = function (...args) {
      const value = Reflect.apply(original, this, args);
      try { after(this, value, ...args); } catch (e) { fail(e); }
      return value;
    };
  };
  const limits = obj => Object.fromEntries(["maxColorAttachments", "maxColorAttachmentBytesPerSample",
    "maxSampledTexturesPerShaderStage", "maxTextureDimension2D", "maxStorageBuffersPerShaderStage"]
    .map(name => [name, obj.limits[name]]));
  observe(GPUAdapter, "requestDevice", (adapter, promise) => {
    const i = adapter.info;
    const info = { vendor: i.vendor, architecture: i.architecture, device: i.device,
      description: i.description, fallback: i.isFallbackAdapter ?? adapter.isFallbackAdapter };
    promise.then(device => {
      state.devices.push({ info, adapter: limits(adapter), device: limits(device) });
      device.addEventListener("uncapturederror", e => fail(e.error));
      device.lost.then(reason => fail("device lost: " + reason.reason + " " + reason.message));
    }, fail);
  });
  if (!commands) return;
  const ids = new WeakMap(), writes = new WeakMap(), groups = new WeakMap();
  const passes = new WeakMap(), encoders = new WeakMap(), buffers = new WeakMap();
  let serial = 0;
  const range = res => {
    if (!res?.buffer) return null;
    const { buffer, offset = 0, size = buffer.size - offset } = res;
    if (!ids.has(buffer)) ids.set(buffer, ++serial);
    return [ids.get(buffer), offset, size].join("/");
  };
  observe(GPUQueue, "writeBuffer", (_, __, buffer, offset, data, start = 0, length) => {
    const stride = data.BYTES_PER_ELEMENT ?? 1;
    const bytes = length === undefined ? data.byteLength - start * stride : length * stride;
    if (bytes !== 448) return;
    const view = new DataView(data.buffer ?? data, (data.byteOffset ?? 0) + start * stride, bytes);
    const count = view.getFloat32(12, true);
    const ends = [0, 1, 2, 3].map(i => view.getFloat32(32 + i * 4, true));
    writes.set(buffer, { offset, count, ends });
  });
  observe(GPUDevice, "createBindGroup", (_, group, desc) => {
    const g = { bindings: [] };
    for (const { binding, resource } of desc.entries) {
      g.bindings.push(binding);
      if (binding === 23 && resource?.buffer) g.sun = resource;
      if (binding === 0 || binding === 3 || binding === 11) g[binding] = range(resource);
    }
    groups.set(group, g);
  });
  for (const [type, begin, methods] of [
    [GPURenderPassEncoder, "beginRenderPass", ["draw", "drawIndexed"]],
    [GPUComputePassEncoder, "beginComputePass", ["dispatchWorkgroups"]],
  ]) {
    observe(GPUCommandEncoder, begin, (encoder, pass, desc) => {
      if (!encoders.has(encoder)) encoders.set(encoder, []);
      passes.set(pass, { log: encoders.get(encoder), label: desc?.label ?? "" });
    });
    observe(type, "setPipeline", (pass, _, pipe) => { passes.get(pass).pipeline = pipe.label; });
    observe(type, "setBindGroup", (pass, _, index, group) => {
      if (index === 0) passes.get(pass).g0 = groups.get(group);
    });
    for (const method of methods) observe(type, method, (pass, _, n, instances = 1, depth = 1) => {
      if (!n || !instances) return;
      const { log, label, pipeline, g0 } = passes.get(pass);
      const workgroups = method === "dispatchWorkgroups" ? [n, instances, depth] : undefined;
      log.push({ label, pipeline, method, g0, workgroups });
    });
  }
  observe(GPUCommandEncoder, "finish", (encoder, buffer) => buffers.set(buffer, encoders.get(encoder)));
  observe(GPUQueue, "submit", (_, __, submitted) => {
    const frame = [];
    for (const buffer of submitted) for (const { label, pipeline, method, g0, workgroups } of buffers.get(buffer) ?? []) {
      const item = { label, pipeline, method, workgroups, view: g0?.[0], output: g0?.[3], tiles: g0?.[11] };
      if (g0 && label.includes("ForwardOpaque")) item.bindings = g0.bindings;
      const sun = g0?.sun;
      if (sun) {
        const { buffer, offset = 0, size = buffer.size - offset } = sun;
        const write = writes.get(buffer);
        item.sunBytes = size;
        if (size === 448 && write?.offset === offset) {
          item.count = write.count;
          item.ends = write.ends;
        }
      }
      frame.push(item);
    }
    if (frame.length) {
      state.submitted++;
      state.recent.push(frame);
      if (state.recent.length > 6) state.recent.shift();
    }
  });
}

// One observer runs through startup, response verification, screenshots and
// timing. A successful draw_scoped may still have drawn only sky and tone map.
function watchPlayer(perf, host = window) {
  const probe = host.falxProbe;
  const timeline = probe.timeline = {};
  const required = perf ? 45 : 12;
  let previous = 0, submissions = 0, signal, streak = 0;
  function observe() {
    const ms = Math.round(host.performance.now() * 10) / 10;
    const api = host.__falxEngine?.exports;
    const frame = api?.engine_frames() ?? 0;
    const status = api?.engine_status(), warm = api?.engine_pso_warm();
    const settled = api?.engine_assets_settled(), pending = api?.engine_pending_assets();
    const { key, actual } = probe.signal ?? {};
    const advanced = frame === previous + 1;
    const changed = signal !== probe.signal;
    const fresh = probe.submitted === submissions + 1;
    previous = frame;
    submissions = probe.submitted;
    signal = probe.signal;
    const last = probe.last = { ms, frame, status, warm, settled, pending, key, actual };
    const mark = name => { timeline[name] ??= { ms, frame }; };
    if (probe.errors.length) throw Error(probe.errors[0]);
    if (status === -1 || host.document.querySelector("#retry:not([hidden])")) {
      throw Error("player error: " + host.document.body.innerText);
    }
    if (ms > 120000 || (!timeline.firstReady && ms > 90000)) throw Error("player timeout");
    if (api) mark("init");
    if (status === 2) {
      mark("loaded");
      if (frame > 0) mark("firstDraw");
      if (settled && pending === 0) mark("assets");
      else if (timeline.assets) mark("assetsReopened");
      if (warm && frame > 0) mark("warm");
      else if (timeline.warm) mark("warmLost");
    }

    // During timing the only draw signal is the last published lighting path.
    // Traced runs additionally need a NEW submit with the wall, not a retained
    // draw from an earlier frame. A merged skybox draw does not qualify.
    let opaque = !!key && ["forward", "tiled_forward", "deferred"].includes(actual);
    if (!perf) {
      const commands = fresh ? probe.recent.at(-1) : undefined;
      const deferred = actual === "deferred";
      const wall = commands?.find(c => c.method === "drawIndexed" &&
        /^(ForwardOpaque|GBuffer)(\+|$)/.test(c.label) && c.view?.endsWith("/3472") &&
        c.pipeline === (deferred ? "gbuffer" : "forward"));
      last.wall = !!wall && (!deferred || commands.some(c =>
        c.method === "draw" && c.pipeline === "tiled_lighting" && c.view === wall.view));
      opaque &&= last.wall;
    }
    if (advanced && opaque) mark("firstOpaque");
    const valid = advanced && status === 2 && warm && settled && pending === 0 && opaque;
    if (timeline.stable) {
      if (!valid || changed) throw Error("steady player invalidated");
      return;
    }
    if (!valid || changed) {
      if (streak) timeline.lastReset = last;
      streak = 0;
    }
    if (!valid) return;
    mark("firstReady");
    if (!streak) timeline.readySince = { ms, frame, key };
    // The first qualifying frame is the baseline. Count only consecutive
    // successful advances after it, with the same lighting report.
    if (++streak > required) mark("stable");
  }
  host.requestAnimationFrame(function poll(t) {
    try { observe(); } catch (e) {
      probe.failure = e.message + " " + JSON.stringify({ last: probe.last, timeline });
    }
    host.onFalxSample?.(t);
    if (!probe.failure) host.requestAnimationFrame(poll);
  });
}

// Subscribe to the same validated observations, including the baseline. No
// Playwright polling, screenshots or GPU command hooks in this interval.
function measureIntervals(n, host = window) {
  const probe = host.falxProbe;
  const stats = values => {
    values.sort((a,b) => a - b);
    const q = p => +values[Math.ceil(p * values.length) - 1].toFixed(2);
    return { n: values.length, p50: q(.5), p95: q(.95) };
  };
  return new Promise((resolve, reject) => {
    if (probe.failure || !probe.timeline.stable) throw Error(probe.failure ?? "player not stable");
    const intervals = [], opportunities = [];
    let first, previous, last;
    const timer = setTimeout(() => finish("measurement timed out"), 120000 - host.performance.now());
    function finish(error, value) {
      clearTimeout(timer);
      delete host.onFalxSample;
      if (error) reject(Error(error));
      else resolve(value);
    }
    host.onFalxSample = t => {
      if (probe.failure) return finish(probe.failure);
      const observed = host.performance.now(), frames = probe.last.frame;
      if (first === undefined) first = frames;
      else {
        intervals.push(observed - last);
        opportunities.push(t - previous);
      }
      previous = t;
      last = observed;
      if (intervals.length === n) finish(null, {
        first, frames, delta: frames - first, intervalsMs: stats(intervals),
        rafMs: stats(opportunities), elapsedMs: +intervals.reduce((a,b) => a+b, 0).toFixed(1),
      });
    };
  });
}

async function waitForFrames(page, frame = 0) {
  await page.waitForFunction(target => {
    const probe = window.falxProbe;
    if (probe.failure) throw Error(probe.failure);
    return !!probe.timeline.stable && probe.last.frame >= target;
  }, frame, { timeout: frame ? 25000 : 120000 });
}

async function snapshot(page) {
  return page.evaluate(() => {
    const canvas = document.querySelector("canvas"), e = window.__falxEngine, api = e?.exports;
    e.call("engine_camera");
    const camera = new DataView(e.output().buffer);
    const pose = Array.from({ length: 9 }, (_, i) => +camera.getFloat32(i * 4, true).toFixed(5));
    return { pose, status: api?.engine_status(), frames: api?.engine_frames(), warm: api?.engine_pso_warm(),
      pending: api?.engine_pending_assets(), settled: api?.engine_assets_settled(),
      play: e?.playState(), backend: canvas?.dataset.backend, size: [canvas?.width, canvas?.height],
      retry: !!document.querySelector("#retry:not([hidden])"),
      budgetApis: Object.keys(api ?? {}).filter(k => /budget|residency/i.test(k)),
      ...window.falxProbe };
  });
}

function ready(s) {
  assert.equal(s.failure, undefined, s.failure);
  assert.ok(s.timeline.stable);
  assert.equal(s.status, 2);
  assert.equal(s.backend, "BrowserWebGpu");
  assert.equal(s.retry, false);
  assert.equal(s.pending, 0);
  assert.equal(s.settled, true);
  assert.equal(s.warm, true);
  assert.deepEqual(s.size, [viewport.width, viewport.height]);
  assert.deepEqual(s.pose, [0, 0, 0, 0, 0, -1, 0.1, 0.1, 200]);
  assert.equal(s.play.status, "playing");
  assert.equal(s.play.active_scene, scene);
  assert.deepEqual(s.play.errors, []);
  assert.deepEqual(s.errors, []);
  assert.equal(s.devices.length, 1);
  const { info } = s.devices[0];
  assert.ok(info.vendor && info.fallback === false &&
    !/swiftshader|software|llvmpipe|warp|basic render|lavapipe/i.test(JSON.stringify(info)),
    "Hardware WebGPU not verified " + JSON.stringify(info));
}

// Asset manager accounting only. Pull three times outside the timing runs.
// The output buffer is shared with camera, play state and other player calls.
async function readResidency(page) {
  return page.evaluate(() => {
    const player = window.__falxEngine;
    const frame = player.exports.engine_frames();
    if (player.call("engine_asset_residency") !== 0) throw Error("asset residency query failed");
    const data = JSON.parse(player.decoder.decode(player.output()));
    return { frame, data };
  });
}

function decimalU64(value) {
  assert.equal(typeof value, "string");
  assert.match(value, /^(0|[1-9]\d*)$/);
  const n = BigInt(value);
  assert.ok(n <= 0xffff_ffff_ffff_ffffn, "out of u64 range");
  return n;
}

function verifyResidency(readings, expected) {
  assert.equal(readings.length, 3);
  // Independent of the manifest: the default package has no streaming_budget.
  const expectedBudget = Object.fromEntries(Object.entries(expected).map(([key, n]) =>
    [key, key === "max_evictions_per_frame" ? n : String(n)]));
  let previous = 0n;
  for (const [i, { frame, data }] of readings.entries()) {
    assert.equal(data.status, "ready");
    assert.equal(data.active_scene, scene);
    assert.deepEqual(data.budget, expectedBudget);
    const tick = decimalU64(data.lifecycle_frame);
    assert.ok(tick > previous, "stale lifecycle snapshot");
    previous = tick;
    if (i) assert.ok(frame >= readings[i - 1].frame + 12);
    const stats = data.stats;
    for (const key of ["total_entries", "active_leases", "grace_count"]) {
      assert.ok(Number.isSafeInteger(stats[key]) && stats[key] >= 0, key);
    }
    assert.ok(stats.total_entries > 0 && stats.active_leases > 0);
    assert.ok(stats.grace_count <= stats.total_entries);
    assert.equal(stats.failed_count, 0);
    assert.equal(stats.required_failed_count, 0);
    // This fixture has a live, uploaded GLB mesh under both budgets.
    assert.ok(decimalU64(stats.cpu_bytes) > 0n && decimalU64(stats.vram_bytes) > 0n);
    assert.deepEqual(stats, readings[0].data.stats, "unstable asset accounting");
  }
}

async function readPixels(page) {
  // Decode the compositor capture off the measured path. No changes to the
  // player's WebGPU textures, usages, canvas or command stream.
  const bytes = await page.screenshot({ type: "png" });
  return page.evaluate(async png => {
    const bitmap = await createImageBitmap(new Blob([Uint8Array.from(atob(png), c => c.charCodeAt(0))],
      { type: "image/png" }));
    const { width, height } = bitmap;
    const ctx = new OffscreenCanvas(width, height).getContext("2d", { willReadFrequently: true });
    ctx.drawImage(bitmap, 0, 0);
    bitmap.close();
    const region = (x, y, w, h) => {
      const pixels = ctx.getImageData(x,y,w,h).data;
      const sums = [0,0,0];
      for (let i = 0; i < pixels.length; i += 4) for (let c = 0; c < 3; c++) sums[c] += pixels[i+c];
      return sums.map(v => +(v / (w*h)).toFixed(2));
    };
    return { center: region(width/2 - 12, height/2 - 12, 24, 24),
      left: region(60, height/2 - 12, 24, 24), right: region(width - 84, height/2 - 12, 24, 24) };
  }, bytes.toString("base64"));
}

async function launch(dir, run) {
  const keys = ["TEMP", "TMP", "TMPDIR", "LOCALAPPDATA"];
  const previous = keys.map(k => process.env[k]);
  for (const k of keys) process.env[k] = dir;
  try {
    const { chromium } = await import("playwright");
    return await run(chromium);
  } finally {
    keys.forEach((k,i) => {
      if (previous[i] === undefined) delete process.env[k];
      else process.env[k] = previous[i];
    });
  }
}

async function play(chromium, dir, pkg, { perf = false, pixels = false } = {}) {
  const { player, name, hashes } = pkg;
  const server = await start(join(player, "FalxWebServer.exe"),
    ["--directory", player, "--host", "127.0.0.1", "--port", "0"]);
  let context, page;
  const errors = [], lighting = [], notes = [];
  let phase = "startup";
  try {
    assert.match(server.base, /^http:\/\/127\.0\.0\.1:\d+$/);
    const profile = await mkdtemp(join(dir, "edge-"));
    context = await chromium.launchPersistentContext(profile, {
      channel: "msedge", headless: true, viewport, deviceScaleFactor: 1, serviceWorkers: "block",
      args: ["--disable-background-networking", "--disable-component-update", "--no-proxy-server",
        "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"],
    });
    await context.route("**/*", route => new URL(route.request().url()).origin === server.base
      ? route.continue() : route.abort());
    page = context.pages()[0] ?? await context.newPage();
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", m => {
      const text = m.text();
      if (m.type() === "info" && text.includes("[falx::render] lighting view_key=")) {
        lighting.push({ phase, text });
      } else if (m.type() === "error" || /uncaptured|device lost|validation error/i.test(text)) {
        errors.push(text.slice(0, 800));
      } else if (m.type() === "warning" || text.includes("[falx::rhi]")) {
        if (notes.length < 8) notes.push(text.slice(0, 500));
      }
    });
    await page.addInitScript(observeGpu, !perf);
    const loaded = ["boot.json","runtime_bg.wasm","shaders.fshader"].map(async key => {
      const response = await page.waitForResponse(server.base + "/" + key, { timeout: 90000 });
      assert.equal(response.status(), 200, key);
      assert.equal(sha(await response.body()), hashes[key], key + " player bytes");
    });
    await Promise.all([
      page.goto(server.base, { waitUntil: "domcontentloaded" })
        .then(() => page.evaluate(watchPlayer, perf))
        .then(() => waitForFrames(page)),
      ...loaded,
    ]);
    const before = await snapshot(page);
    ready(before);
    phase = "stable";
    const timing = perf ? await page.evaluate(measureIntervals, 180) : undefined;
    const residency = [];
    if (!perf && pkg.residency) {
      for (let i = 0; i < 3; i++) {
        if (i) await waitForFrames(page, residency[i - 1].frame + 12);
        residency.push(await readResidency(page));
      }
      report("residency", { name, readings: residency });
      verifyResidency(residency, pkg.override ? budget : webDefaults);
    }
    const samples = [];
    for (let i = 0; i < (pixels ? 3 : 1); i++) {
      if (pixels) samples.push(await readPixels(page));
      if (!perf) await waitForFrames(page, before.frames + 12 * (i + 1));
    }
    const after = await snapshot(page);
    ready(after);
    const result = { name, perf, timeline: after.timeline, backend: after.backend, browser: context.browser().version(),
      adapter: after.devices[0],
      status: after.status, warm: after.warm, pending: after.pending, settled: after.settled,
      frames: [before.frames, after.frames], size: after.size, pose: after.pose, budgetApis: after.budgetApis,
      lighting, stableLogs: lighting.filter(m => m.phase === "stable").length,
      notes, timing, samples, draws: after.recent.at(-1) };
    report("player", result);
    assert.deepEqual(errors, []);
    assert.ok(after.frames >= before.frames + 12);
    assert.ok(lighting.length && lighting.every(m => m.phase === "startup"), "missing or repeated lighting log");
    return { ...result, recent: after.recent, residency };
  } catch (error) {
    const state = await page?.evaluate(() => ({
      text: document.body.innerText, status: window.__falxEngine?.exports.engine_status(),
      play: window.__falxEngine?.playState(), backend: document.querySelector("canvas")?.dataset.backend,
      device: window.falxProbe?.devices, gpuErrors: window.falxProbe?.errors,
      timeline: window.falxProbe?.timeline, failure: window.falxProbe?.failure,
      observation: window.falxProbe?.last,
      last: window.falxProbe?.recent.at(-1),
    })).catch(() => null);
    report("failure", { name, perf, phase, reason: error.message, state,
      lighting: lighting.slice(-4), errors: errors.slice(-5),
      notes, server: server.errors().slice(-700) });
    throw error;
  } finally {
    try { await context?.close(); } finally {
      const child = server.process;
      if (child.exitCode === null && child.signalCode === null) {
        const closed = once(child, "close");
        child.kill();
        await closed;
      }
    }
  }
}

function verifyLighting(pkg, obs) {
  const requested = pkg.path ?? "deferred";
  const { device: caps } = obs.adapter;
  const fields = obs.lighting.map(({ text }) =>
    Object.fromEntries([...text.matchAll(/(\w+)=([^\s]+)/g)].map(([, k, v]) => [k, v])));
  // camera_key includes live world/activation/entity IDs. A startup no_draws
  // entry may precede the first drawn view under another key. Keep those logs,
  // require one key from the first real draw, and fail on any steady-state log.
  const last = fields.at(-1);
  let drawn = false;
  for (const [i, row] of fields.entries()) {
    assert.match(row.view_key, /^\d+$/);
    assert.equal(row.requested, requested);
    drawn ||= row.actual !== "no_draws";
    if (drawn) assert.equal(row.view_key, last.view_key, "main camera key changed after drawing");
    if (i) assert.notDeepEqual(row, fields[i-1], "unchanged lighting message repeated");
  }
  let fallback = "None", planned = requested;
  if (requested === "deferred") {
    const limit = [
      ["ColorAttachments", caps.maxColorAttachments, 5],
      ["ColorBytesPerSample", caps.maxColorAttachmentBytesPerSample, 40],
      ["SampledTexturesPerStage", caps.maxSampledTexturesPerShaderStage, 16],
    ].find(([, n, min]) => n < min);
    if (limit || pkg.lite) {
      planned = "tiled_forward";
      fallback = limit ? `Some(${limit[0]}(${limit[1]}))` : "Some(NoDeferredMaterial)";
    }
  }
  const grid = planned === "forward" ? "Disabled" : pkg.local === false ? "NoLocalLights" : "Scheduled";
  const actual = planned === "deferred" ? "deferred" :
    grid === "Scheduled" && !pkg.lite ? "tiled_forward" : "forward";
  assert.deepEqual(last, { view_key: last.view_key, requested, planned, actual,
    fallback, grid, forward_opaque_extras: "false" });
  if (obs.perf) {
    assert.deepEqual(obs.recent, []);
    return;
  }
  assert.equal(obs.recent.length, 6);
  for (const frame of obs.recent) {
    const dispatch = frame.filter(c => c.method === "dispatchWorkgroups" && c.label.includes("LightTiles"));
    const draws = frame.filter(c => c.method === "drawIndexed" && /^(ForwardOpaque|GBuffer)(\+|$)/.test(c.label));
    assert.equal(dispatch.length, grid === "Scheduled" ? 1 : 0);
    assert.equal(draws.length, 1, "only the wall should be visible");
    const [draw] = draws;
    assert.equal(draw.pipeline, actual === "deferred" ? "gbuffer" : "forward");
    assert.match(draw.view, /\/3472$/);
    // Skybox and the lighting draw may share one merged render pass.
    const lights = frame.filter(c => c.method === "draw" && c.pipeline === "tiled_lighting");
    assert.equal(draw.label.includes("GBuffer"), actual === "deferred");
    assert.equal(draw.label.includes("ForwardOpaque"), actual !== "deferred");
    assert.equal(lights.length, actual === "deferred" ? 1 : 0);
    const receiver = lights[0] ?? draw;
    assert.equal(receiver.view, draw.view);
    if (pkg.lite) {
      assert.deepEqual([...receiver.bindings].sort((a, b) => a - b), [0, 12, 13, 14, 15, 16]);
      assert.equal(receiver.tiles, undefined);
    }
    if (dispatch.length) {
      assert.deepEqual(dispatch[0].workgroups, [32, 20, 1]);
      assert.match(dispatch[0].output, /\/5128$/); // (32 * 20 + 1) * sizeof(vec2<u32>)
      assert.equal(dispatch[0].view, draw.view);
      if (!pkg.lite) assert.equal(receiver.tiles, dispatch[0].output, "grid slice differs");
    } else if (!pkg.lite) {
      assert.match(receiver.tiles, /\/16$/, "expected the empty light grid buffer");
    }
    if (pkg.csm) {
      assert.equal(receiver.sunBytes, 448);
      assert.equal(receiver.count, pkg.count ?? 1, "submitted b23 eye_count.w");
      if (pkg.count > 1) assert.equal(receiver.ends[pkg.count - 1], 100, "b23 last split");
    }
  }
}

function compareShadows(images) {
  const rows = {};
  for (const [name, samples] of Object.entries(images)) {
    assert.equal(samples.length, 3);
    const row = rows[name] = {};
    for (const region of ["center", "left", "right"]) {
      row[region] = samples[0][region].map((_, c) => {
        const values = samples.map(s => s[region][c]);
        assert.ok(Math.max(...values) - Math.min(...values) <= 1,
          `${name} ${region} channel ${c} unstable: ${values}`);
        return +(values.reduce((a, b) => a + b) / values.length).toFixed(2);
      });
    }
  }
  report("shadow", { rgb: rows });
  // The red directional light casts a shadow. The green point light and
  // both reference patches must stay fixed as the caster/atlas changes.
  const baseline = rows.off;
  for (const [name, row] of Object.entries(rows)) {
    for (const region of ["left", "right", "center"]) {
      for (let c = 0; c < 3; c++) {
        const gain = baseline[region][c] - row[region][c];
        if (["two", "four"].includes(name) && region === "center" && c === 0) {
          assert.ok(gain > 20, `${name}: missing 80 m shadow (${gain})`);
        } else {
          assert.ok(Math.abs(gain) <= 2, `${name} ${region} channel ${c} shifted by ${gain}`);
        }
      }
    }
  }
}

async function run(dir) {
  const head = () => execFileSync("git", ["--no-optional-locks", "rev-parse", "HEAD"],
    { cwd: repo, windowsHide: true, encoding: "utf8" }).trim();
  const revision = head();
  command("cargo", ["build", "--release", "--locked", "-j", "1", "-p", "falx-cli"], dir);
  report("build", { revision, cli: await fingerprint(cli), node: process.version, viewport });
  let playerWasm, adapter;
  async function exportCase(spec) {
    const pkg = await bundle(dir, spec);
    playerWasm ??= pkg.hashes["runtime_bg.wasm"];
    assert.equal(pkg.hashes["runtime_bg.wasm"], playerWasm);
    return pkg;
  }
  async function check(pkg, options) {
    const obs = await launch(dir, chromium => play(chromium, dir, pkg, options));
    adapter ??= obs.adapter;
    assert.deepEqual(obs.adapter, adapter, "different WebGPU adapter or limits");
    verifyLighting(pkg, obs);
    return obs;
  }

  // First establish the real player's queue decisions and the applied bindings.
  const forward = { name: "one", path: "forward", csm: true };
  let single, lit, litStats;
  for (const spec of [
    { name: "lit", residency: true }, { name: "budget", override: true, residency: true }, forward,
    { name: "tiled", path: "tiled_forward" }, { name: "lite", lite: true },
    { name: "no-local", path: "tiled_forward", local: false },
  ]) {
    const pkg = await exportCase(spec);
    if (spec.name === "lit") lit = pkg;
    if (spec.override) assert.equal(pkg.hashes["game.fpak"], lit.hashes["game.fpak"], "budget scene changed");
    const obs = await check(pkg);
    if (spec.residency) {
      const stats = obs.residency[0].data.stats;
      litStats ??= stats;
      assert.deepEqual(stats, litStats, "same resident assets under both budgets");
    }
    if (spec === forward) single = pkg;
  }
  const images = {}, levels = [single];
  images.one = (await check(single, { pixels: true })).samples;
  for (const spec of [{ name: "two", count: 2 }, { name: "four", count: 4 },
      { name: "off", count: 4, caster: "off" }, { name: "moved", count: 4, caster: "moved" }]) {
    const pkg = await exportCase({ ...forward, ...spec });
    assert.equal(pkg.hashes["shaders.fshader"], single.hashes["shaders.fshader"]);
    images[pkg.name] = (await check(pkg, { pixels: true })).samples;
    if (!spec.caster) {
      assert.equal(pkg.hashes["game.fpak"], single.hashes["game.fpak"], "cascade scene changed");
      levels.push(pkg);
    }
  }
  compareShadows(images);

  // Fresh player sessions, identical archives. No command hooks or screenshots.
  for (const pkg of levels) {
    const obs = await check(pkg, { perf: true });
    assert.equal(obs.timing.delta, 180);
  }
  assert.equal(head(), revision);
}

test("asset diagnostics preserve decimal u64 values and reject stale frames or manifest numbers", () => {
  const max = (1n << 64n) - 1n;
  assert.equal(decimalU64(String(max)), max);
  for (const invalid of [Number(max), String(max + 1n), "-1", "1.5", "1e2", ""]) {
    assert.throws(() => decimalU64(invalid));
  }
  const readings = [0, 1, 2].map(i => ({
    frame: i * 12 + 1,
    data: {
      status: "ready", active_scene: scene, lifecycle_frame: String((1n << 53n) + BigInt(i)),
      budget: {
        soft_vram_bytes: "536870912", hard_vram_bytes: "805306368",
        soft_cpu_bytes: "268435456", hard_cpu_bytes: "402653184",
        grace_ttl_frames: "300", max_evictions_per_frame: 8,
      },
      stats: { cpu_bytes: "1", vram_bytes: "2", total_entries: 1, active_leases: 1,
        grace_count: 0, failed_count: 0, required_failed_count: 0 },
    },
  }));
  verifyResidency(readings, webDefaults);
  assert.throws(() => verifyResidency(readings, budget));
  const changed = patch => [...readings.slice(0, 2),
    { ...readings[2], data: { ...readings[2].data, ...patch } }];
  assert.throws(() => verifyResidency(changed({
    lifecycle_frame: readings[1].data.lifecycle_frame,
  }), webDefaults), /stale lifecycle/);
  assert.throws(() => verifyResidency(changed({ budget: webDefaults }), webDefaults), assert.AssertionError);
  assert.throws(() => verifyResidency(changed({ status: "loading" }), webDefaults), assert.AssertionError);
});

// Drive the exact observer and timing subscriber used in Edge without loading
// Playwright or building a player. One step represents one browser observation.
function replay(perf) {
  let callback, now = 0, frame = 0, sample;
  const probe = { errors: [], submitted: 0, recent: [], signal: { key: "1", actual: "forward" } };
  const host = {
    falxProbe: probe,
    document: { querySelector: () => null },
    performance: { now: () => now },
    requestAnimationFrame: fn => { callback = fn; },
    __falxEngine: { exports: {
      engine_frames: () => frame,
      engine_status: () => sample.status ?? 2,
      engine_pso_warm: () => sample.warm ?? true,
      engine_assets_settled: () => sample.settled ?? true,
      engine_pending_assets: () => sample.pending ?? 0,
    } },
  };
  watchPlayer(perf, host);
  function step(options = {}) {
    sample = options;
    now += sample.ms ?? 16;
    frame += sample.advance ?? 1;
    if (sample.signal) probe.signal = sample.signal;
    if (!perf && !sample.stale) {
      probe.submitted++;
      probe.recent = [[sample.skyOnly
        ? { method: "draw", pipeline: "skybox", label: "ForwardOpaque+1passes" }
        : { method: "drawIndexed", pipeline: "forward", view: "1/0/3472", label: "ForwardOpaque+1passes" }]];
    }
    const poll = callback;
    callback = undefined;
    poll(now);
  }
  return { host, probe, step };
}

test("startup requires consecutive ready draws after transient warm, asset and status changes", () => {
  for (const perf of [false, true]) {
    for (const gap of [{ warm: false }, { pending: 2 }, { settled: false }, { status: 1 }]) {
      const { probe, step } = replay(perf);
      step();
      for (let i = 2; i < 60; i++) step(gap);
      const { timeline } = probe;
      assert.equal(timeline.firstReady.frame, 1);
      assert.equal(timeline.lastReset.frame, 2);
      const duration = perf ? 45 : 12;
      for (let i = 0; i < duration; i++) step();
      assert.equal(timeline.stable, undefined);
      step();
      assert.equal(timeline.readySince.frame, 60);
      assert.equal(timeline.stable.frame, 60 + duration);
      assert.equal(probe.failure, undefined);
    }
  }
});

test("no_draws never establishes readiness, and a stale submit or a skybox cannot stand in for the wall", () => {
  for (const perf of [false, true]) {
    const { probe, step } = replay(perf);
    step({ signal: { key: "1", actual: "no_draws" } });
    for (let i = 0; i < 80; i++) step();
    assert.equal(probe.timeline.firstReady, undefined);
    step({ ms: 90000 });
    assert.match(probe.failure, /player timeout/);
    assert.equal(probe.timeline.stable, undefined);
  }
  const { probe, step } = replay(false);
  step();
  for (let i = 0; i < 20; i++) step({ stale: true });
  for (let i = 0; i < 20; i++) step({ skyOnly: true });
  assert.equal(probe.timeline.stable, undefined);
  for (let i = 0; i < 13; i++) step();
  assert.equal(probe.timeline.stable.frame, 54);
  step({ skyOnly: true });
  assert.match(probe.failure, /steady player invalidated/);
});

test("a new view or a missed frame restarts the startup streak", () => {
  const { probe, step } = replay(false);
  for (let i = 0; i < 12; i++) step();
  step({ signal: { key: "2", actual: "forward" } });
  for (let i = 0; i < 11; i++) step();
  step({ advance: 0 });
  for (let i = 0; i < 12; i++) step();
  assert.equal(probe.timeline.stable, undefined);
  step();
  assert.equal(probe.timeline.readySince.key, "2");
  assert.equal(probe.timeline.stable.frame, 37);
});

test("timing rejects even one invalid sample, and reports exactly 180 successful intervals", async () => {
  for (const gap of [{ warm: false }, { pending: 2 }, { settled: false }, { status: 1 },
    { signal: { key: "2", actual: "forward" } }, { signal: { key: "1", actual: "no_draws" } },
    { advance: 2 }, null]) {
    const { probe, host, step } = replay(true);
    for (let i = 0; i < 46; i++) step();
    const result = measureIntervals(180, host);
    for (let i = 0; i < 44; i++) step();
    if (gap) {
      step(gap);
      await assert.rejects(result, /steady player invalidated/);
      assert.equal(probe.last.frame, 90 + (gap.advance ?? 1));
    } else {
      for (let i = 44; i < 181; i++) step();
      const timing = await result;
      assert.deepEqual([timing.first, timing.frames, timing.delta], [47, 227, 180]);
      assert.deepEqual(timing.intervalsMs, { n: 180, p50: 16, p95: 16 });
    }
  }
});

test("release Web player lighting, residency settings, sun cascades and frame cadence", {
  skip: process.env.FALX_RENDER_PLAYER_WEB === "1" ? false :
    "Set FALX_RENDER_PLAYER_WEB=1 to build local Web exports and use hardware WebGPU in Edge",
}, async () => {
  assert.equal(process.platform, "win32");
  const created = await mkdir(base, { recursive: true });
  assert.equal(await realpath(base), base);
  const dir = await mkdtemp(join(base, "run-"));
  try {
    await run(dir);
  } finally {
    assert.equal(dirname(await realpath(dir)), base);
    await rm(dir, { recursive: true, force: true, maxRetries: 12, retryDelay: 200 });
    if (created) await rmdir(base).catch(e => { if (e.code !== "ENOTEMPTY") throw e; });
  }
});
