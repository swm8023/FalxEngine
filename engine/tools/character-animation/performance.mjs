// Run against a served Web export with animated meshes. This script never builds the game.
// node engine/tools/character-animation/performance.mjs http://127.0.0.1:8080/ [frames]
import { chromium } from "playwright";

function installCapture() {
  if (!navigator.gpu) return;

  const errors = [];
  const commands = new WeakMap();
  const encoders = new WeakMap();
  const passes = new WeakMap();
  const groups = new WeakMap();
  const querySets = [];
  const block = 2048;
  let device, adapter, frame, nextQuery = 0;

  const requestDevice = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function (desc = {}) {
    if (desc.label !== "Falx device") return requestDevice.call(this, desc);
    const features = new Set(desc.requiredFeatures);
    if (this.features.has("timestamp-query")) features.add("timestamp-query");
    const result = await requestDevice.call(this, { ...desc, requiredFeatures: [...features] });
    const info = this.info;
    adapter = {
      vendor: info?.vendor, architecture: info?.architecture, description: info?.description,
      fallback: info?.isFallbackAdapter ?? this.isFallbackAdapter ?? null,
    };
    if (device && frame) errors.push("WebGPU device changed while sampling");
    device = result;
    result.addEventListener("uncapturederror", e => errors.push(e.error.message));
    return result;
  };

  // Keep the buffer identities even for bind groups created during warmup.
  // Binding 2 is the palette in the skinning shader, binding 3 the output.
  const createBindGroup = GPUDevice.prototype.createBindGroup;
  GPUDevice.prototype.createBindGroup = function (desc) {
    const group = createBindGroup.call(this, desc);
    if (this === device && desc.entries.length === 4) {
      const entries = Array.from(desc.entries);
      const palette = entries.find(e => e.binding === 2)?.resource.buffer;
      const output = entries.find(e => e.binding === 3)?.resource.buffer;
      if (palette && output) groups.set(group, { palette, output });
    }
    return group;
  };

  const writeBuffer = GPUQueue.prototype.writeBuffer;
  GPUQueue.prototype.writeBuffer = function (buffer, offset, data, start = 0, size) {
    if (!frame || this !== device.queue || !(buffer.usage & GPUBufferUsage.STORAGE)) {
      return writeBuffer.apply(this, arguments);
    }
    const before = performance.now();
    writeBuffer.apply(this, arguments);
    const elapsed = performance.now() - before;
    const unit = data.BYTES_PER_ELEMENT ?? 1;
    const bytes = size === undefined ? data.byteLength - start * unit : size * unit;
    const writes = frame.writes.get(buffer) ?? { bytes: 0, ms: 0 };
    writes.bytes += bytes;
    writes.ms += elapsed;
    frame.writes.set(buffer, writes);
  };

  const createEncoder = GPUDevice.prototype.createCommandEncoder;
  GPUDevice.prototype.createCommandEncoder = function (...args) {
    const encoder = createEncoder.apply(this, args);
    if (frame && this === device) encoders.set(encoder, []);
    return encoder;
  };
  const begin = GPUCommandEncoder.prototype.beginComputePass;
  GPUCommandEncoder.prototype.beginComputePass = function (desc = {}) {
    const recorded = encoders.get(this);
    if (!frame || !recorded || !/^Skinning_\d+$/.test(desc.label)) return begin.call(this, desc);
    const pass = { query: null, dispatches: 0, workgroups: 0 };
    // Never replace timestamps owned by an in-engine profiler.
    if (device.features.has("timestamp-query") && !desc.timestampWrites) {
      const index = nextQuery % block;
      if (index === 0) querySets.push(device.createQuerySet({ type: "timestamp", count: block }));
      pass.query = nextQuery;
      nextQuery += 2;
      desc = { ...desc, timestampWrites: {
        querySet: querySets.at(-1), beginningOfPassWriteIndex: index, endOfPassWriteIndex: index + 1,
      } };
    }
    const encoder = begin.call(this, desc);
    passes.set(encoder, pass);
    recorded.push(pass);
    return encoder;
  };
  const setGroup = GPUComputePassEncoder.prototype.setBindGroup;
  GPUComputePassEncoder.prototype.setBindGroup = function (index, group) {
    const pass = passes.get(this);
    if (pass && index === 0) pass.buffers = groups.get(group);
    return setGroup.apply(this, arguments);
  };
  const dispatch = GPUComputePassEncoder.prototype.dispatchWorkgroups;
  GPUComputePassEncoder.prototype.dispatchWorkgroups = function (x, y = 1, z = 1) {
    const pass = passes.get(this);
    if (pass) {
      pass.dispatches++;
      pass.workgroups += x * y * z;
    }
    return dispatch.apply(this, arguments);
  };
  const finish = GPUCommandEncoder.prototype.finish;
  GPUCommandEncoder.prototype.finish = function (...args) {
    const buffer = finish.apply(this, args);
    const recorded = encoders.get(this);
    if (recorded?.length) commands.set(buffer, recorded);
    return buffer;
  };
  const submit = GPUQueue.prototype.submit;
  GPUQueue.prototype.submit = function (buffers) {
    if (!frame || this !== device.queue) return submit.call(this, buffers);
    const list = Array.from(buffers);
    const before = performance.now();
    submit.call(this, list);
    const elapsed = performance.now() - before;
    const submitted = list.flatMap(buffer => commands.get(buffer) ?? []);
    if (submitted.length) {
      frame.submitMs += elapsed;
      frame.passes.push(...submitted);
    }
  };

  // Resolve once after the measured interval, without a CPU/GPU fence per frame.
  async function timestamps() {
    if (!nextQuery) return null;
    const size = nextQuery * 8;
    const resolve = device.createBuffer({ size, usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC });
    const read = device.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
    try {
      const encoder = device.createCommandEncoder();
      for (const [i, set] of querySets.entries()) {
        encoder.resolveQuerySet(set, 0, Math.min(block, nextQuery - i * block), resolve, i * block * 8);
      }
      encoder.copyBufferToBuffer(resolve, 0, read, 0, size);
      device.queue.submit([encoder.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      return new BigUint64Array(read.getMappedRange()).slice();
    } finally {
      read.destroy();
      resolve.destroy();
      for (const set of querySets) set.destroy();
    }
  }

  window.measureSkinning = async (frames, warmup) => {
    if (!device) throw new Error("Falx WebGPU device was not observed");
    const raf = () => new Promise(resolve => requestAnimationFrame(resolve));
    let previous;
    for (let n = 0; n < warmup; n++) previous = await raf();
    const samples = [];
    for (let n = 0; n < frames; n++) {
      frame = { writes: new Map(), passes: [], submitMs: 0 };
      const now = await raf();
      const { writes, passes, submitMs } = frame;
      frame = null;
      const sample = { rafMs: now - previous, submitMs, queries: [], dispatches: 0,
        workgroups: 0, paletteBytes: 0, paletteWriteMs: 0, deformedBytes: 0 };
      previous = now;
      for (const pass of passes) {
        if (!pass.dispatches || !pass.buffers) throw new Error("Incomplete Skinning pass recording");
        const { palette, output } = pass.buffers;
        const write = writes.get(palette);
        if (!write) throw new Error("Submitted Skinning pass lacks a palette write");
        sample.queries.push(pass.query);
        sample.dispatches += pass.dispatches;
        sample.workgroups += pass.workgroups;
        sample.deformedBytes += output.size;
        sample.paletteBytes += write.bytes;
        sample.paletteWriteMs += write.ms;
        writes.delete(palette);
      }
      samples.push(sample);
    }
    const active = samples.filter(s => s.dispatches);
    if (!active.length) throw new Error("No submitted Skinning passes. Use an animated Web export.");
    const times = await timestamps();
    await device.queue.onSubmittedWorkDone();
    if (errors.length) throw new Error(errors.join("\n"));
    let zeroDeltas = 0;
    for (const sample of active) {
      if (!times || sample.queries.includes(null)) continue;
      let ns = 0n;
      for (const i of sample.queries) {
        const delta = times[i + 1] - times[i];
        if (delta < 0n) throw new Error("Non-monotonic WebGPU timestamp pair");
        if (!delta) zeroDeltas++;
        ns += delta;
      }
      sample.gpuMs = Number(ns) / 1e6;
    }
    const stats = (rows, key) => {
      const values = rows.map(s => s[key]).sort((a, b) => a - b);
      const at = p => values[Math.ceil(p * values.length / 100) - 1];
      return { p50: at(50), p95: at(95), p99: at(99) };
    };
    const canvas = document.querySelector("canvas[data-backend*='BrowserWebGpu']");
    const timed = active.filter(s => s.gpuMs !== undefined);
    return {
      backend: canvas.dataset.backend, adapter, resolution: [canvas.width, canvas.height],
      warmup, frames, framesWithSkinning: active.length, rafIntervalMs: stats(samples, "rafMs"),
      dispatches: {
        ...stats(active, "dispatches"),
        min: Math.min(...active.map(s => s.dispatches)), max: Math.max(...active.map(s => s.dispatches)),
      },
      workgroups: stats(active, "workgroups"),
      paletteUploadBytes: stats(active, "paletteBytes"), deformedBufferBytes: stats(active, "deformedBytes"),
      cpuPaletteWriteApiMs: stats(active, "paletteWriteMs"),
      cpuSubmitApiMsIncludingOtherPasses: stats(active, "submitMs"),
      gpuSkinningPassSumMs: timed.length ? {
        ...stats(timed, "gpuMs"), mean: timed.reduce((sum, s) => sum + s.gpuMs, 0) / timed.length,
      } : null,
      timestampQuery: {
        timedFrames: timed.length, zeroDeltas,
        passPairs: timed.reduce((n, s) => n + s.queries.length, 0),
        unavailable: timed.length === active.length ? null :
          device.features.has("timestamp-query") ? "Pass timestamps already in use" : "timestamp-query unsupported",
      },
    };
  };
}

const url = process.argv[2];
const frames = Number(process.argv[3] ?? 180);
if (!url || !Number.isInteger(frames) || frames < 1 || frames > 3000) {
  throw new Error("Usage: node engine/tools/character-animation/performance.mjs <web-export-url> [frames 1..3000]");
}
const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true, chromiumSandbox: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(installCapture);
  await page.goto(url, { waitUntil: "commit" });
  await page.locator('canvas[data-backend*="BrowserWebGpu"][data-pso-warm="true"][data-assets-settled="true"]')
    .first().waitFor({ timeout: 90000 });
  const result = await page.evaluate(n => window.measureSkinning(n, 30), frames);
  if (errors.length) throw new Error(errors.join("\n"));
  console.log(JSON.stringify({ browser: browser.version(), ...result }, null, 2));
} finally {
  await browser.close();
}
