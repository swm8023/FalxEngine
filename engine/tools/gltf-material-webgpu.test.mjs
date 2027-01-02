import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { basename, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { loadFlxShd02 } from "./shader-test-utils.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const group = join(root, "build/verification/render-gltf-material");

// Consume only the just-compiled Web library, never an installed editor bundle.
async function inputs(file) {
  const { version, shaders: [lit], wgslOf } = await loadFlxShd02(file);
  assert.equal(version, 7);
  const variants = {};
  for (const pass of ["forward", "gbuffer"]) {
    for (const glass of pass === "forward" ? [false, true] : [false]) {
      for (const mapped of [false, true]) {
        const key = (glass ? "glass" : pass) + (mapped ? "Maps" : "");
        const v = lit.variants.find(({ pass: p, values: k }) => p === pass
          && !k.USE_BASE_COLOR_MAP && k.SHADING_MODEL === (glass ? 1 : 2)
          && k.USE_TRANSMISSION === glass && k.USE_EXTENSION_MAPS === mapped);
        assert.ok(v, "missing variant " + key);
        const stage = kind => {
          const { entry } = v.stages.find(s => s.kind === kind);
          return { entryPoint: entry, code: wgslOf(v, kind) };
        };
        variants[key] = { bindings: v.bindings, vs: stage("vertex"), fs: stage("fragment") };
      }
    }
  }
  return { variants, layout: lit.layout };
}

test("StandardLit glTF gradients match untextured scalar references per pixel", async t => {
  await mkdir(group, { recursive: true });
  const dir = await mkdtemp(join(group, "pixels-"));
  const temp = ["TEMP", "TMP", "TMPDIR"].map(key => [key, process.env[key]]);
  try {
    // Playwright creates the browser profile from the parent process's temp root.
    for (const [key] of temp) process.env[key] = dir;
    execFileSync("cargo", ["test", "--release", "--locked", "-p", "falx-shader-build",
      "--test", "gltf_material", "standard_lit_web"], {
      cwd: root, env: { ...process.env, FALX_GLTF_PIXEL_FIXTURE: basename(dir) },
    });
    const fixture = await inputs(join(dir, "lit.fshader"));
    const browser = await chromium.launch({
      channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true,
    });
    try {
      const page = await browser.newPage();
      await page.route("**/*", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
      await page.goto("http://localhost/");
      const { gpu, probes, weight, roughness, untextured } = await page.evaluate(measure, fixture);
      t.diagnostic(gpu);
      for (const [label, { actual, scalar, unmapped }] of Object.entries(probes)) {
        const error = (a, b) => Math.max(...a.map((x, i) => Math.abs(x - b[i])));
        const delta = error(actual, unmapped);
        const mismatch = error(actual, scalar);
        t.diagnostic(label + " max scalar error " + mismatch + ", delta from no map " + delta);
        assert.ok(delta > 0.01, label + " must affect radiance");
        assert.ok(mismatch < 0.002, label + " channel/factor mismatch " + JSON.stringify({ actual, scalar }));
      }
      assert.deepEqual(weight, [0, 48, 96, 191]);
      assert.deepEqual(roughness, [159, 100, 60, 20]);
      assert.deepEqual(untextured.weight, Array(4).fill(191));
      assert.deepEqual(untextured.roughness, Array(4).fill(159));
    } finally {
      await browser.close();
    }
  } finally {
    for (const [key, original] of temp) {
      if (original === undefined) delete process.env[key];
      else process.env[key] = original;
    }
    await rm(dir, { recursive: true, force: true });
  }
});

async function measure({ variants, layout }) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  const { queue } = device;
  device.pushErrorScope("validation");
  const size = [4, 4];
  const format = "rgba16float";
  const buffer = (usage, data) => {
    const buffer = device.createBuffer({ usage: usage | GPUBufferUsage.COPY_DST, size: data.byteLength });
    queue.writeBuffer(buffer, 0, data);
    return { buffer };
  };
  const storage = data => buffer(GPUBufferUsage.STORAGE, data);
  const uniform = data => buffer(GPUBufferUsage.UNIFORM, data);
  const image = (pixels, dimensions = [1, 1]) => {
    const tex = device.createTexture({
      size: dimensions, format, usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
    });
    queue.writeTexture({ texture: tex }, new Float16Array(pixels),
      { bytesPerRow: dimensions[0] * 8, rowsPerImage: dimensions[1] }, dimensions);
    return tex.createView(dimensions[2] === 6 ? { dimension: "cube" } : {});
  };
  const vertices = [[-1, -1], [1, -1], [1, 1], [-1, -1], [1, 1], [-1, 1]]
    .flatMap(([x, y]) => [x, y, 0, 0, 0, 1, 1, 0, 0, 1, (x + 1) / 2, (1 - y) / 2, 0, 0,
      1, 1, 1, 1, 0, 0, 0, 0, 0, 0]);
  const quad = buffer(GPUBufferUsage.VERTEX, new Float32Array(vertices));
  const vertexLayout = {
    arrayStride: 96,
    attributes: [0, 12, 24, 40, 48, 56, 72, 88].map((offset, shaderLocation) => ({
      offset, shaderLocation, format: ["float32x3", "float32x3", "float32x4", "float32x2",
        "float32x2", "float32x4", "float32x4", "uint32x2"][shaderLocation],
    })),
  };
  const obj = new Float32Array(48);
  for (const offset of [0, 12, 24]) obj.set([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0], offset);
  new Uint32Array(obj.buffer)[19] = 2;
  obj.set([1, 1, 0, 0], 36);
  const cube = image(Array(24).fill(0), [1, 1, 6]);
  const white = image([1, 1, 1, 1]);
  const black = image([0, 0, 0, 1]);
  const linear = { magFilter: "linear", minFilter: "linear" };
  const common = {
    objects: storage(obj), light_tiles: storage(new Uint32Array(4)),
    irradiance_volume: storage(new Uint32Array(4)), user_globals: uniform(new Float32Array(64)),
    sun_cascades: uniform(new Float32Array(112)),
    shadow_sampler: device.createSampler({ compare: "less" }),
    shadow_map: device.createTexture({ size: [1, 1], format: "depth32float",
      usage: GPUTextureUsage.TEXTURE_BINDING }).createView(),
    irradiance_map: cube, prefilter_map: cube, screen_ao: white, screen_ssr: black,
    brdf_lut: image([0.9, 0.05, 0, 1]), lightmap: black,
    ibl_sampler: device.createSampler(linear),
    sampler_linear_repeat: device.createSampler({ ...linear, addressModeU: "repeat", addressModeV: "repeat" }),
    planar_color: image(Array(64).fill(1), size),
    coat_map: white, coat_roughness_map: white, transmission_map: white, thickness_map: white,
  };
  const red = [0, 0.25, 0.5, 1];
  const green = [1, 0.625, 0.375, 0.125];
  // Wrong channels get non-neutral constants, so a channel mixup cannot pass as white.
  const rMap = image(red.flatMap(r => [r, 0.75, 0.25, 0.5]), [4, 1]);
  const gMap = image(green.flatMap(g => [0.25, g, 0.75, 0.5]), [4, 1]);
  const target = format => device.createTexture({ size, format,
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC });
  const color = [target(format)];
  const mrt = [null, null, null, target("rgba8unorm"), target("rgba8unorm")];
  const pipelines = {};
  for (const [key, { vs, fs, bindings }] of Object.entries(variants)) {
    const stage = ({ code, entryPoint }) => ({ module: device.createShaderModule({ code }), entryPoint });
    const targets = (key.startsWith("gbuffer") ? mrt : color).map(tex => tex && ({ format: tex.format }));
    const pipeline = await device.createRenderPipelineAsync({
      layout: "auto", vertex: { ...stage(vs), buffers: [vertexLayout] }, fragment: { ...stage(fs), targets },
    });
    const meta = bindings.find(b => b.name === "view");
    const view = new Float32Array(meta.minimum_size / 4);
    const fields = {
      view_projection: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, -1, 0, 0, 0.5, 1],
      eye: [0, 0, 10, 0], light_direction: [0.35, 0, 0.93675, 0],
      light_color: key.startsWith("glass") ? [0, 0, 0, 0] : [2, 2, 2, 0],
      ibl_ambient: [0, 0, 0, 1], env_params: [0, 1, 1, 0], reflection: [0.1, 10, 5, 0],
    };
    for (const [name, value] of Object.entries(fields)) {
      view.set(value, meta.fields.find(f => f.name === name).offset / 4);
    }
    pipelines[key] = { pipeline, bindings, view: uniform(view) };
  }

  const base = {
    base_color: [1, 1, 1, 1], metallic: 0, roughness: 0.5, ior: 1.5,
    coat_weight: 0.75, coat_roughness: 0.625, transmission: 0.875,
    optics_params: [0.125, 1, 0, 0], attenuation_color: [0.01, 0.25, 1, 1],
  };
  async function draw(key, textures = {}, overrides = {}) {
    const { pipeline, bindings, view } = pipelines[key];
    const values = { ...base, ...overrides };
    // Isolate coat highlights from the attenuated diffuse lobe.
    if (key.startsWith("forward")) values.base_color = [0, 0, 0, 1];
    const heap = new Float32Array(layout.stride_bytes / 4);
    for (const p of layout.params) {
      new Uint8Array(heap.buffer).set(p.default_bytes, p.offset);
      if (p.name in values) heap.set([].concat(values[p.name]), p.offset / 4);
    }
    const resources = { ...common, view, material_heap: storage(heap), ...textures };
    const targets = key.startsWith("gbuffer") ? mrt : color;
    const enc = device.createCommandEncoder();
    const pass = enc.beginRenderPass({
      colorAttachments: targets.map(tex => tex && ({
        view: tex.createView(), loadOp: "clear", clearValue: [0, 0, 0, 0], storeOp: "store",
      })),
    });
    pass.setPipeline(pipeline);
    for (const group of [0, 1, 2]) {
      const entries = bindings.filter(b => b.group === group).map(({ name, binding }) => {
        if (!(name in resources)) throw Error("missing binding " + name);
        return { binding, resource: resources[name] };
      });
      pass.setBindGroup(group, device.createBindGroup({ layout: pipeline.getBindGroupLayout(group), entries }));
    }
    pass.setVertexBuffer(0, quad.buffer);
    pass.draw(6);
    pass.end();
    const readback = device.createBuffer({ size: 512, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
    targets.filter(Boolean).forEach((texture, i) => enc.copyTextureToBuffer(
      { texture, origin: [0, 2] }, { buffer: readback, offset: i * 256, bytesPerRow: 256 }, [4, 1]));
    queue.submit([enc.finish()]);
    await readback.mapAsync(GPUMapMode.READ);
    const data = readback.getMappedRange();
    const channel = (array, k) => red.map((_, i) => array[4 * i + k]);
    const pixels = targets === mrt ? {
      weight: channel(new Uint8Array(data), 2), roughness: channel(new Uint8Array(data, 256), 0),
    } : channel(new Float16Array(data), 0);
    readback.unmap();
    readback.destroy();
    resources.material_heap.buffer.destroy();
    return pixels;
  }

  const probes = {};
  for (const [pass, name, map, samples, factor] of [
    ["forward", "coat_map", rMap, red, x => ({ coat_weight: base.coat_weight * x })],
    ["forward", "coat_roughness_map", gMap, green, x => ({ coat_roughness: base.coat_roughness * x })],
    ["glass", "transmission_map", rMap, red, x => ({ transmission: base.transmission * x })],
    ["glass", "thickness_map", gMap, green, x => ({ optics_params: [base.optics_params[0] * x, 1, 0, 0] })],
  ]) {
    const actual = await draw(pass + "Maps", { [name]: map });
    const unmapped = await draw(pass);
    const scalar = [];
    for (const [i, x] of samples.entries()) scalar.push((await draw(pass, {}, factor(x)))[i]);
    probes[name] = { actual, scalar, unmapped };
  }
  const channels = await draw("gbufferMaps", { coat_map: rMap, coat_roughness_map: gMap });
  const untextured = await draw("gbuffer");
  const error = await device.popErrorScope();
  device.destroy();
  if (error) throw Error(error.message);
  return { gpu: adapter.info.architecture, probes, untextured, ...channels };
}
