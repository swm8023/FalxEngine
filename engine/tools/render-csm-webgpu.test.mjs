// node --test engine/tools/render-csm-webgpu.test.mjs
// Synthetic receiver pixels on Edge WebGPU. No exported project or shader cache.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, realpath, rm, rmdir } from "node:fs/promises";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { loadWgslIncludes, VIEW_BYTES } from "./shader-test-utils.mjs";

// Keep production bodies and slots verbatim. Only strip the WESL module and
// pass annotations, and supply a pixel's world position instead of a mesh.
async function sources() {
  const [common, lighting, passes, post, fog] = await Promise.all([
    ...["scene_common", "lighting", "passes", "post_common"].map(name => loadWgslIncludes(name)),
    readFile(new URL("../assets/shaders/system/post_atmosphere.wesl", import.meta.url), "utf8"),
  ]);
  function take(text, pattern) {
    const matches = text.match(new RegExp(pattern, "gm"));
    assert.equal(matches?.length, 1, "expected one shader declaration " + pattern);
    return matches[0];
  }
  const fn = (text, name) => take(text, "^fn " + name + "\\([\\s\\S]*?^}");
  const struct = (text, name) => take(text, "^struct " + name + " \\{[^}]+\\};");
  const slot = (text, binding, name) =>
    take(text, `^@group\\(0\\) @binding\\(${binding}\\) var(?:<uniform>)? ${name}: [^;]+;`);
  const shared = [
    post, struct(common, "SunCascades"), struct(common, "SunChoice"),
    slot(common, 23, "sun_cascades"), fn(common, "sun_choice"),
    `@group(0) @binding(24) var<storage, read> points: array<vec4f>;
     @vertex fn vs(@builtin(vertex_index) i: u32) -> Screen { return fullscreen_vertex(i); }`,
  ];
  const surface = [
    ...shared,
    ...["PunctualLight", "PlanarReceiver", "BakedLightOccluder", "View", "SunPage"].map(s => struct(common, s)),
    slot(common, 0, "view"), slot(passes, 1, "shadow_map"), slot(passes, 2, "shadow_sampler"),
    ...["sun_page", "sun_uv", "sun_depth_bias", "sun_pcf_level", "sun_pcf", "sample_sun_shadow_pcf"]
      .map(s => fn(common, s)),
    fn(lighting, "soft_shadow_level"), fn(lighting, "soft_shadow"),
    `@fragment fn surface_probe(input: Screen) -> @location(0) vec4f {
       let p = points[1u + u32(input.position.x)];
       let n = vec3f(0, 0, 1);
       return vec4f(sun_pcf(view, shadow_map, shadow_sampler, p.xyz, 0., true),
                    sample_sun_shadow_pcf(view, shadow_map, shadow_sampler, p.xyz, 1.),
                    soft_shadow(view, shadow_map, shadow_sampler, p.xyz, n, n, vec2f(p.w, 0)),
                    textureLoad(shadow_map, vec2i(points[0].xy), 0));
     }`,
  ].join("\n");
  const atmosphere = [
    ...shared, struct(fog, "AtmosphereParams"), struct(fog, "FogRay"),
    slot(fog, 0, "params"), slot(fog, 2, "depth_tex"), slot(fog, 4, "sun_depth"),
    fn(fog, "volume_sun_level"), fn(fog, "volume_sun"), fn(fog, "fog_ray"),
    "@fragment", fn(fog, "post_scatter"),
    `@fragment fn volume_probe(input: Screen) -> @location(0) vec4f {
       let p = points[1u + u32(input.position.x)].xyz;
       let pick = sun_choice(p);
       return vec4f(f32(pick.level), pick.fade, volume_sun(p, false), volume_sun(p, true));
     }`,
  ].join("\n");
  return { surface, atmosphere };
}

// Non-square atlas. The full-width near page borders two smaller pages
// in reverse order. The unused lower left quadrant is a local-light guard.
const pages = [[0, 0, 128], [64, 128, 64], [0, 128, 64], [64, 192, 64]];
const shift = [[0, 0], [.25, -.25], [-.25, .125], [.5, .25]];
const center = level => 4 + 8 * level;
const eye = [-2, 0, 20];
const axis = [0, 0, -1];
const captureEye = [30, 21, -47];
const edge = 1 - 2 ** -16;
const phases = 16;

// Column-major orthographic matrices. At the center of each split the
// receiver is at depth .5. In multi-level mode the blocker is 4 m in front.
function projection(level, single) {
  const span = single ? 59.5 : 32;
  const scale = single ? 2 / 24 : .5;
  return [scale, 0, 0, 0, 0, scale, 0, 0, 0, 0, 1 / span, 0,
    ...shift[level], .5 - (20 - center(level)) / span, 1];
}

