// node --test engine/tools/local-shadows.test.mjs
// Run the lighting include on a real depth atlas without a prebuilt editor.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { chromium } from "playwright";

const unit = v => v.map(x => x / Math.hypot(...v));
const cross = (a, b) => a.map((_, i) =>
  a[(i + 1) % 3] * b[(i + 2) % 3] - a[(i + 2) % 3] * b[(i + 1) % 3]);

async function withGpuPage(body) {
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    await body(page);
  } finally {
    await browser.close();
  }
}

test("local shadow projection, soft filtering, bias and atlas isolation", async () => {
  const include = name => readFile(new URL(`../assets/shaders/include/${name}.wesl`, import.meta.url), "utf8");
  const [common, lighting] = await Promise.all([include("scene_common"), include("lighting")]);
  const structs = common.match(/struct (?:PunctualLight|PlanarReceiver|BakedLightOccluder|View) \{[^}]+\};/g);
  const lookup = lighting.match(/^fn local_shadow\([\s\S]*?^}/m);
  assert.equal(structs?.length, 4);
  assert.ok(lookup);
  const code = structs.join("\n") + "\n" + lookup[0] + probe;
  const cases = [];
  // Supply receiver positions in world space. The top-right quadrant of the
  // middle page (tile 4) contains a plane at axial depth 2, the rest is open.
  function sample(front, x, y, expected, {
    scale = -1.4, depth = 3, radius = .05, bias = .002, phase = 0, kind = 2, tile = 4,
  } = {}) {
    const right = unit(cross(front, Math.abs(front[1]) > .98 ? [0, 0, 1] : [0, 1, 0]));
    const up = cross(right, front);
    const to = front.map((v, i) => -depth * (v + (x * right[i] + y * up[i]) / Math.abs(scale)));
    cases.push({ expected, data: [...front, kind, ...to, tile + 1, scale, bias, phase, radius] });
  }
  const axes = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];
  for (const f of [...axes, unit([.71, -.6, .32]), unit([.1, -.98, .15]), unit([.7, -.2, -.1])]) {
    for (const scale of [-.82 / Math.tan(Math.PI / 3), -.5, -1.4, -5]) {
      sample(f, .32, .37, 0, { scale });
      sample(f, -.32, .37, 1, { scale });
      sample(f, .32, -.37, 1, { scale });
      for (const depth of [.04, 1.6, -3]) sample(f, .32, .37, 1, { scale, depth });
    }
  }
  for (const [i, f] of axes.entries()) {
    for (const kind of [1, 2]) {
      sample(f, -.25, .25, i === 4 ? 1 : "neighbor", { kind, scale: .82, tile: 0 });
    }
  }
  // Isolate each page in turn. Approach both sides of the cube seams and
  // corners, with exactly one page containing an asymmetric blocker.
  const cube = cases.length;
  for (const [i, f] of axes.entries()) {
    for (const kind of [1, 2]) {
      const options = { kind, scale: .82, tile: 0, radius: 0 };
      for (const [x, y] of [[.8199, .25], [.25, .8199], [.8199, .8199]]) {
        sample(f, x, y, i, options);
        sample(f, -x, y, -1, options);
        sample(f, x, -y, -1, options);
      }
    }
  }
  const endCube = cases.length;
  const forward = [0, 0, -1];
  for (let i = 0; i < 16; i++) {
    const disk = { phase: i / 16, radius: .32 };
    sample(forward, -.995, .12, 1, disk);
    sample(forward, .12, -.995, 1, disk);
    sample(forward, .31, .995, 0, disk);
    sample(forward, .995, .31, 0, disk);
    sample(forward, 0, .45, "soft", disk);
    sample(forward, -.025, .995, "rim", disk);
    sample(forward, -.06, .45, 1, { ...disk, radius: 0 });
    sample(forward, .2, .25, 0, { ...disk, depth: 2.04, radius: 0, bias: 0 });
    sample(forward, .2, .25, 1, { ...disk, depth: 2.04, radius: 0, bias: .05 });
  }
  // Sweep a receiver across a straight edge. With a circular emitter the
  // reference curve is the area of the unoccluded segment of the disk.
  const sweep = cases.length;
  const radius = .32 * 1.4 * (1 / 2 - 1 / 3);
  for (let x = -16; x <= 16; x++) {
    for (let phase = 0; phase < 16; phase++) {
      sample(unit([.35, -.7, .87]), x / 16 * radius, .45, "sweep", { phase: phase / 16, radius: .32 });
    }
  }
  await withGpuPage(async page => {
    const [filled, open, ...faces] = await page.evaluate(run, { code, inputs: cases.map(c => c.data) });
    for (const [i, { expected, data }] of cases.entries()) {
      const context = `receiver ${i} [${data}] returned ${filled[i]}, ${open[i]}`;
      if (i >= cube && i < endCube) {
        for (let face = 0; face < 6; face++) {
          assert.ok(Math.abs(faces[face][i] - (expected === face ? 0 : 1)) < .001,
            `${context}, blocked face ${face} returned ${faces[face][i]}`);
        }
        continue;
      }
      if (expected === "neighbor") {
        assert.ok(filled[i] < .001 && open[i] > .999, context);
        continue;
      }
      // The PCSS blocker search and the final PCF comparison must both be
      // independent of the depth on adjacent pages, even at the filter rim.
      assert.equal(filled[i], open[i], context);
      if (expected === "soft") assert.ok(filled[i] > .2 && filled[i] < .8, context);
      else if (expected === "rim") assert.ok(filled[i] > 0 && filled[i] < 1, context);
      else if (expected !== "sweep") assert.ok(Math.abs(filled[i] - expected) < .001, context);
    }
    for (let i = 0; i <= 32; i++) {
      const phases = open.slice(sweep + 16 * i, sweep + 16 * (i + 1));
      const x = i / 16 - 1;
      const reference = (Math.acos(x) - x * Math.sqrt(1 - x * x)) / Math.PI;
      const mean = phases.reduce((a, b) => a + b) / phases.length;
      const spread = Math.max(...phases) - Math.min(...phases);
      assert.ok(Math.abs(mean - reference) < .055, `sweep ${x} expected ${reference}, got ${mean}`);
      assert.ok(spread < .2, `sweep ${x} phase range ${spread}`);
    }
  });
});

