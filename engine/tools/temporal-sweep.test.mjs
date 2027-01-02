// Run the working tree's TAA on WebGPU without a prebuilt editor or a server.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { chromium } from "playwright";
import { loadWgslIncludes } from "./shader-test-utils.mjs";

test("WebGPU TAA tracks a receding highlight without erasing subpixel detail", { timeout: 90000 }, async t => {
  const source = await readFile(new URL("../assets/shaders/system/post_taa.wesl", import.meta.url), "utf8");
  const code = await loadWgslIncludes("post_common") + "\n" + source
    .replace(/^import [^;]*;/m, "")
    .replace(/^@(shader|keyword|pass)\b.*$/gm, "");
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", r => r.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    // Equal red/blue offsets around green also exercise near-zero Cg in
    // the history clip, where a jittered spoke can resemble a broad fade.
    const tints = { warm: [1.15, 1, 0.6], cool: [0.85, 1, 1.4], balanced: [0.8, 1, 1.2] };
    const cases = [[1, 96, 1], [-1, 128, 1], [1, 128, 0.25], [-1, 96, 2]];
    for (const [material, tint] of Object.entries(tints)) {
      for (const [direction, width, detailScale] of cases) {
        await t.test(`${material} receiver, direction ${direction}, ${width}x48, detail x${detailScale}`, async t => {
          const result = await page.evaluate(replay, { code, direction, width, tint, detailScale });
          t.diagnostic("Synthetic TAA, linear HDR " + JSON.stringify(result.p95));
          assert.equal(result.zeroError, 0, "reactivity 0 must match the base pipeline");
          assert.equal(result.detailError, 0, "jittered spokes, glass edge and isolated glint");
          for (const [name, value] of Object.entries(result.history)) {
            assert.ok(value > 0.01, name + " must actually retain history in the uninterrupted replay");
          }
          assert.equal(result.cutError, 0, "a camera cut must discard the previous view");
          assert.equal(result.depthError, 0, "a disoccluded surface must discard the previous depth");
          // Keep the decay limit below the old warm/cool baseline of 4.6-4.8%.
          for (const [region, limit] of Object.entries({ upper: 0.05, decay: 0.045 })) {
            const { base, full } = result.p95[region];
            assert.ok(base > 0.05, region + " must exhibit a trail before correction");
            assert.ok(full <= limit, region + " residual P95 " + full);
          }
        });
      }
    }
  } finally {
    await browser.close();
  }
});