function uniforms({ count, hard, primary = eye, direction = axis, observer = captureEye }) {
  const single = count === 1;
  const view = new Float32Array(VIEW_BYTES / 4);
  view.set(projection(0, single), 16);
  view.set(observer, 32);
  view.set([0, 0, 1, .05], 36);
  view.set([0, 1, 0, 1 / 128], 44);
  const sun = new Float32Array(448 / 4);
  sun.set([...primary, count, ...direction, 0, 8, 16, 24, 32], 0);
  sun.set(hard ? [8, 16, 24, 32] : [4, 12, 20, 28], 12);
  // Leave all page records zero in single mode to exercise the View fallback.
  for (let i = 0; !single && i < count; i++) {
    const [x, y, size] = pages[i];
    sun.set(projection(i, false), 16 + 16 * i);
    sun.set([x, y, size, 1 / size], 80 + 4 * i);
    sun.set([4, 32, 1, 4], 96 + 4 * i);
  }
  const fog = new Float32Array(352 / 4);
  const far = 8 * count;
  // Parallel rays through all splits. One split halves transmittance.
  fog.set([.125, 0, 0, 0, 0, .125, 0, 0, 0, 0, -far, 0, 0, 0, 20, 1]);
  fog.set(projection(0, single), 32);
  fog.set([0, 0, 20, 1, 16, 1, 0, far, 0, 0, 1, 1, 1, 1, 1, 1], 48);
  fog.set([0, 0, 0, Math.LN2 / 8, far], 64);
  return { view: Array.from(view), sun: Array.from(sun), fog: Array.from(fog) };
}

function receiver(count, level, x, y, phase = 0) {
  const half = count === 1 ? 12 : 2;
  return [(x - shift[level][0]) * half, (y - shift[level][1]) * half, 20 - center(level), phase];
}

function scenarios() {
  const jobs = [];
  function add(config, probes) {
    const { count, page, half, guard = .875 } = config;
    const [x, y, pitch] = pages[page];
    const mid = pitch / 2;
    const rect = half === "right" ? [x + mid, y, mid, pitch]
      : half === "bottom" ? [x, y + mid, pitch, mid] : [x, y, pitch, pitch];
    // Raw depth just across an internal page edge is the positive control.
    const neighbor = half === "bottom" && page !== 0
      ? [x ? x - 1 : pitch, y + mid] : [x + mid, y ? y - 1 : pitch];
    const blocker = count === 1 ? .25 : .375;
    const fills = half ? [[x, y, pitch, pitch, .875], [...rect, blocker]] : [[...rect, blocker]];
    jobs.push({ ...config, probes, gpu: { ...uniforms(config), count, guard, fills, neighbor,
      points: probes.flatMap(p => p.world), integrate: config.integrate } });
  }
  for (const count of [1, 2, 4]) {
    for (let page = 0; page < count; page++) {
      // A single opaque page measures its exact contribution to every pixel.
      for (const hard of count === 1 ? [true] : [false, true]) {
        const probes = [];
        function at(d, level, fade = 0) {
          const blocked = page === level ? 1 - fade : page === level + 1 ? fade : 0;
          probes.push({ world: [0, 0, 20 - d, 0], level, fade, expected: 1 - blocked });
        }
        if (count === 1) {
          for (const d of [0, 4, 8, 12, 16]) at(d, 0);
        } else {
          for (let i = 0; i < count; i++) {
            const d = center(i);
            at(d - 2, i);
            at(d, i);
            if (hard) at(d + 4 - 1 / 32, i);
            else {
              at(d + 1, i, 5 / 32);
              at(d + 2, i, .5);
              at(d + 3, i, 27 / 32);
            }
            const next = i + 1 === count ? 4 : i + 1;
            at(d + 4, next);
            at(d + 4 + 1 / 32, next);
          }
        }
        for (const x of [-edge, 0, edge]) for (const y of [-edge, 0, edge]) {
          probes.push({ world: receiver(count, page, x, y), level: page, fade: 0, expected: 0 });
        }
        for (const x of [-1.01, 1.01]) {
          probes.push({ world: receiver(count, page, x, 0), level: page, fade: 0, expected: 1 });
        }
        add({ label: hard ? "zero overlap" : "fade", count, page, hard, integrate: hard }, probes);
      }

      // Change only the surrounding depths. The half-page boundary runs
      // straight through the PCF footprint and the soft shadow search disk.
      for (const half of ["right", "bottom"]) {
        const probes = [];
        for (const along of [0, edge, -edge]) {
          for (const [offset, pcf] of [[-1.5, 1], [-.5, 2/3], [0, .5], [.5, 1/3], [1.5, 0]]) {
            const across = offset * 2 / pages[page][2];
            const [x, y] = half === "right" ? [across, along] : [along, -across];
            for (let phase = 0; phase < phases; phase++) {
              probes.push({ world: receiver(count, page, x, y, phase), level: page, fade: 0,
                expected: pcf, fog: Number(offset < 0), offset });
            }
          }
        }
        for (const guard of [.875, .0625]) add({ label: "filter " + half, count, page, half, guard }, probes);
      }
    }
  }
  // The same world point under a reflected view, then just one record changed.
  for (const [label, overrides, level] of [
    ["capture", {}, 1], ["move capture", { observer: [0, 0, 12] }, 1],
    ["move primary", { primary: [-2, 0, 12] }, 0], ["turn primary", { direction: [1, 0, 0] }, 0],
  ]) {
    add({ label, count: 4, page: 1, ...overrides },
      [{ world: [0, 0, 10, 0], level, fade: 0, expected: Number(level === 0) }]);
  }
  return jobs;
}