test("shadow atlas load and scissored clears match a fresh depth render bit for bit", async () => {
  const text = await readFile(new URL("../assets/shaders/system/shadow.wesl", import.meta.url), "utf8");
  const clear = text.match(/^@vertex\s+fn clear_shadow_page\([\s\S]*?^}/m);
  assert.ok(clear);
  await withGpuPage(async page => {
    const { moved, empty, restored, stale, lost } = await page.evaluate(compareUpdates, clear[0]);
    assert.deepEqual([moved, empty, restored], [0, 0, 0]);
    // Negative controls catch missing clears and missing attachment loads.
    assert.equal(stale, 2 * 85 * 85);
    assert.equal(lost, 256 * 256 + 4 * 85 * 85);
  });
});

async function compareUpdates(clear) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const dev = await adapter.requestDevice();
  dev.pushErrorScope("validation");
  const module = dev.createShaderModule({ code: clear + `
@vertex fn blocker(@builtin(vertex_index) i: u32, @builtin(instance_index) d: u32) -> @builtin(position) vec4f {
    return vec4f(array<vec2f, 3>(vec2f(-1,-1), vec2f(-1,3), vec2f(3,-1))[i], f32(d) * .125, 1);
}` });
  const layout = dev.createBindGroupLayout({ entries: [] });
  const group = dev.createBindGroup({ layout, entries: [] });
  const format = "depth32float";
  const pipe = (entryPoint, depthCompare) => dev.createRenderPipeline({
    layout: dev.createPipelineLayout({ bindGroupLayouts: [layout] }),
    vertex: { module, entryPoint },
    depthStencil: { format, depthWriteEnabled: true, depthCompare },
  });
  const reset = pipe("clear_shadow_page", "always");
  const write = pipe("blocker", "less");
  const size = [256, 426];
  const atlas = () => dev.createTexture({
    size, format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const cached = atlas(), reference = atlas();
  // Odd pitches, a shared edge with the sun, and a tile touching the atlas bottom.
  const fixed = [[0, 0, 256, 256], [0, 256, 85, 170], [170, 256, 85, 85], [85, 341, 85, 85]];
  const dirty = [[85, 256, 85, 85], [170, 341, 85, 85]];
  const next = [[138, 256, 32, 85], [170, 342, 85, 49]];
  function render(texture, loadOp, clears, rects, depth) {
    const enc = dev.createCommandEncoder();
    const pass = enc.beginRenderPass({
      colorAttachments: [],
      depthStencilAttachment: {
        view: texture.createView(), depthLoadOp: loadOp, depthClearValue: 1, depthStoreOp: "store",
      },
    });
    for (const [pipeline, list, d] of [[reset, clears, 0], [write, rects, depth]]) {
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, group);
      for (const rect of list) {
        pass.setViewport(...rect, 0, 1);
        pass.setScissorRect(...rect);
        pass.draw(3, 1, 0, d);
      }
    }
    pass.end();
    dev.queue.submit([enc.finish()]);
  }
  async function diff() {
    const n = size[0] * size[1];
    const buf = dev.createBuffer({ size: n * 8, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
    const enc = dev.createCommandEncoder();
    for (const [i, texture] of [cached, reference].entries()) {
      enc.copyTextureToBuffer({ texture }, { buffer: buf, bytesPerRow: 4 * size[0], offset: i * n * 4 }, size);
    }
    dev.queue.submit([enc.finish()]);
    await buf.mapAsync(GPUMapMode.READ);
    const bits = new Uint32Array(buf.getMappedRange());
    let count = 0;
    for (let i = 0; i < n; i++) count += Number(bits[i] !== bits[n + i]);
    buf.destroy();
    return count;
  }
  render(cached, "clear", [], [...fixed, ...dirty], 2);
  render(reference, "clear", [], fixed, 2);
  render(reference, "load", [], next, 6);
  render(cached, "load", [], next, 6);
  const stale = await diff();
  render(cached, "load", dirty, next, 6);
  const moved = await diff();
  render(reference, "clear", [], fixed, 2);
  render(cached, "load", dirty, [], 6);
  const empty = await diff();
  render(reference, "clear", [], [...fixed, ...dirty], 2);
  render(cached, "load", dirty, dirty, 2);
  const restored = await diff();
  render(cached, "clear", dirty, dirty, 2);
  const lost = await diff();
  const error = await dev.popErrorScope();
  dev.destroy();
  if (error) throw Error(error.message);
  return { moved, empty, restored, stale, lost };
}

const probe = `
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(array<vec2f, 3>(vec2f(-1,-1), vec2f(-1,3), vec2f(3,-1))[i], 0, 1);
}
@fragment fn fs(@builtin(position) p: vec4f) -> @builtin(frag_depth) f32 {
    let xy = fract(p.xy / 128.0);
    return select(1.0, (1.0 - 0.1/2.0) / (1.0 - 0.1/10.0), xy.x >= 0.5 && xy.y < 0.5);
}
@group(0) @binding(0) var atlas: texture_depth_2d;
@group(0) @binding(1) var comparison: sampler_comparison;
@group(0) @binding(2) var<storage, read> args: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> output: array<f32>;
@compute @workgroup_size(1) fn cs(@builtin(global_invocation_id) id: vec3u) {
    let k = id.x * 3u;
    let f = args[k];
    let to = args[k + 1u];
    let param = args[k + 2u];
    var view: View;
    view.eye.w = param.z;
    let light = PunctualLight(vec4f(0,0,0,f.w), vec4f(f.xyz,10), vec4f(1,1,1,to.w), vec4f(.98,.6,param.w,0));
    output[id.x] = local_shadow(view, atlas, comparison, light, vec4f(128,.1,param.xy),
                                to.xyz, normalize(to.xyz), vec2f(100,80));
}`;

async function run({ code, inputs }) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const module = device.createShaderModule({ code });
  const raster = await device.createRenderPipelineAsync({
    layout: "auto", vertex: { module, entryPoint: "vs" }, fragment: { module, entryPoint: "fs", targets: [] },
    depthStencil: { format: "depth32float", depthWriteEnabled: true, depthCompare: "always" },
  });
  const compute = await device.createComputePipelineAsync({ layout: "auto", compute: { module, entryPoint: "cs" } });
  const view = device.createTexture({
    size: [384, 768], format: "depth32float", usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING,
  }).createView();
  const sampler = device.createSampler({ magFilter: "linear", minFilter: "linear", compare: "less-equal" });
  const data = new Float32Array(inputs.flat());
  const args = device.createBuffer({ size: data.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
  device.queue.writeBuffer(args, 0, data);
  const size = inputs.length * 4;
  const out = device.createBuffer({ size, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
  const read = device.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
  const group = device.createBindGroup({
    layout: compute.getBindGroupLayout(0),
    entries: [view, sampler, { buffer: args }, { buffer: out }].map((resource, binding) => ({ resource, binding })),
  });
  const results = [];
  for (const [tile, depthClearValue] of [[4, .955], [4, 1], ...[0, 1, 2, 3, 4, 5].map(i => [i, 1])]) {
    const encoder = device.createCommandEncoder();
    const rp = encoder.beginRenderPass({
      colorAttachments: [],
      depthStencilAttachment: { view, depthLoadOp: "clear", depthClearValue, depthStoreOp: "store" },
    });
    rp.setPipeline(raster);
    rp.setScissorRect(128 * (tile % 3), 384 + 128 * Math.floor(tile / 3), 128, 128);
    rp.draw(3);
    rp.end();
    const cp = encoder.beginComputePass();
    cp.setPipeline(compute);
    cp.setBindGroup(0, group);
    cp.dispatchWorkgroups(inputs.length);
    cp.end();
    encoder.copyBufferToBuffer(out, 0, read, 0, size);
    device.queue.submit([encoder.finish()]);
    await read.mapAsync(GPUMapMode.READ);
    results.push(Array.from(new Float32Array(read.getMappedRange())));
    read.unmap();
  }
  const error = await device.popErrorScope();
  device.destroy();
  if (error) throw Error(error.message);
  return results;
}
