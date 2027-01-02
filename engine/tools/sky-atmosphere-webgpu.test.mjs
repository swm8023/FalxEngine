// Working-tree shader test. The browser supplies camera uniforms and two opaque
// patches. The actual LUTs, sky, aerial perspective and tone map are Falx passes.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { chromium } from "playwright";
import { loadWgslIncludes } from "./shader-test-utils.mjs";

async function sources() {
  const base = new URL("../assets/shaders/system/", import.meta.url);
  const read = name => readFile(new URL(name, base), "utf8");
  const manifest = await read("sky-atmosphere.shader.toml");
  const file = manifest.match(/^source\s*=\s*"([^"]+)"/m)?.[1];
  assert.ok(file, "sky manifest needs a source");
  const sky = await read(file);
  const entries = [...sky.matchAll(/^@pass\(role\((\w+)\), vertex\((\w+)\).*\s+@fragment\s+fn (\w+)\(/gm)];
  assert.equal(entries.length, 5);
  for (const [, role, vertex, fragment] of entries) {
    assert.equal(fragment, role);
    assert.equal(vertex, role === "sky_background" ? "vertex_far" : "vertex_main");
  }
  const post = await loadWgslIncludes("post_common");
  const shading = await loadWgslIncludes("shading");
  const aces = shading.match(/fn aces_filmic\([\s\S]*?\n\}/)?.[0];
  assert.ok(aces, "missing ACES function");
  // Only remove the WESL module and pass metadata. No generated editor assets.
  const wgsl = text => text.replace(/^import [^;]*;|^@(?:shader|pass|keyword)\b.*$/gm, "");
  return {
    sky: [post, wgsl(sky), patches].join("\n"),
    tone: [post, aces, wgsl(await read("tone_map.wesl"))].join("\n"),
  };
}

// Match the native 161 x 91 camera, with an extra near patch. The red channel
// measures attenuation, zero blue isolates in-scattering, alpha marks coverage.
const patches = `
struct Opaque {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}
@fragment
fn draw_patches(input: Screen) -> Opaque {
    let p = vec2i(input.position.xy);
    let close = abs(p.x - 60) <= 4;
    if (abs(p.y - 45) > 4 || (!close && abs(p.x - 80) > 4)) { discard; }
    let z = select(4500.0, 20.0, close);
    let n = atmosphere.ray_x.w;
    let f = atmosphere.ray_y.w;
    return Opaque(vec4f(1.0, 0.25, 0.0, 0.5), f * (1.0 - n / z) / (f - n));
}
`;

async function render(code) {
  const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  const { queue } = device;
  const w = 161, h = 91;
  const hdr = "rgba16float", zFormat = "depth24plus-stencil8";
  device.pushErrorScope("validation");
  try {
    async function shader(label, code) {
      const module = device.createShaderModule({ label, code });
      const errors = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
      if (errors.length) throw Error(label + " " + errors.map(m => m.lineNum + " " + m.message).join("\n"));
      return module;
    }
    const sky = await shader("sky_atmosphere", code.sky);
    const tone = await shader("tone_map", code.tone);
    function pipeline(entryPoint, bindings, depthStencil) {
      const display = entryPoint === "fragment_main";
      const module = display ? tone : sky;
      return device.createRenderPipelineAsync({
        label: entryPoint, layout: "auto",
        vertex: { module, entryPoint: entryPoint === "sky_background" ? "vertex_far" : "vertex_main" },
        fragment: { module, entryPoint, targets: [{ format: display ? "rgba8unorm" : hdr }],
          constants: display ? { OUTPUT_SRGB: true } : {} },
        depthStencil,
      }).then(pso => ({ pso, bindings }));
    }
    const [transmit, scatter, skyView, geometry, background, aerial, display] = await Promise.all([
      pipeline("sky_transmittance", [0]),
      pipeline("sky_multiscatter", [0, 1, 2]),
      pipeline("sky_view", [0, 1, 2, 3]),
      pipeline("draw_patches", [0], { format: zFormat, depthCompare: "always", depthWriteEnabled: true }),
      pipeline("sky_background", [0, 1, 2, 4], { format: zFormat, depthCompare: "less-equal", depthWriteEnabled: false }),
      pipeline("sky_aerial", [0, 1, 2, 3, 4, 5, 6]),
      pipeline("fragment_main", [0]),
    ]);
    const texture = (width = w, height = h, format = hdr) => device.createTexture({
      size: [width, height], format,
      usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING |
        (format === zFormat ? 0 : GPUTextureUsage.COPY_SRC),
    });
    const trans = texture(256, 64), multi = texture(32, 32), view = texture(192, 108);
    const depth = texture(w, h, zFormat), scene = texture(), air = texture();
    const ldr = texture(w, h, "rgba8unorm");
    const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
    const buffer = device.createBuffer({ size: 128, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    const resources = [{ buffer }, sampler, trans.createView(), multi.createView(), view.createView(),
      scene.createView(), depth.createView({ aspect: "depth-only" })];

    // Same eight vec4s as SkyGpu. The reference looks along -Z with a sun at
    // elevation 1 radian towards +Z. Disc measurements point directly at it.
    function uniforms({ elevation = 1, aim = false, fov = 1.6, diameter, vacuum,
                        altitude = .002, multiple = 1, amount = 1 }) {
      const y = Math.sin(elevation), z = Math.cos(elevation);
      const t = Math.tan(fov / 2), density = vacuum ? 0 : 1;
      const radius = diameter ? diameter * Math.PI / 360 : .00465;
      queue.writeBuffer(buffer, 0, new Float32Array([
        0, 1, 0, altitude,
        0, y, z, radius,
        4, 4, 4, amount,
        density, density, density, .75,
        vacuum ? 0 : .3, multiple, y, 0,
        0, aim ? y : 0, aim ? z : -1, 2 * t / h,
        (aim ? -1 : 1) * t * w / h, 0, 0, 1,
        0, aim ? z * t : t, aim ? -y * t : 0, 20000,
      ]));
    }

    function draw(encoder, stage, target, bindings = resources, enabled = true) {
      const { pso } = stage;
      const clear = stage === geometry, load = stage === background;
      const pass = encoder.beginRenderPass({
        colorAttachments: [{ view: target.createView(), loadOp: load ? "load" : "clear",
          storeOp: "store", clearValue: [0, 0, 0, 0] }],
        depthStencilAttachment: clear
          ? { view: depth.createView(), depthClearValue: 1, depthLoadOp: "clear", depthStoreOp: "store", stencilReadOnly: true }
          : load ? { view: depth.createView(), depthReadOnly: true, stencilReadOnly: true } : undefined,
      });
      if (!enabled) return pass.end();
      pass.setPipeline(pso);
      pass.setBindGroup(0, device.createBindGroup({
        layout: pso.getBindGroupLayout(0),
        entries: stage.bindings.map(binding => ({ binding, resource: bindings[binding] })),
      }));
      pass.draw(3);
      pass.end();
    }

    // Copy before the next draw reuses the textures. Inspect every real pixel,
    // excluding WebGPU row padding, and return only measurements to Node.
    function read(encoder, texture, label) {
      const { width, height } = texture;
      const half = texture.format === hdr;
      const stride = Math.ceil(width * (half ? 8 : 4) / 256) * 256;
      const dst = device.createBuffer({ size: stride * height, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
      encoder.copyTextureToBuffer({ texture }, { buffer: dst, bytesPerRow: stride }, [width, height]);
      return async () => {
        await dst.mapAsync(GPUMapMode.READ);
        const Type = half ? Float16Array : Uint8Array;
        const data = new Type(dst.getMappedRange()).slice();
        dst.destroy();
        const row = stride / Type.BYTES_PER_ELEMENT;
        let min = Infinity, max = -Infinity;
        for (let y = 0; y < height; y++) {
          for (let i = y * row; i < y * row + width * 4; i += 4) {
            min = Math.min(min, data[i], data[i+1], data[i+2]);
            max = Math.max(max, data[i], data[i+1], data[i+2]);
          }
        }
        if (!(min >= 0 && Number.isFinite(max))) throw Error(label + " invalid RGB range " + [min, max]);
        return { min, max, at(x, y) {
          const i = y * row + x * 4;
          return [data[i], data[i+1], data[i+2], data[i+3]];
        } };
      };
    }

    async function frame(options = {}) {
      uniforms(options);
      const cmd = device.createCommandEncoder();
      if (options.rebuild) {
        draw(cmd, transmit, trans);
        draw(cmd, scatter, multi);
      }
      draw(cmd, skyView, view);
      draw(cmd, geometry, scene, resources, !!options.patches);
      // Off uses the depth-tested far-plane draw. On samples only opaque input.
      const off = options.amount === 0;
      const output = off ? scene : air;
      draw(cmd, off ? background : aerial, output);
      draw(cmd, display, ldr, [output.createView()]);
      const reads = [read(cmd, output, "scene HDR"), read(cmd, ldr, "display"), read(cmd, view, "sky view")];
      if (options.rebuild) reads.push(read(cmd, trans, "transmittance"), read(cmd, multi, "multi"));
      queue.submit([cmd.finish()]);
      const [rgb, screen, lut, tr, ms] = await Promise.all(reads.map(f => f()));
      return { rgb, screen, lut, tr, ms };
    }

    const off = await frame({ rebuild: true, patches: true, amount: 0 });
    const day = await frame({ patches: true });
    let skyDelta = 0, covered = 0;
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const a = off.rgb.at(x, y), b = day.rgb.at(x, y);
        if (a[3] !== b[3] || ![.5, 1].includes(a[3])) throw Error("coverage changed at " + [x, y]);
        if (a[3] === .5) covered++;
        else for (let i = 0; i < 3; i++) skyDelta = Math.max(skyDelta, Math.abs(a[i] - b[i]));
      }
    }
    const half = await frame({ patches: true, amount: .5 });
    const single = await frame({ multiple: 0 });
    const high = await frame({ altitude: 30.002 });
    const night = await frame({ elevation: -.3 });
    const highSun = await frame({ aim: true, fov: .35 });
    const sunset = await frame({ aim: true, fov: .35, elevation: Math.PI / 180 });
    const below = await frame({ aim: true, fov: .35, elevation: -Math.PI / 180 });
    const disks = [];
    for (const [diameter, fov] of [[.53, .065], [15, .6]]) {
      const disc = await frame({ aim: true, vacuum: true, diameter, fov, rebuild: !disks.length });
      let width = 0, height = 0;
      for (let x = 0; x < w; x++) if (disc.screen.at(x, 45)[0] > 200) width++;
      for (let y = 0; y < h; y++) if (disc.screen.at(80, y)[0] > 200) height++;
      disks.push({ diameter, width, height, expected: h * Math.tan(diameter * Math.PI / 360) / Math.tan(fov / 2),
        centre: disc.rgb.at(80, 45)[0], skyMax: disc.lut.max,
        minTransmission: disc.tr?.min, multiMax: disc.ms?.max });
    }
    const validation = await device.popErrorScope();
    if (validation) throw Error(validation.message);
    const displaySamples = f => [f.screen.at(80, 3).slice(0, 3), f.screen.at(10, 45).slice(0, 3)];
    return {
      adapter: { vendor: adapter.info.vendor, architecture: adapter.info.architecture,
        fallback: adapter.info.isFallbackAdapter ?? adapter.isFallbackAdapter },
      trans: { grazing: off.tr.at(0, 0), vertical: off.tr.at(255, 0), max: off.tr.max },
      multi: { shadow: off.ms.at(0, 0), lit: off.ms.at(31, 0), max: off.ms.max },
      view: { zenith: day.lut.at(191, 0), horizon: day.lut.at(191, 53), single: single.lut.at(191, 0) },
      air: { covered, skyDelta, bareNear: off.rgb.at(60, 45), bareFar: off.rgb.at(80, 45),
        near: day.rgb.at(60, 45), far: day.rgb.at(80, 45), halfFar: half.rgb.at(80, 45) },
      display: { day: displaySamples(day), single: displaySamples(single),
        high: displaySamples(high), night: displaySamples(night) },
      sun: { high: highSun.rgb.at(80, 45), low: sunset.rgb.at(80, 45), below: below.rgb.at(80, 45), disks },
    };
  } finally {
    device.destroy();
  }
}

test("WebGPU physical sky LUTs, aerial perspective and solar disc", { timeout: 90000 }, async t => {
  const code = await sources();
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("**/*", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(render, code);
    t.diagnostic("Chromium " + browser.version() + " · synthetic depth · linear RGBA16F and display RGB8");
    for (const [name, values] of Object.entries(result)) t.diagnostic(name + " " + JSON.stringify(values));
    verify(result);
  } finally {
    await browser.close();
  }
});

function verify({ trans, multi, view, air, display, sun }) {
  const near = (values, expected, tolerance, label) => {
    const error = Math.max(...expected.map((x, i) => Math.abs(values[i] - x)));
    assert.ok(error <= tolerance, label + " expected " + expected + ", got " + values);
  };
  // Check the LUTs independently. The first transmittance texel is a
  // near-grazing path. The last column is nearly vertical at the same height.
  assert.ok(trans.max <= 1, "transmittance cannot amplify");
  near(trans.vertical, [.94, .867, .762], .015, "vertical transmission");
  const [red, green, blue] = trans.grazing;
  assert.ok(red > .06 && red < .14 && green > .003 && green < .015 && blue < .0002,
    "grazing transmission should preferentially remove blue");
  near(multi.shadow, [0, 0, 0], .0001, "unlit side");
  near(multi.lit, [.052, .057, .067], .012, "sunlit multiple scattering");
  assert.ok(multi.max < .15, "bounded return from higher orders");
  assert.ok(view.zenith[2] > 3 * view.zenith[0], "blue zenith");
  assert.ok(view.horizon[0] > 4 * view.zenith[0], "horizon is brighter");
  assert.ok(view.single[2] > 0 && view.zenith[2] > 1.3 * view.single[2], "multiple scattering adds radiance");

  assert.equal(air.covered, 2 * 9 * 9, "both patches retain their alpha and coverage");
  assert.deepEqual(air.bareNear, [1, .25, 0, .5]);
  assert.deepEqual(air.bareFar, air.bareNear, "sky-only pass respects opaque depth");
  assert.ok(air.skyDelta < .001, "switching aerial perspective must not change the background");
  near(air.near, air.bareNear, .002, "20 m path");
  assert.ok(air.near[0] > air.halfFar[0] && air.halfFar[0] > air.far[0] && air.far[0] < .99,
    "longer optical paths attenuate red");
  assert.ok(air.near[2] < air.halfFar[2] && air.halfFar[2] < air.far[2] && air.far[2] > .04,
    "4.5 km path accumulates blue in-scattering");

  // Intel DX12 and Vulkan readings from shader-build/tests/sky_atmosphere.rs.
  // Allow small format/rounding differences between the native HDR target
  // plus post chain and this RGBA16F target plus the built-in tone mapper.
  const native = {
    day: [[36, 70, 123], [179, 191, 195]],
    single: [[20, 41, 74], [129, 140, 136]],
    high: [[0, 1, 3], [19, 37, 87]],
    night: [[0, 0, 0], [0, 0, 0]],
  };
  for (const [name, [upper, horizon]] of Object.entries(native)) {
    near(display[name][0], upper, 4, name + " upper sky");
    near(display[name][1], horizon, 4, name + " horizon");
  }
  assert.ok(sun.high[2] > 30000 && sun.low[0] < sun.high[0] * .5, "direct sun attenuates at low elevation");
  assert.ok(sun.low[0] > 4 * sun.low[1] && sun.low[1] > 15 * sun.low[2], "warm disc at +1 degree");
  assert.ok(sun.below.slice(0, 3).every(x => x < 1), "planet hides the disc at -1 degree");
  // With no medium or ground reflection the view LUT is dark. The separately
  // resolved disc must still have the projected diameter on both axes.
  assert.equal(sun.disks[0].minTransmission, 1);
  assert.equal(sun.disks[0].multiMax, 0);
  for (const disc of sun.disks) {
    assert.equal(disc.skyMax, 0);
    near([disc.width, disc.height], [disc.expected, disc.expected], 2, disc.diameter + "° disc");
  }
}