// All passes share one depth atlas and a single asynchronous GPU readback.
async function render({ code, jobs }) {
  const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw Error("WebGPU hardware unverified: no adapter");
  const info = adapter.info;
  const gpu = {
    vendor: info.vendor, architecture: info.architecture, description: info.description,
    fallback: info.isFallbackAdapter ?? adapter.isFallbackAdapter,
  };
  if (gpu.fallback !== false || !gpu.vendor ||
      /swiftshader|warp|llvmpipe|software|basic render|lavapipe/i.test(JSON.stringify(gpu))) {
    throw Error("WebGPU hardware unverified: " + JSON.stringify(gpu));
  }
  const device = await adapter.requestDevice();
  try {
    device.pushErrorScope("validation");
    const module = async (label, source) => {
      const m = device.createShaderModule({ label, code: source });
      const { messages } = await m.getCompilationInfo();
      const errors = messages.filter(m => m.type === "error");
      if (errors.length) throw Error(label + "\n" + errors.map(m =>
        `${m.lineNum}:${m.linePos} ${m.message}\n${source.split("\n")[m.lineNum - 1]}`).join("\n"));
      return m;
    };
    const depth = await module("synthetic depth", `
      @vertex fn vs(@builtin(vertex_index) i: u32, @builtin(instance_index) z: u32) -> @builtin(position) vec4f {
        return vec4f(array<vec2f, 3>(vec2f(-1,-1), vec2f(-1,3), vec2f(3,-1))[i], f32(z) / 16., 1.);
      }`);
    const fill = await device.createRenderPipelineAsync({
      layout: "auto", vertex: { module: depth, entryPoint: "vs" },
      depthStencil: { format: "depth32float", depthWriteEnabled: true, depthCompare: "always" },
    });
    const surface = await module("scene_common + lighting", code.surface);
    const fog = await module("post_atmosphere", code.atmosphere);
    const format = "rgba32float";
    const pipeline = (module, entryPoint) => device.createRenderPipelineAsync({
      label: entryPoint, layout: "auto", vertex: { module, entryPoint: "vs" },
      fragment: { module, entryPoint, targets: [{ format }] },
    });
    const receivers = await pipeline(surface, "surface_probe");
    const volume = await pipeline(fog, "volume_probe");
    const scatter = await pipeline(fog, "post_scatter");
    const width = 16 * Math.ceil(Math.max(16, ...jobs.map(j => j.points.length / 4)) / 16);
    const stride = width * 16;
    const image = device.createTexture({
      size: [width, 1], format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
    });
    const depthView = (size, format) => device.createTexture({
      size, format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING,
    }).createView();
    const atlas = depthView([128, 256], "depth32float");
    const scene = depthView([16, 1], "depth24plus");
    const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear", compare: "less-equal" });
    const read = device.createBuffer({
      size: jobs.length * 3 * stride, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
    });
    const buffer = (values, usage = GPUBufferUsage.UNIFORM) => {
      const data = new Float32Array(values);
      const buffer = device.createBuffer({ size: data.byteLength, usage, mappedAtCreation: true });
      new Float32Array(buffer.getMappedRange()).set(data);
      buffer.unmap();
      return { buffer };
    };
    const encoder = device.createCommandEncoder();
    const depthPass = (view, depthClearValue) => encoder.beginRenderPass({
      colorAttachments: [],
      depthStencilAttachment: { view, depthLoadOp: "clear", depthClearValue, depthStoreOp: "store" },
    });
    depthPass(scene, 1).end();
    function draw(pipe, entries, pixels, row) {
      const group = device.createBindGroup({
        layout: pipe.getBindGroupLayout(0),
        entries: entries.map(([binding, resource]) => ({ binding, resource })),
      });
      const pass = encoder.beginRenderPass({ colorAttachments: [{
        view: image.createView(), loadOp: "clear", storeOp: "store", clearValue: [-1, -1, -1, -1],
      }] });
      pass.setPipeline(pipe);
      pass.setBindGroup(0, group);
      pass.setViewport(0, 0, pixels, 1, 0, 1);
      pass.draw(3);
      pass.end();
      encoder.copyTextureToBuffer({ texture: image }, { buffer: read, bytesPerRow: stride, offset: row * stride },
        [pixels, 1]);
    }
    for (const [i, job] of jobs.entries()) {
      const pass = depthPass(atlas, job.guard);
      pass.setPipeline(fill);
      for (const [x, y, w, h, z] of job.fills) {
        pass.setScissorRect(x, y, w, h);
        pass.draw(3, 1, 0, z * 16);
      }
      pass.end();
      const sun = buffer(job.sun);
      const points = buffer([...job.neighbor, 0, 0, ...job.points], GPUBufferUsage.STORAGE);
      const n = job.points.length / 4;
      draw(receivers, [[0, buffer(job.view)], [1, atlas], [2, sampler], [23, sun], [24, points]], n, i * 3);
      // Single-level atmosphere uses its own sun_vp path inside post_scatter.
      if (job.count > 1) draw(volume, [[4, atlas], [23, sun], [24, points]], n, i * 3 + 1);
      if (job.integrate) draw(scatter, [[0, buffer(job.fog)], [2, scene], [4, atlas], [23, sun]], 16, i * 3 + 2);
    }
    device.queue.submit([encoder.finish()]);
    const error = await device.popErrorScope();
    if (error) throw Error(error.message);
    await read.mapAsync(GPUMapMode.READ);
    const data = read.getMappedRange();
    const row = (i, length) => Array.from(new Float32Array(data, stride * i, length));
    const results = jobs.map((job, i) => ({
      surface: row(3 * i, job.points.length),
      volume: job.count > 1 ? row(3 * i + 1, job.points.length) : [],
      scatter: job.integrate ? row(3 * i + 2, 64) : [],
    }));
    read.unmap();
    return { gpu, results };
  } finally {
    device.destroy();
  }
}

