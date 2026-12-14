// Run after building the Web editor, with node --test engine/tools/post-processing.test.mjs.
// Exercise the shipped WGSL and reflection on small, controlled HDR inputs.
import test from "node:test";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { cp, mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { resolve } from "node:path";
import { chromium } from "playwright";

test("render settings keep one undo per drag and save the authored values during bypass", { timeout: 120000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const projectDir = await mkdtemp("build/verification/post-");
  await cp("examples/small-scene", projectDir, { recursive: true, force: true });
  await rm(resolve(projectDir, ".falx"), { recursive: true, force: true });
  const targetDir = process.env.FALX_TEST_TARGET_DIR || "target/gfx-cli";
  execFileSync("cargo", ["build", "--locked", "--quiet", "-p", "falx-cli", "--target-dir", targetDir], { stdio: "inherit" });
  const exe = resolve(targetDir, "debug/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
  const child = spawn(exe, ["serve", "--project", projectDir, "--host", "127.0.0.1", "--port", "0"], {
    stdio: ["ignore", "pipe", "pipe"], windowsHide: true,
  });
  let out = "", err = "";
  child.stderr.on("data", b => { err += b; });
  const base = await new Promise((ok, fail) => {
    const timer = setTimeout(() => fail(new Error("server timeout: " + err)), 60000);
    timer.unref();
    child.once("exit", code => { clearTimeout(timer); fail(new Error("server exited " + code + ": " + err)); });
    child.stdout.on("data", b => {
      out += b;
      const m = out.match(/http:\/\/(?:127\.0\.0\.1|localhost|0\.0\.0\.0):(\d+)/);
      if (m) { clearTimeout(timer); ok("http://127.0.0.1:" + m[1]); }
    });
  });
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(base);
    await page.waitForFunction(() => document.querySelector("#viewport")?.dataset.psoWarm === "true" &&
      document.querySelector("#viewport")?.dataset.assetsSettled === "true", undefined, { timeout: 30000 });
    assert.match(await page.getAttribute("#viewport", "data-backend"), /BrowserWebGpu/);
    await page.click("#menu-settings-btn");
    await page.click("#render-settings");
    const weight = async () => Number(await page.inputValue("#pp-history_weight-number"));
    assert.equal(await page.isChecked("#pp-taa"), false);
    await page.check("#pp-taa");
    assert.equal(await weight(), 0.9);
    const box = await page.locator("#pp-history_weight").boundingBox();
    const y = box.y + box.height / 2;
    await page.mouse.move(box.x + box.width * 0.9, y);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.4, y, { steps: 12 });
    const dragged = await weight();
    await page.mouse.up();
    assert.ok(dragged > 0.3 && dragged < 0.5);
    assert.equal(await weight(), dragged);
    await page.keyboard.press("Control+z");
    assert.equal(await weight(), 0.9);
    await page.keyboard.press("Control+y");
    assert.equal(await weight(), dragged);
    await page.check("#pp-ao");
    await page.selectOption("#pp-exposure_mode", "auto");
    await page.click("#pp-bypass");
    assert.equal(await page.getAttribute("#pp-bypass", "aria-pressed"), "true");
    await page.click("#save-project");
    await page.waitForFunction(() => document.querySelector("#saved-state").textContent === "已保存");
    const toml = await readFile(resolve(projectDir, "settings/render.toml"), "utf8");
    assert.match(toml, /\[post_process\]/);
    assert.match(toml, /^taa = true$/m);
    assert.match(toml, /^ao = true$/m);
    assert.match(toml, /^exposure_mode = "auto"$/m);
    assert.ok(Math.abs(Number(toml.match(/^history_weight = (.+)$/m)?.[1]) - dragged) < 1e-5);
    assert.doesNotMatch(toml, /bypass/);
    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    child.kill();
  }
});