async function replay({ code, direction, width, tint, detailScale }) {
  const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const { queue } = device;
  const module = device.createShaderModule({ code });
  const height = 48, size = [width, height], format = "rgba16float";
  const pipelines = await Promise.all([false, true].map(TAA_REACTIVE => device.createRenderPipelineAsync({
    layout: "auto", vertex: { module, entryPoint: "vertex_main" },
    fragment: { module, entryPoint: "post_taa", constants: { TAA_REACTIVE }, targets: [{ format }] },
  })));
  const usage = GPUTextureUsage;
  const texture = flags => device.createTexture({ size, format, usage: usage.TEXTURE_BINDING | flags });
  const source = texture(usage.COPY_DST), velocity = texture(usage.COPY_DST);
  const targets = [0, 1].map(() => texture(usage.RENDER_ATTACHMENT | usage.COPY_SRC));
  const depth = device.createTexture({ size, format: "depth32float", usage: usage.TEXTURE_BINDING | usage.RENDER_ATTACHMENT });
  const clear = device.createCommandEncoder();
  clear.beginRenderPass({ colorAttachments: [], depthStencilAttachment: {
    view: depth.createView(), depthLoadOp: "clear", depthStoreOp: "store", depthClearValue: 0.5,
  }}).end();
  queue.submit([clear.finish()]);
  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const params = device.createBuffer({ size: 192, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
  const groups = pipelines.map(pipeline => targets.map(history => device.createBindGroup({
    layout: pipeline.getBindGroupLayout(0),
    entries: [{ buffer: params }, sampler, source.createView(), depth.createView(), velocity.createView(), history.createView()]
      .map((resource, binding) => ({ resource, binding })),
  })));
  const bytesPerRow = width * 8, frameBytes = bytesPerRow * height;
  const frames = 24, out = device.createBuffer({
    size: frameBytes * frames, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
  });
  const pixels = new Float16Array(width * height * 4);
  function setPreviousDepth(z) {
    for (let i = 0; i < pixels.length; i += 4) pixels.set([0, 0, z, 1], i);
    queue.writeTexture({ texture: velocity }, pixels, { bytesPerRow }, size);
  }
  setPreviousDepth(1);

  // The beam moves independently of the textured receiver's zero velocity.
  // Below it, jitter spokes, a translucent edge and a subpixel highlight.
  function fill(frame, lit) {
    const jitter = [0, 0.25, -0.375, 0.375, -0.125, 0.125, -0.25, 0.0625][frame % 8];
    for (let y = 0; y < height; ++y) {
      for (let x = 0; x < width; ++x) {
        const p = x + jitter;
        let c = 0.078 + 0.0156 * Math.sin(p * 2.1 + y * 1.3) + 0.0078 * Math.cos(p * 0.81 - y * 1.8);
        if (y >= 28) {
          if (x < 32) c = 0.04 + 0.5 * Math.max(0, Math.cos(p * 1.6)) ** 8;
          else if (x < 64) c += 0.075 * Math.min(1, Math.max(0, p - 47 + y * 0.08));
          else c += 1.5 * Math.exp(-8 * ((p - 79.4) ** 2 + (y - 36) ** 2));
          c *= detailScale;
        }
        const edge = Math.min(1, Math.max(0, (y - 1) / 10));
        const remaining = frames - 1 - frame + direction * (x - width / 2) * 0.05;
        const tail = Math.max(0, remaining) * 0.006 + Math.max(0, remaining - 5) * 0.018;
        const beam = lit && y < 24 ? edge * Math.min(0.24, tail) : 0;
        const value = c + beam;
        pixels.set([tint[0] * value, tint[1] * value, tint[2] * value, 1], 4 * (y * width + x));
      }
    }
    queue.writeTexture({ texture: source }, pixels, { bytesPerRow }, size);
  }

  const cut = 12, disocclusion = 20;
  async function run(index, strength, lit, { weight = 0.9, reset = false } = {}) {
    for (let f = 0; f < frames; ++f) {
      if (reset && f === disocclusion) setPreviousDepth(2);
      if (reset && f === disocclusion + 1) setPreviousDepth(1);
      fill(f, lit);
      // TaaParams.eye, size and time. The cleared depth maps to view Z = 1.
      queue.writeBuffer(params, 128, new Float32Array([0, 0, 0, strength, width, height, 0.1, 1.9,
        1 / 60, f, Number(f > 0 && !(reset && f === cut)), weight]));
      const target = targets[f % 2];
      const cmd = device.createCommandEncoder();
      const pass = cmd.beginRenderPass({ colorAttachments: [{ view: target.createView(), loadOp: "clear", storeOp: "store" }] });
      pass.setPipeline(pipelines[index]);
      pass.setBindGroup(0, groups[index][1 - f % 2]);
      pass.draw(3);
      pass.end();
      cmd.copyTextureToBuffer({ texture: target }, { buffer: out, offset: f * frameBytes, bytesPerRow }, size);
      queue.submit([cmd.finish()]);
    }
    await out.mapAsync(GPUMapMode.READ);
    const data = new Float16Array(out.getMappedRange().slice(0));
    out.unmap();
    return data;
  }
  const base = await run(0, 0, true), off = await run(1, 0, true), full = await run(1, 1, true);
  const dark = await run(0, 0, false), correctedDark = await run(1, 1, false);
  const current = await run(1, 1, true, { weight: 0 }), currentDark = await run(1, 1, false, { weight: 0 });
  const reset = await run(1, 1, true, { reset: true });
  const error = await device.popErrorScope();
  if (error) throw Error(error.message);
  device.destroy();
  let zeroError = 0, detailError = 0, cutError = 0, depthError = 0;
  const history = { spokes: 0, glass: 0, glint: 0, cut: 0, disocclusion: 0, receiver: 0 };
  for (let i = 0; i < base.length; ++i) {
    const frame = Math.floor(i / pixels.length);
    const y = Math.floor(i / (4 * width)) % height;
    const x = Math.floor(i / 4) % width;
    const accumulated = Math.abs(full[i] - current[i]);
    if (i % 4 === 3 && full[i] !== 1) throw Error("TAA modified the stored depth");
    zeroError = Math.max(zeroError, Math.abs(base[i] - off[i]));
    if (frame === frames - 1 && y >= 9 && y < 20) {
      history.receiver = Math.max(history.receiver, accumulated);
    }
    if (y >= 31) {
      detailError = Math.max(detailError, Math.abs(full[i] - base[i]));
      const key = x < 32 ? "spokes" : x < 64 ? "glass" : "glint";
      history[key] = Math.max(history[key], accumulated);
    }
    if (frame === cut) {
      cutError = Math.max(cutError, Math.abs(reset[i] - current[i]));
      history.cut = Math.max(history.cut, accumulated);
    }
    if (frame === disocclusion) {
      depthError = Math.max(depthError, Math.abs(reset[i] - current[i]));
      history.disocclusion = Math.max(history.disocclusion, accumulated);
    }
  }
  // Synthetic grid of 59 upper and 390 interior 5x5 windows.
  // Subtract the instantaneous sweep at the same jitter phase before
  // normalizing both replays by the baseline window's peak.
  function increment(a, b, f, x, y) {
    let sum = 0;
    for (let dy = -2; dy <= 2; ++dy) {
      for (let dx = -2; dx <= 2; ++dx) {
        const i = ((f * height + y + dy) * width + x + dx) * 4;
        sum += 0.2126 * (a[i] - b[i]) + 0.7152 * (a[i + 1] - b[i + 1]) + 0.0722 * (a[i + 2] - b[i + 2]);
      }
    }
    return sum / 25;
  }
  function region(x0, y0, w, h) {
    const residuals = [[], []];
    for (let y = y0; y < y0 + h; ++y) {
      for (let x = x0; x < x0 + w; ++x) {
        let peak = 0;
        for (let f = 0; f < frames - 1; ++f) peak = Math.max(peak, increment(base, dark, f, x, y));
        if (peak < 0.15) throw Error("weak sweep peak " + peak);
        const reference = increment(current, currentDark, frames - 1, x, y);
        residuals[0].push(Math.max(0, increment(base, dark, frames - 1, x, y) - reference) / peak);
        residuals[1].push(Math.max(0, increment(full, correctedDark, frames - 1, x, y) - reference) / peak);
      }
    }
    const [b, f] = residuals.map(a => a.sort((a, b) => a - b)[Math.ceil(0.95 * a.length) - 1]);
    return { base: b, full: f };
  }
  const p95 = { upper: region(width / 2 - 30, 9, 59, 1), decay: region(width / 2 - 33, 14, 65, 6) };
  return { zeroError, detailError, cutError, depthError, history, p95 };
}