async function inEdge(payload) {
  const root = fileURLToPath(new URL("../../build/verification/render-csm-webgpu", import.meta.url));
  const created = await mkdir(root, { recursive: true });
  assert.equal(await realpath(root), root);
  const dir = await mkdtemp(join(root, "run-"));
  const temp = ["TEMP", "TMP", "TMPDIR"].map(k => [k, process.env[k]]);
  let context;
  try {
    for (const [k] of temp) process.env[k] = dir;
    const { chromium } = await import("playwright");
    context = await chromium.launchPersistentContext(join(dir, "profile"), {
      channel: "msedge", headless: true, offline: true, serviceWorkers: "block",
      args: ["--disable-background-networking", "--disable-component-update", "--host-resolver-rules=MAP * ~NOTFOUND"],
    });
    // A secure context fulfilled entirely in memory, without a listening socket.
    const url = "http://localhost/";
    await context.route("**/*", route => route.request().url() === url
      ? route.fulfill({ contentType: "text/html", body: "<!doctype html>" }) : route.abort());
    const page = context.pages()[0] ?? await context.newPage();
    await page.goto(url);
    return await page.evaluate(render, payload);
  } finally {
    try {
      await context?.close();
    } finally {
      for (const [k, v] of temp) {
        if (v === undefined) delete process.env[k];
        else process.env[k] = v;
      }
      assert.equal(dirname(await realpath(dir)), root);
      await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
      if (created) await rmdir(root).catch(e => { if (e.code !== "ENOTEMPTY") throw e; });
    }
  }
}

// Independent half-plane reference: fraction of a circular light visible
// beyond a straight blocker. Average the rotated sample patterns per pixel.
function diskVisibility(count, pitch, offset) {
  // The legacy blocker search reaches only 1.07 texels on this 128px page.
  if (count === 1 && offset === -1.5) return 1;
  const radius = count === 1 ? .05 * (.25 * 59.5) / 24 : .05 * 4 / 4;
  const x = offset / (pitch * radius);
  return (Math.acos(x) - x * Math.sqrt(1 - x * x)) / Math.PI;
}