test("WebGPU post-processing pixel responses", { timeout: 90000 }, async (t) => {
  const [version, library] = JSON.parse(await readFile("dist/editor/shaders.fshader", "utf8"));
  assert.equal(version, 1);
  const passes = Object.fromEntries(library.variants.filter(v => v.role.startsWith("post_"))
    .map(v => [v.role.slice(5), v]));
  passes.snapshot = library.variants.find(v => v.role === "opaque_snapshot");
  const code = library.sources[passes.color.stages[0].artifact.wgsl];
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    // Supply a local secure context without an editor process or external network.
    await page.route("http://localhost/**", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(measure, { code, passes });
    for (const [name, values] of Object.entries(result)) t.diagnostic(name + " " + JSON.stringify(values));
    const near = (actual, expected, epsilon = 0.003) =>
      assert.ok(Math.abs(actual - expected) < epsilon, actual + " should be near " + expected);

    await t.test("one stop doubles scene light before tone mapping", () => {
      const [gray, plusOne, twice, minusOne, adapted] = result.gray;
      near(gray, 0.267);
      assert.ok(plusOne > gray && minusOne < gray);
      near(plusOne, twice);
      near(plusOne, adapted);
    });
    await t.test("histogram trims outliers, preserves empty history, and respects EV bounds and rates", () => {
      const [empty, keep, neutral, rising, falling, limited, floor, trimmed, untrimmed] = result.auto;
      near(empty, 1);
      near(keep, 2);
      near(neutral, 1, 0.01);
      near(rising, 0.75);
      near(falling, -0.25);
      near(limited, 2);
      near(floor, -2);
      // Trimming partially covered boundary bins introduces small quantization error.
      near(trimmed, neutral, 0.03);
      assert.ok(untrimmed < trimmed * 0.8);
    });
    await t.test("RGB and master controls affect the intended channels", () => {
      for (const [key, [base, master, ...channels]] of Object.entries(result.grading)) {
        for (let i = 0; i < 3; ++i) {
          assert.ok(Math.abs(master[i] - base[i]) > 0.005, key + " channel " + i);
          for (let j = 0; j < 3; ++j) near(channels[i][j], i === j ? master[j] : base[j]);
        }
      }
      const [cold, warm, tint] = result.balance;
      assert.ok(cold[0] < warm[0] && cold[2] > warm[2]);
      assert.ok(Math.abs(tint[1] - result.gray[0]) > 0.01);
    });
    await t.test("vignette and chromatic aberration spare the image center", () => {
      const [middle, corner, centerFringe, edgeFringe] = result.lens;
      near(middle, result.gray[0]);
      assert.ok(corner < middle * 0.6 && edgeFringe > 0.1);
      near(centerFringe, 0);
    });
    await t.test("bloom spreads, high thresholds suppress highlights, ghosts reflect the source", () => {
      const [light, suppressed, spread, dark, ghost, direct, masked] = result.glow;
      assert.ok(light > 1 && spread > 0.01 && ghost > 0.03);
      for (const off of [suppressed, dark, direct, masked]) near(off, 0);
    });
    await t.test("focus, shutter and temporal rejection respond to depth and motion", () => {
      const [focused, nearBlur, farBlur, stationary, moving, reset, blended, rejected] = result.spatial;
      for (const sharp of [focused, stationary, reset, rejected]) near(sharp, 1);
      for (const blurred of [nearBlur, farBlur, moving]) assert.ok(blurred < 0.5);
      assert.ok(blended > 0 && blended < 0.95);
    });
    await t.test("AO preserves a flat surface and rejects neighbors behind a depth break", () => {
      const [flat, same, edge, half, sky] = result.ao;
      near(flat, 1);
      assert.ok(same > 0.1 && same < 0.8);
      near(edge, 1);
      near(half, (same + 1) / 2);
      near(sky, 1);
    });
    await t.test("transmission preserves linear radiance and encodes remaining depth", () => {
      const [hdr, remaining] = result.snapshot;
      near(hdr, 6.25);
      near(remaining, 0.001, 0.00001);
    });
    await t.test("haze only travels outside the local volume, behind the glass pass", () => {
      const [indoor, outdoor, disabled] = result.exterior;
      near(indoor, 0);
      near(outdoor, 1 - Math.exp(-0.5), 0.002);
      near(disabled, 0);
    });
    await t.test("fog and floating dust respond to direct light, time, and blockers", () => {
      const [lit, shadow, specks, hidden, occluded, off, moving, repeat] = result.sun;
      assert.ok(lit > shadow + 0.005 && specks > 0.01 && moving > 0.01);
      for (const v of [hidden, occluded, off, repeat]) near(v, 0);
    });
    await t.test("local exposure preserves mid-tones and separates highlight and shadow slopes", () => {
      const [mid, low, raised, high, compressed, unchanged] = result.local;
      near(mid, result.gray[0]);
      assert.ok(raised > low && compressed < high);
      near(high, unchanged);
    });
    await t.test("grain evolves per frame, sharpening clips, sRGB is applied on demand", () => {
      const [change, repeated, sharpened, encoded] = result.finish;
      assert.ok(change > 0.01);
      near(repeated, 0);
      near(sharpened, 0.55);
      near(encoded, 0.735);
    });
  } finally {
    await browser.close();
  }
});

