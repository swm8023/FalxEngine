// Validate the exact portable WGSL routines independently of the editor.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { chromium } from "playwright";

test("WebGPU local reflection boxes project, blend, filter and guard their storage range", async () => {
  const include = async name => (await readFile(new URL("../assets/shaders/include/" + name + ".wesl", import.meta.url), "utf8"))
    .replace(/\bpublic\s+/g, "").replace(/^import [^;]*;/gm, "");
  const shader = await include("irradiance_volume") + "\n" + await include("reflection_probes") + `
    @group(0) @binding(0) var<storage, read_write> results: array<vec4<f32>>;
    @compute @workgroup_size(1)
    fn main(@builtin(global_invocation_id) id: vec3<u32>) {
        let i = id.x;
        let x = array<f32, 10>(-1.0, 0.0, -1.5, -2.75, -3.01, -1.0, -1.0, -1.0, -1.0, -1.0)[i];
        let world = vec3<f32>(x, 0.0, 0.0);
        var ray = vec3<f32>(0.0, 0.0, 1.0);
        if (i == 3u) { ray = vec3<f32>(1.0, 0.0, 0.0); }
        if (i == 5u) { ray = vec3<f32>(1e-8, 1.0, 0.0); }
        if (i == 6u || i == 7u) { ray = vec3<f32>(select(-1e-6, 1e-6, i == 6u), 0.0, -1.0); }
        let roughness = array<f32, 10>(0.0, 0.25, 1.0, 0.0, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0)[i];
        let offset = select(select(5u, 0u, i == 8u), 999999u, i == 9u);
        let blend = array<f32, 10>(.5, 1.0, 0.0, .25, .5, .125, 0.0, 0.0, 1.0, 1.0)[i];
        let probes = choose_reflections(offset, world, blend);
        let c = local_radiance(probes, world, ray, roughness, vec3<f32>(7.0, 8.0, 9.0));
        results[i] = vec4<f32>(c, probes.coverage);
    }
  `;
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    const values = await page.evaluate(async code => {
      const adapter = await navigator.gpu?.requestAdapter();
      if (!adapter) throw Error("WebGPU adapter required");
      const device = await adapter.requestDevice();
      device.pushErrorScope("validation");
      const pipeline = await device.createComputePipelineAsync({
        layout: "auto", compute: { module: device.createShaderModule({ code }), entryPoint: "main" },
      });
      // Two 16x16 probes, three independently padded mip levels per probe.
      const words = new Uint32Array((5 + 1 + 2 * (3 + 230)) * 4);
      words.set([2, 16, 230, 2], 5 * 4);
      const desc = new Float32Array(words.buffer, 6 * 16, 24);
      desc.set([-1, 0, 0, 1, -3, -1, -1, .5, 1, 1, 1, 1]);
      desc.set([1, 0, 0, 1, -1, -1, -1, .5, 3, 1, 1, 1], 12);
      const texels = new Float16Array(words.buffer, 12 * 16);
      let k = 0;
      for (const red of [1, 3]) {
        for (const [level, size] of [16, 8, 4].entries()) {
          for (let y = -1; y <= size; y++) {
            for (let x = -1; x <= size; x++) {
              let u = Math.max(0, Math.min(size - 1, x));
              if (y < 0 || y >= size) u = size - 1 - u;
              texels.set([red, (u + .5) / size, .5 * level, 1], k);
              k += 4;
            }
          }
        }
      }
      if (k !== texels.length) throw Error("Fixture stride mismatch");
      const states = new Uint32Array(words.length + 2 * 230 * 4);
      states.set(words);
      const alternate = new Float16Array(states.buffer, words.byteLength);
      alternate.set(texels.map(x => .25 * x));
      const buffer = device.createBuffer({ size: states.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
      device.queue.writeBuffer(buffer, 0, states);
      const size = 10 * 16;
      const output = device.createBuffer({ size, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      const readback = device.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
      async function run(bytes) {
        const group = device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries: [
          { binding: 0, resource: { buffer: output } }, { binding: 22, resource: { buffer, size: bytes } },
        ] });
        const encoder = device.createCommandEncoder();
        const pass = encoder.beginComputePass();
        pass.setPipeline(pipeline);
        pass.setBindGroup(0, group);
        pass.dispatchWorkgroups(10);
        pass.end();
        encoder.copyBufferToBuffer(output, 0, readback, 0, size);
        device.queue.submit([encoder.finish()]);
        await readback.mapAsync(GPUMapMode.READ);
        const result = Array.from(new Float32Array(readback.getMappedRange()));
        readback.unmap();
        return result;
      }
      const valid = await run(words.byteLength);
      const truncated = await run(words.byteLength - 16);
      const dual = await run(states.byteLength);
      const dualShort = await run(states.byteLength - 16);
      async function influence(left, right) {
        desc[11] = left;
        desc[23] = right;
        device.queue.writeBuffer(buffer, 0, words);
        return run(words.byteLength);
      }
      const half = await influence(.5, .5);
      const mixed = await influence(.5, 1);
      const disabled = await influence(0, 0);
      const error = await device.popErrorScope();
      device.destroy();
      if (error) throw Error(error.message);
      return { valid, truncated, dual, dualShort, half, mixed, disabled };
    }, shader);
    function near(data, index, expected) {
      const actual = data.slice(index * 4, index * 4 + 4);
      assert.ok(expected.every((v, j) => Math.abs(v - actual[j]) < 1e-4), "case " + index + ": " + actual + " vs " + expected);
    }
    near(values.valid, 0, [1, .5, 0, 1]);
    near(values.valid, 1, [2, .5, .25, 1]);
    near(values.valid, 2, [1, 1 / 3, 1, 1]);
    near(values.valid, 3, [4, (8 + 15.5 / 16) / 2, 4.5, .5]);
    for (const i of [4, 8, 9]) near(values.valid, i, [7, 8, 9, 0]);
    for (const i of [5, 6, 7]) near(values.valid, i, [1, .5, 0, 1]);
    // A pair of overlapping half-strength boxes keeps half the sky.
    near(values.half, 0, [4, 4.25, 4.5, .5]);
    near(values.half, 1, [4.5, 4.25, 4.625, .5]);
    near(values.half, 3, [5.5, 6 + 15.5 / 64, 6.75, .25]);
    // Offset centres project to u=.75 and .25. Their 1:2 weight also
    // shifts the green ramp to 5/12 before blending with the sky.
    near(values.mixed, 1, [28 / 9, 121 / 72, 41 / 24, 5 / 6]);
    near(values.dual, 0, [.625, .3125, 0, 1]);
    near(values.dual, 1, [.5, .125, .0625, 1]);
    near(values.dual, 2, [1, 1 / 3, 1, 1]);
    near(values.dual, 3, [(7 + .8125) / 2, (8 + .8125 * 15.5 / 16) / 2, 4.5, .5]);
    assert.deepEqual(values.dualShort, values.valid);
    for (let i = 0; i < 10; i++) {
      near(values.truncated, i, [7, 8, 9, 0]);
      near(values.disabled, i, [7, 8, 9, 0]);
    }
  } finally {
    await browser.close();
  }
});