function verify(t, jobs, results) {
  assert.equal(results.length, jobs.length);
  const maxima = {};
  let surfaces = 0, volumes = 0, integrated = 0, pairs = 0, disks = 0;
  let minNeighborChange = Infinity, maxSoftPcfDifference = 0;
  function check(label, actual, expected, tolerance, where) {
    const error = Math.abs(actual - expected);
    assert.ok(error <= tolerance, `${where} ${label}: got ${actual}, expected ${expected} ± ${tolerance}`);
    maxima[label] = Math.max(maxima[label] ?? 0, error);
  }
  for (const [j, job] of jobs.entries()) {
    const { count, page, probes, half, guard } = job;
    const { surface, volume, scatter } = results[j];
    const tag = `${count} cascades, page ${page}, ${job.label}${half ? ", guard " + guard : ""}`;
    assert.equal(surface.length, probes.length * 4, tag);
    assert.equal(volume.length, count > 1 ? probes.length * 4 : 0, tag);
    assert.equal(scatter.length, job.integrate ? 64 : 0, tag);
    for (const [i, p] of probes.entries()) {
      const k = i * 4;
      const where = `${tag}, pixel ${i} [${p.world}]`;
      check("pcf", surface[k], p.expected, .001, where);
      check("surfacePCF", surface[k + 1], p.expected, .001, where);
      check("neighborDepth", surface[k + 3], job.gpu.guard, 0, where);
      const soft = surface[k + 2];
      surfaces++;
      if (half) {
        const reference = diskVisibility(count, pages[page][2], p.offset);
        check("softPhase", soft, reference, .15, where);
        if (i % phases === 0) {
          const samples = Array.from({ length: phases }, (_, n) => surface[k + 4 * n + 2]);
          const mean = samples.reduce((x, y) => x + y) / phases;
          check("softMean", mean, reference, .045, where);
          maxSoftPcfDifference = Math.max(maxSoftPcfDifference, Math.abs(mean - surface[k]));
          disks++;
        }
        if (guard === .0625) {
          assert.equal(jobs[j - 1].probes, probes);
          const change = results[j - 1].surface[k + 3] - surface[k + 3];
          assert.equal(change, .8125, where + " adjacent depth must change");
          minNeighborChange = Math.min(minNeighborChange, change);
          for (const [channel, fields] of [["surface", 3], ["volume", 4]]) {
            const values = results[j][channel];
            if (values.length) for (let c = 0; c < fields; c++) {
              check("guardDelta", values[k + c], results[j - 1][channel][k + c], 0, where + " " + channel + c);
            }
          }
          pairs++;
        }
      } else {
        check("softFlat", soft, p.expected, 1e-5, where);
      }
      if (count > 1) {
        check("level", volume[k], p.level, 0, where);
        check("fade", volume[k + 1], p.fade, 1e-6, where);
        check("fog", volume[k + 2], p.fog ?? p.expected, 1e-5, where);
        check("dust", volume[k + 3], p.fog ?? p.expected, 1e-5, where);
        volumes++;
      }
    }
    if (job.integrate) {
      const blocked = { 1: [1], 2: [2/3, 1/3], 4: [8/15, 4/15, 2/15, 1/15] }[count][page];
      for (let i = 0; i < 16; i++) {
        check("postScatter", scatter[i * 4], 1 - blocked, 2e-5, tag + " ray " + i);
        check("distance", scatter[i * 4 + 1], 8 * count, 1e-5, tag + " ray " + i);
        integrated++;
      }
    }
  }
  assert.equal(integrated, 16 * (1 + 2 + 4));
  assert.ok(pairs > 0 && maxSoftPcfDifference > .25, "expected a distinct soft penumbra");
  t.diagnostic(JSON.stringify({ surfaces, volumes, integrated, pairs, disks,
    minNeighborChange, maxSoftPcfDifference, maxError: maxima }));
}

test("Edge WebGPU sun cascades: PCF, soft filtering, atlas isolation and fog", { timeout: 60000 }, async t => {
  assert.equal(VIEW_BYTES, 3472);
  const jobs = scenarios();
  const { gpu, results } = await inEdge({ code: await sources(), jobs: jobs.map(j => j.gpu) });
  t.diagnostic(JSON.stringify(gpu));
  verify(t, jobs, results);
});
