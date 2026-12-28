// Run with node --test engine/tools/irradiance.test.mjs. Exercise the actual
// lighting include without requiring a pre-built editor shader library.
import assert from "node:assert/strict";
import { loadWgslIncludes, VIEW_BYTES } from "./shader-test-utils.mjs";
import test from "node:test";
import { chromium } from "playwright";

test("WebGPU irradiance volume interpolates E/pi, respects walls and falls back", async () => {
  const shader = await loadWgslIncludes("scene_common", "irradiance_volume") + `
    @group(0) @binding(1) var<storage, read_write> values: array<vec4<f32>>;
    @compute @workgroup_size(1)
    fn main(@builtin(global_invocation_id) id: vec3<u32>) {
        let x = array<f32, 4>(0.5, 0.125, -0.1, 0.5)[id.x];
        let n = normalize(vec3<f32>(1.0, select(0.0, 1.0, id.x == 3u), 0.0));
        // Test both temporal directions, with and without a reflection tail.
        let blend = array<f32, 4>(1.0, 0.5, 0.25, 0.0)[id.x];
        let atlas = select(0u, 99u, arrayLength(&irradiance_volume) == 100u);
        let s = sample_irradiance_volume(vec3<f32>(x, 0.5, 0.5), n, n, atlas, blend);
        values[id.x * 2u] = vec4<f32>(s.front, s.confidence);
        values[id.x * 2u + 1u] = vec4<f32>(s.back, 0.0);
    }
  `;
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(async ({ code, viewBytes }) => {
      const adapter = await navigator.gpu?.requestAdapter();
      if (!adapter) throw Error("WebGPU adapter required");
      const device = await adapter.requestDevice();
      device.pushErrorScope("validation");
      const pipeline = await device.createComputePipelineAsync({
        layout: "auto", compute: { module: device.createShaderModule({ code }), entryPoint: "main" },
      });
      const size = 8 * 16;
      const output = device.createBuffer({ size, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      const readback = device.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
      const view = device.createBuffer({ size: viewBytes, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
      async function run(mode) {
        const uniforms = new ArrayBuffer(viewBytes);
        if (mode === "dualOccluded") {
          // Include samples at x=.5 exactly on the hard +X face.
          new Uint32Array(uniforms, 3136, 4).set([1, 2]);
          new Float32Array(uniforms, 3152, 20).set([
            1, 0, 0, .5, 0, 1, 0, 0, 0, 0, 1, 0,
            0, 0, 0, 0, 0, 0, 0, .375,
          ]);
        }
        device.queue.writeBuffer(view, 0, uniforms);
        const grid = mode === "legacy" ? [0, 0, 0, 0] : [0, 0, 0, 1, 1, 1, 1, .25, 2, 2, 2, 0];
        for (let i = 0; mode !== "legacy" && i < 8; ++i) {
          for (let face = 0; face < 6; ++face) {
            const x = i & 1, y = i >> 1 & 1, z = i >> 2;
            const r = 2 + 4 * x + (face === 0 ? 1 : face === 1 ? -1 : 0);
            const wall = mode === "wall" && x && face === 1;
            grid.push(r, 1 + y, .5 + z, mode === "invalid" ? 0 : wall ? .2 : 2);
          }
        }
        if (mode.startsWith("dual")) {
          grid.push(...grid.slice(12).map((v, i) => i % 4 === 3 ? v : v * .25));
          if (mode === "dualAtlas") grid.push(0, 0, 0, 0);
          if (mode === "dualShort") grid.length -= 4;
        }
        const bytes = new Float32Array(grid);
        const probes = device.createBuffer({ size: bytes.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
        device.queue.writeBuffer(probes, 0, bytes);
        const group = device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries: [
          { binding: 0, resource: { buffer: view } }, { binding: 1, resource: { buffer: output } },
          { binding: 22, resource: { buffer: probes } },
        ] });
        const encoder = device.createCommandEncoder();
        const pass = encoder.beginComputePass();
        pass.setPipeline(pipeline);
        pass.setBindGroup(0, group);
        pass.dispatchWorkgroups(4);
        pass.end();
        encoder.copyBufferToBuffer(output, 0, readback, 0, size);
        device.queue.submit([encoder.finish()]);
        await readback.mapAsync(GPUMapMode.READ);
        const values = Array.from(new Float32Array(readback.getMappedRange()));
        readback.unmap();
        probes.destroy();
        return values;
      }
      const results = {};
      for (const mode of ["open", "wall", "invalid", "legacy", "dual", "dualOccluded", "dualAtlas", "dualShort"]) {
        results[mode] = await run(mode);
      }
      const error = await device.popErrorScope();
      device.destroy();
      if (error) throw Error(error.message);
      return results;
    }, { code: shader, viewBytes: VIEW_BYTES });
    const close = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-4, `${actual} != ${expected}`);
    [5, 1.5, 1, 1, 3, 1.5, 1, 0].forEach((value, i) => close(result.open[i], value));
    close(result.open[11], .5);
    close(result.open[19], 0);
    close(result.open[24], 4 + Math.SQRT1_2);
    close(result.wall[0], 3);
    close(result.wall[4], 1);
    close(result.wall[3], 1);
    for (const value of [...result.invalid, ...result.legacy]) close(value, 0);
    for (const [i, v] of result.open.entries()) {
      const factor = i % 4 === 3 ? 1 : [.25, .625, .8125, 1][Math.floor(i / 8)];
      close(result.dual[i], v * factor);
      close(result.dualOccluded[i], v * factor * (i % 4 === 3 ? 1 : .625));
      close(result.dualAtlas[i], v * factor);
      close(result.dualShort[i], v);
    }
  } finally {
    await browser.close();
  }
});
