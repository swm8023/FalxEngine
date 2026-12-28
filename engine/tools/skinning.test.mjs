// Run after building the Web editor, with node --test engine/tools/skinning.test.mjs.
import test from "node:test";
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { loadFlxShd02 } from "./shader-test-utils.mjs";

test("GPU skinning preserves vertex attributes and isolates two poses", async () => {
  const library = await loadFlxShd02("dist/editor/shaders.fshader");
  const variant = library.variants.find(v => v.role === "skinning" && Object.keys(v.values).length === 0);
  assert.ok(variant, "default skinning variant must exist in FLXSHD02");
  const code = library.wgslOf(variant, "compute");
  const entryPoint = variant.stages.find(s => s.kind === "compute")?.entry;
  assert.ok(code && entryPoint, "skinning must provide compute WGSL and an entry point");
  const browser = await chromium.launch({
    channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
    headless: true,
  });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", (r) =>
      r.fulfill({ body: "<html></html>", contentType: "text/html" })
    );
    await page.goto("http://localhost/");
    const result = await page.evaluate(async ({ code, entryPoint }) => {
      const adapter = await navigator.gpu?.requestAdapter();
      if (!adapter) throw Error("WebGPU adapter required");
      const device = await adapter.requestDevice();
      const module = device.createShaderModule({ code });
      const errors = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
      if (errors.length) throw Error(errors.map(m =>
        `skinning ${entryPoint}:${m.lineNum}:${m.linePos} ${m.message}`).join("\n"));
      const pipeline = await device.createComputePipelineAsync({
        layout: "auto",
        compute: { module, entryPoint },
      });
      function make(data) {
        const buffer = device.createBuffer({
          size: data.byteLength,
          usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
        });
        device.queue.writeBuffer(buffer, 0, data);
        return buffer;
      }
      const vertex = make(
        new Float32Array([1, 0, 0, 0, 1, 0, 1, 0, 0, -1, ...Array.from({ length: 12 }, (_, i) => i / 16)])
      );
      const single = new Float32Array([0, 0, 0, 0, 0.25, 0.75, 0, 0]);
      new Uint32Array(single.buffer)[1] = 1;
      const multiple = new Float32Array([0, 0, 0, 0, 0.25, 0, 0, 0, 0, 0, 0, 0, 0.75, 0, 0, 0]);
      new Uint32Array(multiple.buffer)[8] = 1;
      const encoder = device.createCommandEncoder();
      const read = device.createBuffer({
        size: 176,
        usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
      });
      for (const i of [0, 1]) {
        const influences = make(i ? multiple : single);
        const matrices = make(
          new Float32Array([
            1,
            0,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            1,
            0,
            1,
            0,
            0,
            -1,
            0,
            0,
            0,
            0,
            0,
            1,
            0,
            4 * i,
            0,
            0,
            1,
          ])
        );
        const output = device.createBuffer({
          size: 88,
          usage: GPUBufferUsage.STORAGE | GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_SRC,
        });
        const group = device.createBindGroup({
          layout: pipeline.getBindGroupLayout(0),
          entries: [vertex, influences, matrices, output].map((buffer, binding) => ({
            binding,
            resource: { buffer },
          })),
        });
        const pass = encoder.beginComputePass();
        pass.setPipeline(pipeline);
        pass.setBindGroup(0, group);
        pass.dispatchWorkgroups(1);
        pass.end();
        encoder.copyBufferToBuffer(output, 0, read, i * 88, 88);
      }
      device.queue.submit([encoder.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      return [...new Float32Array(read.getMappedRange())];
    }, { code, entryPoint });
    for (const i of [0, 1]) {
      const expected = [
        0.25 + i * 3,
        0.75,
        0,
        -3 / Math.sqrt(10),
        1 / Math.sqrt(10),
        0,
        1 / Math.sqrt(10),
        3 / Math.sqrt(10),
        0,
        -1,
        ...Array.from({ length: 12 }, (_, j) => j / 16),
      ];
      expected.forEach((x, j) => assert.ok(Math.abs(x - result[i * 22 + j]) < 1e-5, JSON.stringify(result)));
    }
  } finally {
    await browser.close();
  }
});
