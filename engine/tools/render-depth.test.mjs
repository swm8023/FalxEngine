// node --test engine/tools/render-depth.test.mjs
// Device probe only. The runtime's volume_post_depth_fallback test covers
// mismatched format support and recovery without requiring a specific adapter.
import assert from "node:assert/strict";
import test from "node:test";
import { chromium } from "playwright";

test("WebGPU can sample scene and shadow depth after rendering", { timeout: 60000 }, async t => {
  const browser = await chromium.launch({
    channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
    headless: true,
  });
  try {
    const page = await browser.newPage();
    await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: "<html></html>" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(async () => {
      const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
      if (!adapter) throw Error("WebGPU adapter required");
      const limits = adapter.limits;
      const mrt = limits.maxColorAttachments >= 5 && limits.maxColorAttachmentBytesPerSample >= 40
        && limits.maxSampledTexturesPerShaderStage >= 16;
      const packed = adapter.features.has("rg11b10ufloat-renderable");
      const device = await adapter.requestDevice({
        requiredFeatures: packed ? ["rg11b10ufloat-renderable"] : [],
        requiredLimits: mrt ? { maxColorAttachmentBytesPerSample: 40 } : {},
      });
      device.pushErrorScope("validation");
      const formats = [packed ? "rg11b10ufloat" : "rgba16float"];
      if (mrt) formats.push("rgb10a2unorm", "rgba8unorm-srgb", "rgba8unorm", "rgba8unorm");
      const texture = format => device.createTexture({
        size: [4, 4], format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING,
      });
      const commands = device.createCommandEncoder();
      const scene = texture("depth24plus-stencil8");
      const shadow = texture("depth32float");
      commands.beginRenderPass({
        colorAttachments: formats.map(format => ({
          view: texture(format).createView(), loadOp: "clear", clearValue: [0, 0, 0, 1], storeOp: "store",
        })),
        depthStencilAttachment: {
          view: scene.createView(), depthLoadOp: "clear", depthClearValue: 0.25, depthStoreOp: "store",
          stencilLoadOp: "clear", stencilClearValue: 0, stencilStoreOp: "discard",
        },
      }).end();
      commands.beginRenderPass({
        colorAttachments: [],
        depthStencilAttachment: {
          view: shadow.createView(), depthLoadOp: "clear", depthClearValue: 0.75, depthStoreOp: "store",
        },
      }).end();
      const module = device.createShaderModule({ code: `
        @group(0) @binding(0) var scene: texture_depth_2d;
        @group(0) @binding(1) var shadow: texture_depth_2d;
        @group(0) @binding(2) var<storage, read_write> values: vec2f;
        @compute @workgroup_size(1) fn main() {
          values = vec2f(textureLoad(scene, vec2i(1), 0), textureLoad(shadow, vec2i(1), 0));
        }` });
      const pipeline = await device.createComputePipelineAsync({ layout: "auto", compute: { module } });
      const output = device.createBuffer({ size: 8, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      const read = device.createBuffer({ size: 8, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
      const pass = commands.beginComputePass();
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, device.createBindGroup({
        layout: pipeline.getBindGroupLayout(0),
        entries: [
          { binding: 0, resource: scene.createView({ aspect: "depth-only" }) },
          { binding: 1, resource: shadow.createView() },
          { binding: 2, resource: { buffer: output } },
        ],
      }));
      pass.dispatchWorkgroups(1);
      pass.end();
      commands.copyBufferToBuffer(output, 0, read, 0, 8);
      device.queue.submit([commands.finish()]);
      const error = await device.popErrorScope();
      if (error) throw Error(error.message);
      await read.mapAsync(GPUMapMode.READ);
      const [sceneDepth, shadowDepth] = new Float32Array(read.getMappedRange());
      read.unmap();
      device.destroy();
      return {
        vendor: adapter.info.vendor, architecture: adapter.info.architecture,
        fallback: adapter.info.isFallbackAdapter, colorBytes: limits.maxColorAttachmentBytesPerSample,
        formats, sceneDepth, shadowDepth,
      };
    });
    t.diagnostic(JSON.stringify(result));
    assert.ok(Math.abs(result.sceneDepth - 0.25) < 1e-6, "D24S8 depth readback");
    assert.ok(Math.abs(result.shadowDepth - 0.75) < 1e-6, "D32F depth readback");
  } finally {
    await browser.close();
  }
});