async function measure({ code, passes }) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  const { queue } = device;
  const format = "rgba16float";
  const width = 64, height = 32;
  const module = device.createShaderModule({ code });
  const errors = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
  if (errors.length) throw Error(errors.map(m => m.message).join("\n"));
  device.pushErrorScope("validation");
  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const pipelines = new Map();
  const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  const unit = [1, 1, 1, 1];
  const defaults = {
    inv_vp: identity, prev_vp: identity, eye: [0, 0, 100, 1], size: [width, height, 1, 10],
    time: [0.25, 0, 0, 0.9], exposure: [0, 10, 90, 0], adapt: [-2, 2, 3, 1],
    saturation: unit, contrast: unit, gamma: unit, gain: unit, wb: [6500, 0], flare_tint: unit,
  };
  function texture(w, h) {
    return device.createTexture({ size: [w, h], format, usage: GPUTextureUsage.TEXTURE_BINDING |
      GPUTextureUsage.COPY_DST | GPUTextureUsage.COPY_SRC | GPUTextureUsage.RENDER_ATTACHMENT });
  }
  function image(value, w = width, h = height) {
    const tex = texture(w, h);
    const data = new Float16Array(w * h * 4);
    for (let i = 0; i < w * h; ++i) {
      const c = typeof value === "function" ? value(i % w, Math.floor(i / w)) : value;
      data.set(typeof c === "number" ? [c, c, c, 1] : c, i * 4);
    }
    queue.writeTexture({ texture: tex }, data, { bytesPerRow: w * 8 }, [w, h]);
    return tex;
  }
  function depth(value) {
    const tex = device.createTexture({ size: [width, height], format: "depth32float",
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.RENDER_ATTACHMENT });
    const encoder = device.createCommandEncoder();
    encoder.beginRenderPass({ colorAttachments: [], depthStencilAttachment: {
      view: tex.createView(), depthLoadOp: "clear", depthClearValue: value, depthStoreOp: "store",
    } }).end();
    queue.submit([encoder.finish()]);
    return tex;
  }
  const black = image(0, 1, 1), white = image(1, 1, 1);
  function draw(name, src, options = {}, inputs = {}, w = width, h = height) {
    const { bindings, stages } = passes[name];
    if (!pipelines.has(name)) {
      const stage = kind => ({ module, entryPoint: stages.find(s => s.kind === kind).entry });
      pipelines.set(name, device.createRenderPipeline({ label: name, layout: "auto", vertex: stage("vertex"),
        fragment: { ...stage("fragment"), targets: [{ format, blend: name === "dust" ? {
          color: { srcFactor: "src-alpha", dstFactor: "one" },
          alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha" },
        } : undefined }] } }));
    }
    const pipeline = pipelines.get(name);
    const textures = { src, glow: black, auto_tex: white, aux: black, ...inputs };
    const entries = bindings.map(({ name, binding, minimum_size, fields }) => {
      if (name === "post_sampler") return { binding, resource: sampler };
      if (name !== "post") return { binding, resource: textures[name].createView() };
      const buffer = device.createBuffer({ size: minimum_size, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
      const data = new Float32Array(minimum_size / 4);
      for (const field of fields) data.set(options[field.name] ?? defaults[field.name] ?? [], field.offset / 4);
      queue.writeBuffer(buffer, 0, data);
      return { binding, resource: { buffer } };
    });
    const result = texture(w, h);
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginRenderPass({ colorAttachments: [{ view: result.createView(),
      loadOp: "clear", clearValue: [0, 0, 0, 0], storeOp: "store" }] });
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries }));
    if (name === "dust") pass.draw(6, 8192);
    else pass.draw(3);
    pass.end();
    queue.submit([encoder.finish()]);
    return result;
  }
  async function read(tex) {
    const bytesPerRow = Math.ceil(tex.width * 8 / 256) * 256;
    const buffer = device.createBuffer({ size: bytesPerRow * tex.height, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    const encoder = device.createCommandEncoder();
    encoder.copyTextureToBuffer({ texture: tex }, { buffer, bytesPerRow }, [tex.width, tex.height]);
    queue.submit([encoder.finish()]);
    await buffer.mapAsync(GPUMapMode.READ);
    const data = new Float16Array(buffer.getMappedRange().slice(0));
    buffer.destroy();
    return (x = 0, y = 0, channel = 0) => data[y * bytesPerRow / 2 + x * 4 + channel];
  }
  const rgb = async tex => {
    const at = await read(tex);
    return [at(), at(0, 0, 1), at(0, 0, 2)];
  };
  const red = async (tex, x = 0, y = 0) => (await read(tex))(x, y);
  const out = {};
  const gray = image(0.18);
  const color = (opts, src = gray, inputs) => draw("color", src, opts, inputs);
  out.gray = await Promise.all([color(), color({ exposure: [1] }), color({}, image(0.36)),
    color({ exposure: [-1] }), color({ exposure: [0, 10, 90, 1] }, gray, { auto_tex: image(2, 1, 1) })].map(t => red(t)));
  const adapt = async (source, old, low = 0, high = 100) => {
    const histogram = draw("histogram", source, {}, {}, 64, 1);
    const gain = draw("adapt", histogram, { exposure: [0, low, high, 1], options: [0, old ? 1 : 0] },
      { aux: image(old ?? 0, 1, 1) }, 1, 1);
    return Math.log2(await red(gain));
  };
  const dim = image(0.001), bright = image(100);
  const outliers = image(x => x < 4 ? 100 : 0.18);
  out.auto = [2 ** await adapt(black), 2 ** await adapt(black, 2), 2 ** await adapt(gray),
    await adapt(dim, 1), await adapt(bright, 1), await adapt(dim), await adapt(bright),
    2 ** await adapt(outliers, 0, 10, 90), 2 ** await adapt(outliers)];
  out.grading = {};
  const swatch = image([0.5, 0.09, 0.04, 1]);
  const base = await rgb(color({}, swatch));
  for (const key of ["saturation", "contrast", "gamma", "gain", "offset"]) {
    const changed = await Promise.all([3, 0, 1, 2].map(i => {
      const values = Array(4).fill(key === "offset" ? 0 : 1);
      values[i] = key === "offset" ? 0.08 : 0.6;
      return rgb(color({ [key]: values }, swatch));
    }));
    out.grading[key] = [base, ...changed];
  }
  out.balance = await Promise.all([[3200, 0], [9500, 0], [6500, 0.5]].map(wb => rgb(color({ wb }))));
  const vignette = await read(color({ lens: [0.8] }));
  const chromatic = await read(color({ lens: [0, 10, 0.25] }, image(x => x % 16 < 8 ? 1 : 0)));
  const fringe = x => Math.abs(chromatic(x, 16) - chromatic(x, 16, 2));
  out.lens = [vignette(32, 16), vignette(), fringe(32), fringe(7)];

  const lamp = image((x, y) => x >= 12 && x < 20 && y >= 12 && y < 20 ? 8 : 0);
  const extract = opts => draw("bright", lamp, opts, {}, 32, 16);
  const light = extract({ bloom: [1, 1, 0, 1] });
  const down = draw("down", light, {}, {}, 16, 8);
  const spread = draw("up", down, { bloom: [1, 1, 0, 1] }, { aux: light }, 32, 16);
  const ghosts = extract({ flare: [1, 1, 0.5], flare_tint: [1, 0, 0] });
  out.glow = [await red(light, 8, 8), await red(extract({ bloom: [1, 9, 0, 1] }), 8, 8),
    await red(spread, 10, 8), await red(light, 10, 8), await red(ghosts, 27, 8),
    await red(ghosts, 8, 8), (await read(ghosts))(27, 8, 1)];

  const point = image((x, y) => x === 32 && y === 16 ? 1 : 0);
  const center = tex => red(tex, 32, 16);
  const depth_tex = depth(0);
  const dof = (focus, d) => {
    const options = { dof: [150, focus, 0.5, 6] };
    const size = [Math.ceil(width / 2), Math.ceil(height / 2)];
    const lens = draw("lens", point, options, { depth_tex: d }, ...size);
    const aux = draw("bokeh", lens, options, {}, ...size);
    return center(draw("dof", point, options, { depth_tex: d, aux }));
  };
  const motion = speed => center(draw("motion", point, { motion: [1, 50], time: [1 / 60] },
    { depth_tex, velocity: image([speed, 0, 1, 1]) }));
  const taa = (valid, z) => center(draw("taa", point, { time: [1 / 60, 1, valid, 0.9] },
    { depth_tex, velocity: image([0, 0, 1, 1]), history: image([0.25, 0.25, 0.25, z]) }));
  out.spatial = [await dof(1, depth_tex), await dof(3, depth_tex), await dof(1, depth(0.9)),
    await motion(0), await motion(0.25), await taa(0, 1), await taa(1, 1), await taa(1, 3)];
  const raw = draw("ao", null, { ao: [1, 1, 0] }, { depth_tex }, 32, 16);
  // Synthetic half-resolution neighborhoods. Only the depth of the dark neighbors changes.
  const neighborhood = z => image((x, y) => x === 16 && y === 8 ? [1, 1, 0, 0] : [0, z, 0, 0], 32, 16);
  const smooth = (src, strength = 1, d = depth_tex) =>
    center(draw("denoise", src, { ao: [strength, 1, 0] }, { depth_tex: d }));
  out.ao = [await smooth(raw), await smooth(neighborhood(1)), await smooth(neighborhood(3)),
    await smooth(neighborhood(1), 0.5), await smooth(neighborhood(1), 1, depth(1))];

  const snapshot = await read(draw("snapshot", image(6.25), {}, { depth_tex: depth(0.999) }));
  out.snapshot = [snapshot(), snapshot(0, 0, 3)];
  // Orthographic light and camera looking along +Z, with the observer inside the test volume.
  const vp = [0.2, 0, 0, 0, 0, 0.2, 0, 0, 0, 0, 0.1, 0, 0, 0, 0.5, 1];
  const sun = { vp, sun_vp: vp, eye: [0, 0, 0, 1], sun_dir: [0, 0, 1, 1],
    medium: [0, 0, 0, 0.4], air: [6, 0, 1, 0], sun_power: [6, 4, 2, 1] };
  const open = depth(1);
  const haze = async (d, enabled) => {
    const sample = await read(draw("exterior", null, {
      eye: [0, 0, 0, 1], room_min: [-1, -1, -0.5, enabled], room_max: [1, 1, 0.5, 1],
      exterior: [1, 0.9, 0.75, 1],
    }, { depth_tex: d }));
    return sample(32, 16, 3);
  };
  out.exterior = [await haze(depth(0.25), 1), await haze(open, 1), await haze(open, 0)];
  const fog = sun_depth => {
    const aux = draw("scatter", null, sun, { depth_tex: open, sun_depth }, 32, 16);
    return center(draw("fog", image(0), sun, { depth_tex: open, aux }));
  };
  const dust = async (sun_depth, d, seconds = 0, power = 1) => {
    const sample = await read(draw("dust", null, { ...sun, air: [6, 0, power, seconds] },
      { depth_tex: d, sun_depth }));
    return Array.from({ length: width * height }, (_, i) => sample(i % width, Math.floor(i / width)));
  };
  const lit = await dust(open, open);
  const diff = pixels => pixels.reduce((sum, v, i) => sum + Math.abs(v - lit[i]), 0);
  out.sun = [await fog(open), await fog(depth_tex), Math.max(...lit),
    Math.max(...await dust(depth_tex, open)), Math.max(...await dust(open, depth_tex)),
    Math.max(...await dust(open, open, 2, 0)), diff(await dust(open, open, 2)), diff(await dust(open, open))];
  const local = (value, high, low) => {
    const src = image(value);
    const opts = { local_ev: [high, low, 1, 5] };
    const moments = draw("moments", src, opts, {}, 16, 8);
    const aux = draw("guided", moments, opts, {}, 8, 4);
    return center(color(opts, src, { aux }));
  };
  out.local = [await local(0.18, 0.5, 0.5), await local(0.015, 1, 1), await local(0.015, 1, 0.5),
    await local(2, 1, 1), await local(2, 0.5, 1), await local(2, 1, 0.5)];

  const mid = image(0.5);
  const grain = frame => read(draw("final", mid, { finish: [1, 1], time: [0, frame] }));
  const a = await grain(1), b = await grain(2), c = await grain(1);
  const delta = fn => Array.from({ length: width }, (_, x) => Math.abs(a(x) - fn(x))).reduce((s, d) => s + d) / width;
  const edge = image(x => x === 32 ? 0.5 : 0);
  out.finish = [delta(b), delta(c), await center(draw("final", edge, { finish: [0, 1, 3, 0.05] })),
    await red(draw("final", mid, { options: [1] }))];
  const error = await device.popErrorScope();
  device.destroy();
  if (error) throw Error(error.message);
  return out;
}
