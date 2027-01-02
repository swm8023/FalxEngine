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
fn opaque_at(z: f32) -> Opaque {
    let n = atmosphere.ray_x.w;
    let f = atmosphere.ray_y.w;
    return Opaque(vec4f(1.0, 0.25, 0.0, 0.5), f * (1.0 - n / z) / (f - n));
}
@fragment
fn draw_patches(input: Screen) -> Opaque {
    let p = vec2i(input.position.xy);
    let close = abs(p.x - 60) <= 4;
    if (abs(p.y - 45) > 4 || (!close && abs(p.x - 80) > 4)) { discard; }
    return opaque_at(select(4500.0, 20.0, close));
}
@fragment
fn draw_surface(input: Screen) -> Opaque {
    return opaque_at(4500.0);
}
`;

async function render(code) {
  const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw Error("WebGPU adapter required");
  const timestamps = code.profile && adapter.features.has("timestamp-query");
  const device = await adapter.requestDevice({ requiredFeatures: timestamps ? ["timestamp-query"] : [] });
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
      }).then(pso => ({ pso, bindings, depthWrite: depthStencil?.depthWriteEnabled }));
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
                        altitude = .002, multiple = 1, amount = 1, intensity = 4,
                        width = w, height = h, offsetX = 0, offsetY = 0, roll = 0, yaw = 0 }) {
      const y = Math.sin(elevation), z = Math.cos(elevation);
      const t = Math.tan(fov / 2), density = vacuum ? 0 : 1;
      const radius = diameter ? diameter * Math.PI / 360 : .00465;
      const step = 2 * t / height;
      const cr = Math.cos(roll), sr = Math.sin(roll), cy = Math.cos(yaw), sy = Math.sin(yaw);
      const axis = aim ? [0, y, z] : [0, 0, -1];
      const across = aim ? [-cr, z * sr, -y * sr] : [1, 0, 0];
      const up = aim ? [sr, z * cr, -y * cr] : [0, 1, 0];
      const right = across.map((v, i) => cy * v + sy * axis[i]);
      const center = axis.map((v, i) =>
        cy * v - sy * across[i] + (offsetY * up[i] - offsetX * right[i]) * step);
      queue.writeBuffer(buffer, 0, new Float32Array([
        0, 1, 0, altitude,
        0, y, z, radius,
        intensity, intensity, intensity, amount,
        density, density, density, .75,
        vacuum ? 0 : .3, multiple, y, 0,
        ...center, step,
        ...right.map(v => v * t * width / height), 1,
        ...up.map(v => v * t), 20000,
      ]));
    }

    function draw(encoder, stage, target, bindings = resources, enabled = true, options = {}) {
      const { pso } = stage;
      const clear = stage.depthWrite, load = stage === background;
      const z = options.depth ?? depth;
      const pass = encoder.beginRenderPass({
        timestampWrites: options.timestampWrites,
        colorAttachments: [{ view: target.createView(), loadOp: load ? "load" : "clear",
          storeOp: "store", clearValue: [0, 0, 0, 0] }],
        depthStencilAttachment: clear
          ? { view: z.createView(), depthClearValue: 1, depthLoadOp: "clear", depthStoreOp: "store", stencilReadOnly: true }
          : load ? { view: z.createView(), depthReadOnly: true, stencilReadOnly: true } : undefined,
      });
      if (!enabled) return pass.end();
      if (options.rect) pass.setScissorRect(...options.rect);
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
    function read(encoder, texture, label, rect = [0, 0, texture.width, texture.height]) {
      const [x, y, width, height] = rect;
      const half = texture.format === hdr;
      const stride = Math.ceil(width * (half ? 8 : 4) / 256) * 256;
      const dst = device.createBuffer({ size: stride * height, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
      encoder.copyTextureToBuffer({ texture, origin: [x, y] }, { buffer: dst, bytesPerRow: stride }, [width, height]);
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
    // Use the vacuum tables from the diameter test to isolate direct light.
    // Unit illuminance puts a fully covered 0.53° pixel near 14881, safely
    // below the HDR clamp. Move only the camera sample grid, never the sun.
    async function sweep(width, height, degrees,
      { limb = false, altitude = .002, roll = 0, shift = 0, atmosphere = false } = {}) {
      const output = texture(width, height), z = texture(width, height, zFormat);
      const rect = [width / 2 + shift - 8, height / 2 - 8, 16, 16];
      const fov = degrees * Math.PI / 180, diameter = .53;
      const step = 2 * Math.tan(fov / 2) / height;
      const yaw = Math.atan(shift * step);
      const radius = diameter * Math.PI / 360;
      const horizon = -Math.acos(6360 / (6360 + altitude));
      const phases = Array.from({ length: 9 }, (_, i) => i / 8);
      const offsets = limb ? phases.map(t => [t, t])
        : phases.flatMap(t => [[t, 0], [0, t], [t, t], [t, .5]]);
      let peak = 0, outside = 0;
      const ranges = [];
      for (const rise of limb ? [-1.05, -.75, -.5, 0, .5, .75, 1.05] : [null]) {
        const elevation = limb ? horizon + radius * rise : 1;
        const values = await Promise.all(offsets.map(async ([x, y]) => {
          uniforms({ aim: true, diameter, elevation, altitude, vacuum: !atmosphere, intensity: 1,
            offsetX: x + .5, offsetY: y + .5, width, height, fov, amount: 0, roll, yaw });
          const cmd = device.createCommandEncoder();
          draw(cmd, geometry, output, resources, false, { depth: z });
          draw(cmd, background, output, resources, true, { depth: z, rect });
          const fetch = read(cmd, output, "solar HDR", rect);
          queue.submit([cmd.finish()]);
          const rgb = await fetch();
          peak = Math.max(peak, rgb.max);
          let total = 0;
          for (let j = 0; j < 16; j++) {
            for (let i = 0; i < 16; i++) {
              const [r, g, b] = rgb.at(i, j);
              // An on-axis disc projects to a circle. No pixel whose entire
              // square misses it may receive light from a widened filter.
              if (!shift && r > 0) {
                const dx = Math.max(0, Math.abs(i - 8 - x) - .5);
                const dy = Math.max(0, Math.abs(j - 8 - y) - .5);
                if (Math.hypot(dx, dy) > Math.tan(radius) / step + .005) outside = Math.max(outside, r);
              }
              // Solid angle and cosine projection onto a plane facing the sun.
              const u = (shift + i - 8 - x) * step, v = (j - 8 - y) * step;
              const d2 = 1 + u * u + v * v;
              const projected = Math.cos(yaw) + u * Math.sin(yaw);
              total += (.2126 * r + .7152 * g + .0722 * b) * projected * step * step / (d2 * d2);
            }
          }
          return total;
        }));
        ranges.push({ rise, min: Math.min(...values), max: Math.max(...values) });
      }
      output.destroy();
      z.destroy();
      return { width, height, degrees, altitude, roll, shift, atmosphere,
        onAxisPixels: 2 * Math.tan(radius) / step, peak, outside, ranges };
    }
    const sweeps = [];
    for (const [width, height, degrees] of [[160, 90, 90], [160, 90, 60], [256, 144, 60],
      [640, 360, 60], [1280, 720, 60]]) {
      sweeps.push(await sweep(width, height, degrees));
    }
    sweeps.push(await sweep(160, 90, 60, { roll: .7, shift: 48 }),
      await sweep(160, 90, 60, { limb: true }),
      await sweep(160, 90, 90, { limb: true, altitude: 120 }),
      await sweep(640, 360, 60, { limb: true, altitude: 120, roll: .4 }));
    // Restore real transmission alone, keeping the black view LUT so that
    // atmospheric scattering cannot conceal a leaking or unstable direct sun.
    uniforms({});
    const restore = device.createCommandEncoder();
    draw(restore, transmit, trans);
    queue.submit([restore.finish()]);
    sweeps.push(await sweep(160, 90, 60, { limb: true, atmosphere: true }));
    // FALX_SKY_BENCH=1 measures the actual passes, with the same inputs and
    // explicitly scheduled LUT refreshes. No display pass or image readback.
    async function profileSky() {
      const width = 1280, height = 720;
      const color = texture(width, height), z = texture(width, height, zFormat);
      const dest = texture(width, height);
      const bindings = [...resources.slice(0, 5), color.createView(), z.createView({ aspect: "depth-only" })];
      const surface = await pipeline("draw_surface", [0], {
        format: zFormat, depthCompare: "always", depthWriteEnabled: true,
      });
      uniforms({ width, height, aim: true, elevation: .7, fov: Math.PI / 3, diameter: .53 });
      const modes = ["blank", "reuse", "view", "all", "aerial"];
      const warmup = 2, samples = 11, batch = 3;
      const count = 2 * 2 * samples * modes.length;
      const querySet = timestamps && device.createQuerySet({ type: "timestamp", count });
      const runs = [];
      // Query the whole batch from the first clear to the last store. Batching
      // reduces the effect of browser timestamp quantisation on short passes.
      async function measure(mode, mixed, timed) {
        const start = performance.now();
        const cmd = device.createCommandEncoder();
        const index = runs.length * 2;
        for (let n = 0; n < batch; n++) {
          const begin = timed && timestamps && n === 0;
          const end = timed && timestamps && n === batch - 1;
          const first = begin ? { querySet, beginningOfPassWriteIndex: index } : undefined;
          const last = end ? { querySet, endOfPassWriteIndex: index + 1 } : undefined;
          draw(cmd, surface, color, bindings, mixed, {
            depth: z, rect: [0, height / 2, width, height / 2],
            timestampWrites: mode === "blank" && end ? last : first,
          });
          if (mode === "blank") continue;
          if (mode === "all") {
            draw(cmd, transmit, trans);
            draw(cmd, scatter, multi);
          }
          if (mode === "all" || mode === "view") draw(cmd, skyView, view);
          const ap = mode === "aerial";
          draw(cmd, ap ? aerial : background, ap ? dest : color, bindings, true,
            { depth: z, timestampWrites: last });
        }
        queue.submit([cmd.finish()]);
        await queue.onSubmittedWorkDone();
        if (timed) runs.push({ mode, mixed, wallMs: (performance.now() - start) / batch });
      }
      // Restore the atmosphere after the vacuum sweep, then rotate order to
      // distribute clock changes and occasional busy frames among scenarios.
      await measure("all", false, false);
      for (let i = 0; i < warmup + samples; i++) {
        for (let j = 0; j < modes.length; j++) {
          const mode = modes[(i + j) % modes.length];
          for (const mixed of [false, true]) await measure(mode, mixed, i >= warmup);
        }
      }
      if (timestamps) {
        const size = count * 8;
        const resolved = device.createBuffer({ size, usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC });
        const dst = device.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
        const cmd = device.createCommandEncoder();
        cmd.resolveQuerySet(querySet, 0, count, resolved, 0);
        cmd.copyBufferToBuffer(resolved, 0, dst, 0, size);
        queue.submit([cmd.finish()]);
        await dst.mapAsync(GPUMapMode.READ);
        const ns = new BigUint64Array(dst.getMappedRange());
        runs.forEach((run, i) => {
          run.gpuMs = Number(ns[i * 2 + 1] - ns[i * 2]) / (1e6 * batch);
          if (run.gpuMs < 0) throw Error("invalid GPU timestamps");
        });
        dst.destroy();
        resolved.destroy();
        querySet.destroy();
      }
      const stats = values => {
        values.sort((a, b) => a - b);
        const p = f => +values[Math.ceil(f * values.length) - 1].toFixed(3);
        return { p50: p(.5), p90: p(.9) };
      };
      const summarize = mixed => Object.fromEntries(modes.map(mode => {
        const group = runs.filter(r => r.mode === mode && r.mixed === mixed);
        return [mode, { gpuMs: timestamps ? stats(group.map(r => r.gpuMs)) : null,
          wallMs: stats(group.map(r => r.wallMs)) }];
      }));
      return { width, height, warmup, samples, batch, clearSky: summarize(false), halfOpaque4500m: summarize(true) };
    }
    const timing = code.profile ? await profileSky() : undefined;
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
      sweeps,
      ...(timing && { timing }),
    };
  } finally {
    device.destroy();
  }
}

test("WebGPU physical sky LUTs, aerial perspective and solar disc", { timeout: 90000 }, async t => {
  const code = await sources();
  code.profile = process.env.FALX_SKY_BENCH === "1";
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("**/*", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(render, code);
    t.diagnostic("Chromium " + browser.version() + " · synthetic depth · linear RGBA16F and display RGB8");
    const round = (_, value) => typeof value === "number" ? +value.toFixed(6) : value;
    for (const [name, values] of Object.entries(result)) {
      if (name === "sweeps") {
        for (const sweep of values) t.diagnostic("sweep " + JSON.stringify(sweep, round));
      } else t.diagnostic(name + " " + JSON.stringify(values, round));
    }
    verify(result);
  } finally {
    await browser.close();
  }
});

function verify({ trans, multi, view, air, display, sun, sweeps }) {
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
  for (const { width, height, degrees, altitude, atmosphere, peak, outside, ranges } of sweeps) {
    const label = width + "×" + height + " at " + degrees + "°, " + altitude + " km";
    assert.ok(peak < 20000, label + " solar measurements must be unclipped");
    assert.equal(outside, 0, label + " light outside projected radius");
    let previous = -1;
    for (const { rise, min, max } of ranges) {
      // Fraction of a circular disc above a horizontal cut in radius units.
      const s = Math.max(-1, Math.min(1, rise ?? 1));
      const visible = (Math.acos(-s) + s * Math.sqrt(1 - s * s)) / Math.PI;
      if (s === -1) assert.equal(max, 0, label + " fully occulted");
      assert.ok(min > previous, label + " energy must increase with solar elevation");
      previous = max;
      if (atmosphere) {
        const full = ranges.at(-1).max;
        assert.ok(full > .01 && full < .1, label + " grazing attenuation");
        assert.ok(max - min < .02 * full, label + " transmitted solar flicker at " + rise);
        continue;
      }
      near([min, max], [visible, visible], .01, label + " solar energy at " + rise);
      assert.ok(max - min < .01, label + " flicker at " + rise);
    }
  }
}
