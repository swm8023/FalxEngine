// node --test engine/tools/temporal-response.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { chromium } from "playwright";
import { loadTemporalShaders } from "./temporal-shader-fixture.mjs";

// A cold build or a busy Cargo lock should not consume the browser timeout.
const { variants, wgslOf } = await loadTemporalShaders();

test("WebGPU TAA removes coherent bright history while preserving isolated highlights and depth", { timeout: 90000 }, async t => {
  const passes = [false, true].map(enabled => {
    const matches = variants.filter(v => v.shaderName === "PostTaa" && v.role === "post_taa"
      && v.values.TAA_REACTIVE === enabled);
    assert.equal(matches.length, 1, "expected one TAA_REACTIVE=" + enabled + " variant");
    const [variant] = matches;
    return {
      vs: wgslOf(variant, "vertex"), fs: wgslOf(variant, "fragment"),
      stages: variant.stages, bindings: variant.bindings,
    };
  });
  assert.notEqual(passes[0].fs, passes[1].fs);
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", r => r.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(measure, passes);
    t.diagnostic("TAA center " + JSON.stringify(result));
    const [old, off, half, full] = result.fade;
    assert.ok(old > 0.057 && Math.abs(old - off) < 0.0001);
    assert.ok(off > half && half > full && Math.abs(full - 0.055) < 0.001);
    for (const [name, [a, b]] of Object.entries(result.guards)) {
      assert.ok(Math.abs(a - b) < 0.0001, name + " changed: " + [a, b]);
    }
    for (const name of ["cut", "depth-cut", "no-history"]) {
      assert.equal(result.guards[name][1], result.guards["no-history"][0], name);
    }
    assert.ok(result.guards["steady-corner"][1] > 0.059, "keep valid history below the peak");
    assert.ok(result.depth.every(z => Math.abs(z - 1) < 0.001));
  } finally {
    await browser.close();
  }
});

async function measure(passes) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const queue = device.queue;
  const size = [17, 13], format = "rgba16float";
  const usage = GPUTextureUsage;
  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const depth = device.createTexture({ size, format: "depth32float", usage: usage.TEXTURE_BINDING | usage.RENDER_ATTACHMENT });
  const clear = device.createCommandEncoder();
  clear.beginRenderPass({ colorAttachments: [], depthStencilAttachment: {
    view: depth.createView(), depthLoadOp: "clear", depthStoreOp: "store", depthClearValue: 0.5,
  }}).end();
  queue.submit([clear.finish()]);
  const pipelines = await Promise.all(passes.map(async ({ vs, fs, stages }) => {
    const stage = (kind, code) => ({ module: device.createShaderModule({ code }), entryPoint: stages.find(s => s.kind === kind).entry });
    return device.createRenderPipelineAsync({ layout: "auto", vertex: stage("vertex", vs),
      fragment: { ...stage("fragment", fs), targets: [{ format }] } });
  }));
  function image(fill) {
    const t = device.createTexture({ size, format, usage: usage.TEXTURE_BINDING | usage.COPY_DST });
    const pixels = new Float16Array(size[0] * size[1] * 4);
    for (let i = 0; i < pixels.length / 4; ++i) {
      pixels.set(fill(i % size[0] - 8, Math.floor(i / size[0]) - 6), i * 4);
    }
    queue.writeTexture({ texture: t }, pixels, { bytesPerRow: size[0] * 8 }, size);
    return t.createView();
  }
  const checker = contrast => image((x, y) => {
    const c = !x && !y ? 0.055 : 0.055 + (((x + y) & 1) ? -contrast : contrast);
    return [c, c, c, 1];
  });
  const normal = checker(0.008), textured = checker(0.012);
  const z = [];
  async function pixel(index, strength, kind = "") {
    const src = kind === "steady-corner" ? textured : normal;
    const history = image((x, y) => {
      // The old center is below the textured peak. Three fading quadrants
      // must not relax that peak while the fourth stays at the current mean.
      if (kind === "steady-corner" && !x && !y) return [0.061, 0.061, 0.061, 1];
      const unsupported = (kind === "isolated" && (x || y)) || (kind === "one-side" && x < 0)
        || (kind === "steady-corner" && x < 0 && y < 0);
      const c = kind === "rising" ? 0.020 : unsupported ? 0.055 : 0.092;
      const d = kind === "depth-cut" || (kind === "boundary" && x > 0) ? 2 : 1;
      return [c, c, c, d];
    });
    const velocity = image(() => [kind === "fast" ? 0.37 : 0, 0, 1, 1]);
    const inputs = { src, history, velocity, post_sampler: sampler, depth_tex: depth.createView() };
    const options = {
      size: [...size, 0.1, 1.9], eye: [0, 0, 0, strength],
      time: [1 / 60, 4, kind === "cut" ? 0 : 1, kind === "no-history" ? 0 : 0.9],
    };
    const entries = passes[index].bindings.map(({ binding, name, fields, minimum_size }) => {
      if (name !== "params") return { binding, resource: inputs[name] };
      const buffer = device.createBuffer({ size: minimum_size, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
      const data = new Float32Array(minimum_size / 4);
      for (const field of fields) data.set(options[field.name] ?? [], field.offset / 4);
      queue.writeBuffer(buffer, 0, data);
      return { binding, resource: { buffer } };
    });
    const target = device.createTexture({ size, format, usage: usage.RENDER_ATTACHMENT | usage.COPY_SRC });
    const cmd = device.createCommandEncoder();
    const pass = cmd.beginRenderPass({ colorAttachments: [{ view: target.createView(), loadOp: "clear", storeOp: "store" }] });
    const pipeline = pipelines[index];
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries }));
    pass.draw(3);
    pass.end();
    const out = device.createBuffer({ size: 8, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    cmd.copyTextureToBuffer({ texture: target, origin: [8, 6] }, { buffer: out }, [1, 1]);
    queue.submit([cmd.finish()]);
    await out.mapAsync(GPUMapMode.READ);
    const rgba = new Float16Array(out.getMappedRange().slice(0));
    out.destroy();
    z.push(rgba[3]);
    return rgba[0];
  }
  const fade = [await pixel(0, 1), await pixel(1, 0), await pixel(1, 0.5), await pixel(1, 1)];
  const guards = {};
  for (const key of ["isolated", "one-side", "steady-corner", "rising", "boundary", "depth-cut", "cut", "fast", "no-history"]) {
    guards[key] = [await pixel(0, 1, key), await pixel(1, 1, key)];
  }
  const error = await device.popErrorScope();
  if (error) throw Error(error.message);
  device.destroy();
  return { fade, guards, depth: z };
}
