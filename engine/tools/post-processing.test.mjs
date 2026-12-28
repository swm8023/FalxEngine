// Run after building the Web editor, with node --test engine/tools/post-processing.test.mjs.
// Exercise the shipped WGSL and reflection on small, controlled HDR inputs.
import test from "node:test";
import assert from "node:assert/strict";
import { loadFlxShd02, VIEW_BYTES } from "./shader-test-utils.mjs";
import { startTestEditor } from "./test-cli.mjs";
import { once } from "node:events";
import { cp, mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { basename, resolve } from "node:path";
import { chromium } from "playwright";

test("FLXSHD02 View ABI is shared by scene, tiled lighting and local fog passes", async () => {
  const { variants } = await loadFlxShd02("dist/editor/shaders.fshader");
  for (const role of ["forward_opaque", "deferred", "tiled_lighting", "build_light_tiles", "post_local_scatter"]) {
    const passes = variants.filter(v => v.role === role);
    assert.ok(passes.length, role);
    const fog = role === "post_local_scatter";
    for (const { bindings } of passes) {
      const view = bindings.find(b => b.name === (fog ? "fog_view" : "view"));
      assert.ok(view, role);
      assert.deepEqual([view.group, view.binding, view.minimum_size], [0, fog ? 5 : 0, VIEW_BYTES], role);
      assert.deepEqual(Object.fromEntries(view.fields.map(f => [f.name, f.offset])), {
        view_projection: 0, shadow_view_projection: 64, eye: 128, light_direction: 144, light_color: 160,
        shadow_params: 176, ibl_ambient: 192, env_params: 208, lights: 224, probe_position: 2272,
        probe_min: 2288, probe_max: 2304, areas: 2320, reflection: 2832, planar_plane: 2848,
        planar_transform: 2864, planar_receivers: 2880, baked_occlusion: 3136, baked_occluders: 3152,
      }, role);
    }
  }
});

test("render settings keep one undo per drag and save the authored values during bypass", { timeout: 120000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const projectDir = await mkdtemp(resolve("build/verification/post-"));
  let browser, child, closed;
  try {
    await cp("examples/small-scene", projectDir, { recursive: true, filter: src => basename(src) !== ".falx" });
    const server = await startTestEditor(projectDir, false);
    child = server.process;
    closed = once(child, "close");
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(server.base);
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
    const reactivity = page.locator("#pp-taa_reactivity-number");
    assert.equal(Number(await reactivity.inputValue()), 0);
    await reactivity.fill("0.75");
    await reactivity.blur();
    assert.equal(Number(await reactivity.inputValue()), 0.75);
    await page.check("#pp-ao");
    await page.selectOption("#pp-exposure_mode", "auto");
    await page.click("#pp-bypass");
    assert.equal(await page.getAttribute("#pp-bypass", "aria-pressed"), "true");
    await page.click("#save-project");
    await page.waitForFunction(() => document.querySelector("#saved-state").textContent === "已保存");
    const toml = await readFile(resolve(projectDir, "settings/render.toml"), "utf8");
    assert.match(toml, /\[post_process\]/);
    assert.match(toml, /^taa = true$/m);
    assert.equal(Number(toml.match(/^taa_reactivity = (.+)$/m)?.[1]), 0.75);
    assert.match(toml, /^ao = true$/m);
    assert.match(toml, /^exposure_mode = "auto"$/m);
    assert.ok(Math.abs(Number(toml.match(/^history_weight = (.+)$/m)?.[1]) - dragged) < 1e-5);
    assert.doesNotMatch(toml, /bypass/);
    assert.deepEqual(errors, []);
  } finally {
    try {
      try {
        await browser?.close();
      } finally {
        if (child?.exitCode === null && child.signalCode === null) child.kill();
        await closed;
      }
    } finally {
      await rm(projectDir, { recursive: true, force: true, maxRetries: 5 });
    }
  }
});

test("WebGPU post-processing pixel responses", { timeout: 90000 }, async (t) => {
  const library = await loadFlxShd02("dist/editor/shaders.fshader");
  const packPass = v => ({
    ...v,
    vsCode: library.wgslOf(v, "vertex"),
    fsCode: library.wgslOf(v, "fragment"),
  });
  const isTrue = (v, k) => v.values?.[k] === true || v.values?.[k]?.Bool === true;
  const passes = {};
  for (const v of library.variants) {
    if (!v.role.startsWith("post_")) continue;
    const short = v.role.slice(5);
    if (short === "taa") {
      passes[isTrue(v, "TAA_REACTIVE") ? "taa_reactive" : "taa"] = packPass(v);
    } else if (short === "bright") {
      passes[isTrue(v, "ENABLE_FLARE") ? "bright_flare" : "bright"] = packPass(v);
    } else if (short === "color") {
      passes[isTrue(v, "FILMIC") ? "color_filmic" : "color"] = packPass(v);
    } else if (short === "final") {
      passes[isTrue(v, "OUTPUT_SRGB") ? "final_srgb" : "final"] = packPass(v);
    } else {
      passes[short] = packPass(v);
    }
  }
  assert.ok(passes.color?.fsCode && passes.color_filmic?.fsCode, "post_color requires both FILMIC variants");
  assert.notEqual(passes.color.fsCode, passes.color_filmic.fsCode, "FILMIC must select distinct fragment WGSL");
  const snapshotVariant = library.variants.find(v => v.role === "opaque_snapshot");
  assert.ok(snapshotVariant, "opaque_snapshot variant must exist in FLXSHD02");
  passes.snapshot = packPass(snapshotVariant);
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    // Supply a local secure context without an editor process or external network.
    await page.route("http://localhost/**", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(measure, { passes });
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
    await t.test("GTAO bent normal tilts away from near occluders and degrades with AO strength", () => {
      const { flat, leftWall, rightWall, zeroStrength, sky } = result.bent;
      for (const sample of [flat, leftWall, rightWall, zeroStrength, sky]) {
        assert.ok(sample.every(Number.isFinite), "bent sample must be finite: " + JSON.stringify(sample));
      }
      near(flat[0], 1, 0.01);
      assert.ok(Math.abs(flat[1]) < 0.02 && Math.abs(flat[2]) < 0.02 && flat[3] > 0.99);
      assert.ok(leftWall[0] < 0.92, "left wall should occlude AO: " + leftWall[0]);
      assert.ok(leftWall[1] > 0.15 && leftWall[3] > 0.5, "bent normal should tilt toward +X away from left wall: " + JSON.stringify(leftWall));
      near(Math.hypot(leftWall[1], leftWall[2], leftWall[3]), 1, 0.02);
      assert.ok(rightWall[0] < 0.92, "right wall should occlude AO: " + rightWall[0]);
      assert.ok(rightWall[1] < -0.15 && rightWall[3] > 0.5, "bent normal should tilt toward -X away from right wall: " + JSON.stringify(rightWall));
      near(Math.hypot(rightWall[1], rightWall[2], rightWall[3]), 1, 0.02);
      near(zeroStrength[0], 1, 0.01);
      assert.ok(Math.abs(zeroStrength[1]) < 0.02 && zeroStrength[3] > 0.99);
      near(sky[0], 1);
      near(sky[1], 0);
      near(sky[2], 0);
      near(sky[3], 0);
    });
    await t.test("post_ao rotates sample phase across frames only when TAA is enabled", () => {
      const { taaOffDiff, taaOnDiff } = result.aoTemporal;
      near(taaOffDiff, 0, 1e-5);
      assert.ok(taaOnDiff > 0.005, "TAA-enabled post_ao should vary across frames: " + taaOnDiff);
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
    await t.test("local fog follows the beam, both shadow projections, depth and the frustum tile mask", () => {
      const { spot, point, repeat, twice, untiled, highBit, green, composite, firstPage, pair, split, dark } = result.fogLocal;
      // 16,384 Cartesian midpoint samples along the test ray, including both extinction legs.
      near(spot, 0.02562, 0.002);
      near(point, 0.15428, 0.008);
      near(result.fogLocal.parallel, 0.02546, 0.002);
      assert.ok(result.fogLocal.parallelComposite > 0.005);
      assert.ok(composite > 0.005);
      near(firstPage, spot, 1e-5);
      near(repeat, spot, 1e-6);
      near(twice, 2 * spot, 0.001);
      near(untiled, spot, 1e-5);
      near(highBit, spot, 1e-5);
      near(pair, spot + highBit, 0.0001);
      near(split, spot, 1e-5);
      near(green, spot * 0.5, 0.001);
      for (const value of dark) near(value, 0, 1e-5);
    });
    await t.test("orthographic fog uses parallel rays for lighting, sun shadows, volume bounds and composition", () => {
      const v = result.orthoFog;
      // A 16,384-step Cartesian reference is 1.33020. Eight angle midpoints give 1.37604.
      near(v.forward, 1.33020, 0.05);
      near(v.tiled, v.forward, 1e-5);
      for (const value of v.dark) near(value, 0, 1e-5);
      near(v.sunPath, 4);
      near(v.localPath, v.sunPath);
      near(v.sunVisibility, 1);
      const phase = (1 + 0.3) / (4 * Math.PI * (1 - 0.3) ** 2);
      near(v.sunOnly, phase * (1 - Math.exp(-0.4)), 0.001);
      near(v.composite, v.sunOnly + v.forward, 0.002);
      // The wall is 6 m away, beyond the 4 m indoor integration limit.
      near(v.exterior, 1 - Math.exp(-0.1 * (10 - 6)), 0.001);
      near(v.outside, 1 - Math.exp(-0.1 * 10), 0.001);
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

async function measure({ passes }) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  const { queue } = device;
  const format = "rgba16float";
  const width = 64, height = 32;
  const moduleCache = new Map();
  const colorFragments = new Map([
    [passes.color.fsCode, "post_color FILMIC=false"],
    [passes.color_filmic.fsCode, "post_color FILMIC=true"],
  ]);
  async function getModule(code) {
    if (moduleCache.has(code)) return moduleCache.get(code);
    const mod = device.createShaderModule({ code });
    const colorVariant = colorFragments.get(code);
    const issues = (await mod.getCompilationInfo()).messages.filter(m =>
      m.type === "error" || (colorVariant && m.type === "warning" && /\b(code is unreachable|unreachable code)\b/i.test(m.message)));
    if (issues.length) throw Error(issues.map(m =>
      `${colorVariant ?? "WGSL"}:${m.lineNum}:${m.linePos} ${m.type}: ${m.message}`).join("\n"));
    moduleCache.set(code, mod);
    return mod;
  }
  for (const p of Object.values(passes)) {
    if (p.vsCode) await getModule(p.vsCode);
    if (p.fsCode) await getModule(p.fsCode);
  }
  device.pushErrorScope("validation");
  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const pipelines = new Map();
  const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  const unit = [1, 1, 1, 1];
  const defaults = {
    inv_vp: identity, prev_vp: identity, eye: [0, 0, 100, 1], size: [width, height, 1, 10],
    size_gain: [width, height, 1, 0],
    time: [0.25, 0, 0, 0.9], exposure: [1, 0, 0, 0], adapt: [-2, 2, 3, 1],
    timing: [0.25, 0, 0, 0], temporal: [0, 0, 0, 0],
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
  function depth(value, w = width, h = height) {
    const tex = device.createTexture({ size: [w, h], format: "depth32float",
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
    const { bindings, stages, vsCode, fsCode } = passes[name];
    if (!pipelines.has(name)) {
      const stage = (kind, code) => ({ module: moduleCache.get(code), entryPoint: stages.find(s => s.kind === kind).entry });
      pipelines.set(name, device.createRenderPipeline({ label: name, layout: "auto", vertex: stage("vertex", vsCode),
        fragment: { ...stage("fragment", fsCode), targets: [{ format, blend: name === "dust" ? {
          color: { srcFactor: "src-alpha", dstFactor: "one" },
          alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha" },
        } : undefined }] } }));
    }
    const pipeline = pipelines.get(name);
    const textures = { src, glow: black, auto_tex: white, aux: black, ...inputs };
    const entries = bindings.map(({ name: bname, kind, binding, minimum_size, fields }) => {
      if (bname === "post_sampler") return { binding, resource: sampler };
      if (bname === "light_tiles") return { binding, resource: { buffer: inputs.light_tiles } };
      if (kind !== "uniform" && kind !== "Uniform") {
        return { binding, resource: textures[bname].createView() };
      }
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
  out.gray = await Promise.all([color(), color({ exposure: [2, 0] }), color({}, image(0.36)),
    color({ exposure: [0.5, 0] }), color({ exposure: [1, 1] }, gray, { auto_tex: image(2, 1, 1) })].map(t => red(t)));
  const adapt = async (source, old, low = 0, high = 100) => {
    const histogram = draw("histogram", source, {}, {}, 64, 1);
    const gain = draw("adapt", histogram, { exposure: [0, low, high, 1], timing: [0.25, old ? 1 : 0] },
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
  const extract = (opts, flare = false) => draw(flare ? "bright_flare" : "bright", lamp, opts, {}, 32, 16);
  const light = extract({ bloom: [1, 1, 0, 1] });
  const down = draw("down", light, {}, {}, 16, 8);
  const spread = draw("up", down, { bloom: [1, 1, 0, 1] }, { aux: light }, 32, 16);
  const ghosts = extract({ flare: [1, 1, 0.5], flare_tint: [1, 0, 0] }, true);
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
  const motion = speed => center(draw("motion", point, { motion: [1, 50, 1 / 60] },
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

  // Real right-handed orthographic camera looking along -Z (depth 0 near, depth 1 far).
  const orthoInvVp = [1, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, -2, 0, 0, 0, 0, 1];
  const orthoBase = { inv_vp: orthoInvVp, size: [width, height, 1, 3], eye: [0, 0, 10, 1] };
  function depthStep(splitX, leftD, rightD, w = width, h = height) {
    const tex = device.createTexture({ size: [w, h], format: "depth32float",
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.RENDER_ATTACHMENT });
    const stepMod = device.createShaderModule({ code: `
      @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
        let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
        return vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
      }
      @fragment fn fs(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {
        return select(f32(${rightD}), f32(${leftD}), p.x < ${splitX});
      }` });
    const pipe = device.createRenderPipeline({ layout: "auto",
      vertex: { module: stepMod, entryPoint: "vs" },
      fragment: { module: stepMod, entryPoint: "fs", targets: [] },
      depthStencil: { format: "depth32float", depthWriteEnabled: true, depthCompare: "always" } });
    const enc = device.createCommandEncoder();
    const pass = enc.beginRenderPass({ colorAttachments: [], depthStencilAttachment: {
      view: tex.createView(), depthLoadOp: "clear", depthClearValue: 1, depthStoreOp: "store",
    } });
    pass.setPipeline(pipe);
    pass.draw(3);
    pass.end();
    queue.submit([enc.finish()]);
    return tex;
  }
  const rgbaAt = async (tex, x, y) => {
    const at = await read(tex);
    return [at(x, y, 0), at(x, y, 1), at(x, y, 2), at(x, y, 3)];
  };
  const runBent = async (dTex, x, y, strength = 1) => {
    const aoRaw = draw("ao", null, { ...orthoBase, ao: [strength, 0.5, 1] }, { depth_tex: dTex }, width, height);
    const denoised = draw("denoise", aoRaw, { ...orthoBase, ao: [strength, 0.5, 1] }, { depth_tex: dTex }, width, height);
    return rgbaAt(denoised, x, y);
  };
  const leftWallDepth = depthStep(32.0, 0.38, 0.5);
  const rightWallDepth = depthStep(32.0, 0.5, 0.38);
  out.bent = {
    flat: await runBent(depth(0.5), 32, 16, 1),
    leftWall: await runBent(leftWallDepth, 34, 16, 1),
    rightWall: await runBent(rightWallDepth, 29, 16, 1),
    zeroStrength: await runBent(leftWallDepth, 34, 16, 0),
    sky: await runBent(depth(1.0), 32, 16, 1),
  };
  const sampleAoGrid = async (frame, taaEnabled) => {
    const tex = draw("ao", null, {
      ...orthoBase,
      ao: [1, 0.5, 1],
      temporal: [frame, taaEnabled ? 1 : 0, 0, 0],
    }, { depth_tex: leftWallDepth }, width, height);
    const at = await read(tex);
    const vals = [];
    for (let y = 14; y <= 18; ++y) {
      for (let x = 33; x <= 37; ++x) {
        vals.push(at(x, y, 0), at(x, y, 2), at(x, y, 3));
      }
    }
    return vals;
  };
  const gridDiff = (a, b) => a.reduce((sum, v, i) => sum + Math.abs(v - b[i]), 0) / a.length;
  const aoOffF1 = await sampleAoGrid(1, false);
  const aoOffF2 = await sampleAoGrid(2, false);
  const aoOnF1 = await sampleAoGrid(1, true);
  const aoOnF2 = await sampleAoGrid(2, true);
  out.aoTemporal = {
    taaOffDiff: gridDiff(aoOffF1, aoOffF2),
    taaOnDiff: gridDiff(aoOnF1, aoOnF2),
  };

  const snapshot = await read(draw("snapshot", image(6.25), {}, { depth_tex: depth(0.999) }));
  out.snapshot = [snapshot(), snapshot(0, 0, 3)];
  // Orthographic light and camera looking along +Z, with the observer inside the test volume.
  const vp = [0.2, 0, 0, 0, 0, 0.2, 0, 0, 0, 0, 0.1, 0, 0, 0, 0.5, 1];
  const unitCamera = { size: [width, height, 0.1, 1],
    inv_vp: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0.9, 0, 0, 0, 0.1, 1] };
  const sun = { vp, sun_vp: vp, eye: [0, 0, 0, 1], sun_dir: [0, 0, 1, 1],
    medium: [0, 0, 0, 0.4], air: [6, 0, 1, 0], sun_power: [6, 4, 2, 1] };
  const open = depth(1);
  const haze = async (d, enabled) => {
    const sample = await read(draw("exterior", null, {
      ...unitCamera, eye: [0, 0, 0, 1], room_min: [-1, -1, -0.5, enabled], room_max: [1, 1, 0.5, 1],
      exterior: [1, 0.9, 0.75, 1],
    }, { depth_tex: d }));
    return sample(32, 16, 3);
  };
  out.exterior = [await haze(depth(0.25), 1), await haze(open, 1), await haze(open, 0)];
  const fog = sun_depth => {
    const camera = { ...sun, ...unitCamera };
    const aux = draw("scatter", null, camera, { depth_tex: open, sun_depth }, 32, 16);
    return center(draw("fog", image(0), camera, { depth_tex: open, aux }));
  };
  const dust = async (sun_depth, d, seconds = 0, power = 1) => {
    const sample = await read(draw("dust", null, { ...sun, air: [6, 0, power, seconds] },
      { depth_tex: d, sun_depth }));
    return Array.from({ length: width * height }, (_, i) => sample(i % width, Math.floor(i / width)));
  };
  const lit = await dust(open, open);
  const diff = pixels => pixels.reduce((sum, v, i) => sum + Math.abs(v - lit[i]), 0);
  out.sun = [await fog(depth(1, 64, 64)), await fog(depth(0, 64, 64)), Math.max(...lit),
    Math.max(...await dust(depth_tex, open)), Math.max(...await dust(open, depth_tex)),
    Math.max(...await dust(open, open, 2, 0)), diff(await dust(open, open, 2)), diff(await dust(open, open))];

  // Camera looking along +Z. A spot at x=1 shines across its central ray at z=3.
  const fogParams = { size: [width, height, 1, 6],
    inv_vp: [1 / 6, 0, 0, 0, 0, 1 / 6, 0, 0, 0, 0, 0, -5 / 6, 0, 0, 1, 1],
    eye: [0, 0, 0, 1], medium: [0, 0, 0, 0.1], air: [6, 0.3, 0, 0] };
  // In a 32 x 16 orthographic view the ray through (14, 4) starts at (13, -1, 0).
  // Its local volume includes this ray but excludes the center of the camera.
  const orthoFog = { ...fogParams, inv_vp: [16, 0, 0, 0, 0, 8, 0, 0, 0, 0, 5, 0, 0, 0, 1, 1],
    air: [22, 0.3, 0, 0], exterior: [0, 0, 0, 0.1], room_min: [11, -3, -1, 1], room_max: [15, 2, 8, 0] };
  const atlas = depth(1, 32, 64), blocker = depth(0, 32, 64);
  const stripe = depthStep(8, 1, 0, 32, 64); // Cone page 0 open, point -X page 1 occluded.
  const tiles = (opaque, frustum) => {
    const data = new Uint32Array([4, 2, ...Array(8).fill([opaque, frustum]).flat()]);
    const buffer = device.createBuffer({ size: data.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
    queue.writeBuffer(buffer, 0, data);
    return buffer;
  };
  const visible = tiles(0, 1), empty = device.createBuffer({ size: 16, usage: GPUBufferUsage.STORAGE });
  const beam = ({ point = false, axis = -1, frame = 0, power = 12, range = 4, slot = 0, pair = false,
    shadow = atlas, end = open, grid = visible, density = 0.1, parallel = false } = {}) => {
    const lights = new Float32Array(32 * 16), areas = new Float32Array(32 * 4);
    lights.set([parallel ? 14 : 1, parallel ? -1 : 0, 3, point ? 1 : 2, axis, 0, 0, range, power, power / 2, 0, 1,
      Math.cos(0.18), Math.cos(0.38), 0.07, 0], slot * 16);
    areas.set([8, 0.02, point ? 0.82 : -0.82 / Math.tan(0.38), 0.001], slot * 4);
    // Co-located lights use different shadow pages. With the striped atlas only one contributes.
    if (pair) {
      lights.copyWithin(31 * 16, 0, 16);
      lights[31 * 16 + 11] = 2;
      areas.copyWithin(31 * 4, 0, 4);
    }
    const mask = (1 << slot) | (pair ? 1 << 31 : 0);
    return draw("local_scatter", null, { ...(parallel ? orthoFog : fogParams), lights, areas,
      shadow_params: [pair ? 32 : slot + 1, 0, 0, 0],
      medium: [0, 0, 0, density], temporal: [frame, 0, mask & 65535, mask >>> 16] },
      { depth_tex: end, sun_depth: shadow, light_tiles: grid }, 16, 8);
  };
  const beamRed = opts => red(beam(opts), 8, 4);
  const volume = beam();
  const sideVolume = beam({ parallel: true });
  const pixel = await read(volume);
  const compose = d => center(draw("fog_local", image(0), fogParams,
    { depth_tex: d, aux: image([1, 6, 0, 1], 32, 16), local_scatter: volume }));
  out.fogLocal = {
    spot: pixel(8, 4), green: pixel(8, 4, 1), point: await beamRed({ point: true }),
    repeat: await beamRed({ frame: 19 }), twice: await beamRed({ power: 24 }),
    untiled: await beamRed({ grid: empty }), highBit: await beamRed({ slot: 31, grid: tiles(0, 1 << 31) }),
    composite: await compose(open),
    parallel: await red(sideVolume, 14, 4),
    parallelComposite: await red(draw("fog_local", image(0), orthoFog,
      { depth_tex: open, aux: image([1, 6, 0, 1], 32, 16), local_scatter: sideVolume }), 58, 18),
    firstPage: await beamRed({ shadow: stripe }),
    pair: await beamRed({ pair: true, grid: empty }),
    split: await beamRed({ pair: true, shadow: stripe, grid: tiles(0, 0x80000001) }),
    dark: await Promise.all([
      beamRed({ shadow: blocker }), beamRed({ shadow: blocker, point: true }),
      beamRed({ shadow: stripe, point: true, range: 1.24 }),
      beamRed({ axis: 1 }), beamRed({ end: depth(0.25) }), beamRed({ range: 0.25 }),
      beamRed({ grid: tiles(1, 0) }), beamRed({ density: 0 }), beamRed({ power: 0 }),
      red(sideVolume, 8, 4), red(beam({ parallel: true, end: depth(0.25) }), 14, 4),
      compose(depth(0.25)), // No coarse depth agrees with the foreground.
    ]),
  };
  // 20 x 10, eye at 0 looking along +Z. Pixel (0, 0) of a 4 x 1 target ends at
  // (7.5, 0, 10). The erroneous center-eye ray crosses (1.5, 0, 2) instead of (7.5, 0, 2).
  const sideRay = { ...fogParams, size: [width, height, 1, 10], air: [4, 0.3, 0, 0],
    inv_vp: [-10, 0, 0, 0, 0, 5, 0, 0, 0, 0, 9, 0, 0, 0, 1, 1] };
  const roomFog = { ...sideRay, room_min: [6, -2, -1, 1], room_max: [9, 2, 6, 0], exterior: [1, 1, 1, 0.1],
    sun_dir: [0, 0, 1, 1], sun_power: [1, 0, 0, 1],
    sun_vp: [0.1, 0, 0, 0, 0, 0.2, 0, 0, 0, 0, 0.05, 0, 0, 0, 0.1, 1] };
  const pointAt = (x, grid, camera = sideRay, end = open) => draw("local_scatter", null,
    { ...camera, lights: [x, 0, 2, 1, 0, 0, -1, 1, 12, 0, 0, 1, 1, 1, 0.07, 0],
      areas: [8, 0.02, 0.82, 0.001], temporal: [0, 0, 1, 0], shadow_params: [1, 0, 0, 0] },
    { depth_tex: end, sun_depth: atlas, light_tiles: grid }, 4, 1);
  const edgePoint = pointAt(7.5, visible, roomFog);
  const onAxis = await read(edgePoint);
  // Only the edge of the sun map is lit. Starting at the center eye would sample the blocker.
  const sunAux = draw("scatter", null, roomFog,
    { depth_tex: open, sun_depth: depthStep(48, 0, 1, 64, 64) }, 4, 1);
  const sideSun = await read(sunAux);
  const exteriorAt = await read(draw("exterior", null, roomFog, { depth_tex: open }, 4, 1));
  const composeSide = name => red(draw(name, image(0), roomFog,
    { depth_tex: open, aux: sunAux, local_scatter: edgePoint }, 4, 1));
  out.orthoFog = {
    forward: await red(pointAt(7.5, empty)), tiled: onAxis(), localPath: onAxis(0, 0, 3),
    sunPath: sideSun(0, 0, 1), sunVisibility: sideSun(),
    sunOnly: await composeSide("fog"), composite: await composeSide("fog_local"),
    exterior: exteriorAt(0, 0, 3), outside: exteriorAt(1, 0, 3),
    dark: [await red(pointAt(1.5, empty)), await red(pointAt(1.5, tiles(0, 0))),
      await red(pointAt(7.5, empty, sideRay, depth(0))),
      await red(pointAt(7.5, visible, { ...roomFog, room_max: [9, 2, 1, 0] }))],
  };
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
  const grain = frame => read(draw("final", mid, { finish: [1, 1], timing: [frame] }));
  const a = await grain(1), b = await grain(2), c = await grain(1);
  const delta = fn => Array.from({ length: width }, (_, x) => Math.abs(a(x) - fn(x))).reduce((s, d) => s + d) / width;
  const edge = image(x => x === 32 ? 0.5 : 0);
  out.finish = [delta(b), delta(c), await center(draw("final", edge, { finish: [0, 1, 3, 0.05] })),
    await red(draw("final_srgb", mid, {}))];
  const error = await device.popErrorScope();
  device.destroy();
  if (error) throw Error(error.message);
  return out;
}

test("WebGPU lit directional specular occlusion responses", { timeout: 90000 }, async (t) => {
  const library = await loadFlxShd02("dist/editor/shaders.fshader");
  const litShader = library.shaders.find(
    s => s.name === "StandardLit" || s.path === "engine/surface/lit.shader.toml" || s.path === "engine/lit.shader.toml"
  );
  assert.ok(litShader, "StandardLit must exist in FLXSHD02");
  const unwrapVal = (val) => {
    if (val && typeof val === "object") {
      if ("Bool" in val) return val.Bool;
      if ("Int" in val) return val.Int;
      if ("Str" in val) return val.Str;
    }
    return val;
  };
  const withStages = v => ({
    ...v,
    vsCode: library.wgslOf(v, "vertex"),
    fsCode: library.wgslOf(v, "fragment"),
    vsEntry: v.stages.find(s => s.kind === "vertex").entry,
    fsEntry: v.stages.find(s => s.kind === "fragment").entry,
  });
  const findLighting = model => {
    const v = library.variants.find(v => v.role === "tiled_lighting" && unwrapVal(v.values.DEFERRED_SHADING_MODEL) === model);
    assert.ok(v, `missing tiled lighting variant ${model}`);
    return withStages(v);
  };
  const findLit = (wantOverrides = {}, role = "forward_opaque") => {
    const defaults = { SHADING_MODEL: 1, AO_SOURCE: 0 };
    const v = litShader.variants.find(v => {
      if (v.role !== role) return false;
      const vals = v.values || {};
      for (const [k, raw] of Object.entries(vals)) {
        const actual = unwrapVal(raw);
        const expected = k in wantOverrides ? wantOverrides[k] : (k in defaults ? defaults[k] : false);
        if (actual !== expected) return false;
      }
      for (const [k, expected] of Object.entries(wantOverrides)) {
        if (unwrapVal(vals[k]) !== expected) return false;
      }
      return true;
    });
    assert.ok(v, `StandardLit ${role} variant ${JSON.stringify(wantOverrides)} must exist in FLXSHD02`);
    return withStages(v);
  };
  const variants = {
    base: findLit({}),
    coat: findLit({ SHADING_MODEL: 2 }),
    cloth: findLit({ SHADING_MODEL: 3 }),
    occlusion: findLit({ AO_SOURCE: 2 }),
    normalCloth: findLit({ USE_NORMAL_MAP: true, SHADING_MODEL: 3 }),
    foliageCloth: findLit({ SHADING_MODEL: 3 }),
    gbBase: findLit({}, "deferred"),
    gbCoat: findLit({ SHADING_MODEL: 2 }, "deferred"),
    gbLeaf: findLit({ SHADING_MODEL: 5 }, "deferred"),
    generic: findLighting(0),
    resolveBase: findLighting(1),
    resolveCoat: findLighting(2),
    resolveLeaf: findLighting(5),
  };
  // Reproduce the native DXIL fragment input (W) using WebGPU (1/W).
  // Only replace argument 7 (position) of the generated make_fragment_in call.
  // All rasterization, capture and receiver code still comes from the shipped shaders.
  const positionArg = /(\b\w*make_fragment_in\((?:\s*\w+\.\w+\s*,){6}\s*)(\w+\.\w+)(?=\s*,)/g;
  assert.equal([...variants.base.fsCode.matchAll(positionArg)].length, 1, "expected one generated fragment position argument");
  const dxInput = variants.base.fsCode.replace(positionArg, "$1vec4<f32>($2.xyz, 1.0 / $2.w)");
  variants.nativeW = { ...variants.base, fsCode: dxInput };
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("http://localhost/");
    const r = await page.evaluate(measureLitSpecularOcclusion, { variants, litLayout: litShader.layout });
    t.diagnostic("lit SO " + JSON.stringify(r));
    for (const [k, v] of Object.entries(r)) {
      assert.ok(Number.isFinite(v), k + " must be finite: " + v);
    }

    await t.test("irradiance volume replaces ambient, keeps direct light and yields to lightmaps", () => {
      assert.ok(r.probeOn > r.ambientOnly * 3);
      assert.ok(Math.abs(r.probeOn - r.probeNoAmbient) < .001);
      assert.ok(r.probeDirect > r.probeOn + .05);
      assert.ok(Math.abs((r.probeDirect - r.probeOn) - (r.ambientDirect - r.ambientOnly)) < .002);
      assert.ok(r.bakedWithoutProbe > 0 && Math.abs(r.bakedWithProbe - r.bakedWithoutProbe) < .001);
    });
    await t.test("local reflections replace global specular on the base, coat, sheen and baked surfaces", () => {
      for (const [local, sky] of [[r.localBase, r.iblOpen], [r.localCoat, r.coatOpen],
        [r.localSheen, r.sheenOpen], [r.localBaked, r.iblOpen]]) {
        assert.ok(Math.abs(local / sky - .25) < .004, "local " + local + ", sky " + sky);
      }
      assert.ok(Math.abs(r.localOutside - r.iblOpen) < .001);
      assert.ok(Math.abs(r.localPlanar - r.planarOpen) < .001);
      assert.ok(Math.abs(r.singleProbe - r.iblOpen) < .001);
    });
    await t.test("dual irradiance and reflections share a reversible, view-local blend", () => {
      assert.ok(r.dualOn > r.probeOn);
      assert.ok(Math.abs(r.dualOff / r.dualOn - .25) < .002);
      assert.ok(Math.abs(r.dualHalf - (r.dualOn + r.dualOff) * .5) < .001);
      assert.ok(Math.abs(r.dualReverse - (.75 * r.dualOn + .25 * r.dualOff)) < .001);
      assert.equal(r.dualRestored, r.dualOn);
      assert.equal(r.singleGridOff, r.probeOn);
      assert.equal(r.singleAtlasOff, r.localBase);
    });
    await t.test("dual lightmaps replace diffuse probes and blend in linear light alongside local reflections", () => {
      // White dielectric, f0=.04 and the test's shared BRDF LUT (.9, .05).
      const glossy = .04 * .9 + .05;
      const diffuse = .5 * .5 * (1 - glossy);
      assert.ok(Math.abs(r.dualBakedOn - (diffuse + glossy)) < .002);
      assert.ok(Math.abs(r.dualBakedHalf - (r.dualBakedOn + r.dualBakedOff) * .5) < .001);
      assert.ok(Math.abs(r.dualBakedOff / r.dualBakedOn - .25) < .002);
      assert.ok(Math.abs(r.staticBakedOff - (diffuse + glossy * .25)) < .002);
    });
    await t.test("baked light occluders feather and multiply in linear RGB, preserving horizon and reflections", () => {
      assert.ok(Math.abs(r.mapCenter - r.bakedWithProbe * .625) < .001);
      // At 1/4 of the inward feather, smoothstep is 5/32.
      assert.ok(Math.abs(r.mapFeather - r.bakedWithProbe * (1 - 5 / 32)) < .001);
      assert.ok(Math.abs(r.mapOverlap - r.bakedWithProbe * .25) < .001);
      assert.equal(r.mapOutside, r.bakedWithProbe);
      assert.equal(r.mapVolumeOnly, r.bakedWithProbe);
      assert.ok(r.fallbackHorizonOccluded > 0);
      assert.equal(r.mapHorizon, r.fallbackHorizonOccluded);
      const glossy = .04 * .9 + .05;
      const blendedDiffuse = (.5 ** 2 + .25 ** 2) * .5 * (1 - glossy);
      assert.ok(Math.abs(r.dualMapOccluded - (blendedDiffuse * .75 + glossy * .625)) < .002);
    });
    await t.test("occluding a valid volume keeps direct light and missing-volume fallback intact", () => {
      assert.equal(r.probeMapOnly, r.probeOn);
      assert.ok(Math.abs(r.probeOccluded) < .001);
      assert.ok(Math.abs(r.directOccluded - (r.probeDirect - r.probeOn)) < .002);
      assert.ok(r.ambientOnly > .05);
      assert.equal(r.ambientOccluded, r.ambientOnly);
    });
    await t.test("base IBL specular separates aligned vs blocked bent normal at equal scalar AO", () => {
      assert.ok(r.iblOpen > 0.05, "open IBL specular should be visible: " + r.iblOpen);
      assert.ok(r.iblOpen > r.iblBlocked * 3.0, `iblOpen=${r.iblOpen} should far exceed iblBlocked=${r.iblBlocked}`);
    });
    await t.test("clearcoat IBL specular responds directionally to bent normal", () => {
      assert.ok(r.coatOpen > 0.05, "open clearcoat should be visible: " + r.coatOpen);
      assert.ok(r.coatOpen > r.coatBlocked * 3.0, `coatOpen=${r.coatOpen} should far exceed coatBlocked=${r.coatBlocked}`);
    });
    await t.test("glTF sheen IBL responds directionally to bent normal", () => {
      assert.ok(r.sheenOpen > 0.05, "open sheen should be visible: " + r.sheenOpen);
      assert.ok(r.sheenOpen > r.sheenBlocked * 2.0, `sheenOpen=${r.sheenOpen} should exceed sheenBlocked=${r.sheenBlocked}`);
    });
    await t.test("unshadowed rectangle light specular responds directionally to bent normal", () => {
      assert.ok(r.rectOpen > 0.05, "open rect light should be visible: " + r.rectOpen);
      assert.ok(r.rectOpen > r.rectBlocked * 3.0, `rectOpen=${r.rectOpen} should far exceed rectBlocked=${r.rectBlocked}`);
    });
    await t.test("unshadowed baked punctual light specular responds directionally while shadowed light is unchanged", () => {
      assert.ok(r.punctualOpen > 0.05, "open punctual specular should be visible: " + r.punctualOpen);
      assert.ok(r.punctualOpen > r.punctualBlocked * 3.0, `punctualOpen=${r.punctualOpen} should far exceed punctualBlocked=${r.punctualBlocked}`);
      assert.ok(Math.abs(r.shadowedOpen - r.shadowedBlocked) < 1e-4, `shadowed light should not be altered by screen SO: ${r.shadowedOpen} vs ${r.shadowedBlocked}`);
    });
    await t.test("1x1 white screen_ao fallback applies scalar specular occlusion from material and baked horizon", () => {
      assert.ok(r.fallbackOpen > 0.05, "fallback open IBL should be visible: " + r.fallbackOpen);
      assert.ok(r.fallbackMatOccluded < r.fallbackOpen * 0.245,
        `grazing material occlusion should apply Lagarde scalar SO: ${r.fallbackMatOccluded} vs ${r.fallbackOpen}`);
      assert.ok(r.fallbackHorizonOccluded < r.fallbackOpen * 0.245,
        `grazing baked horizon should apply Lagarde scalar SO: ${r.fallbackHorizonOccluded} vs ${r.fallbackOpen}`);
    });
    await t.test("planar reflection preserves resolved reflection without over-darkening from blocked bent normal", () => {
      assert.ok(r.planarOpen > 0.05, "planar reflection should be visible: " + r.planarOpen);
      assert.ok(r.planarBlocked > r.planarOpen * 0.85,
        `planar reflection should not be darkened by blocked bent normal: ${r.planarBlocked} vs ${r.planarOpen}`);
    });
    await t.test("projected capture depth drives planar blur and normal distortion", () => {
      assert.equal(r.nearAlpha, 3);
      assert.equal(r.farAlpha, 5);
      assert.equal(r.nativeAlpha, r.farAlpha);
      assert.equal(r.orthoAlpha, 3);
      assert.ok(Math.abs(r.lensAlpha - 2 / 1.5) < .002);
      assert.ok(r.nearStripe > .1 && r.farStripe > r.nearStripe * .8);
      assert.ok(r.farBlur > 0 && r.farBlur < r.farStripe * .3, "a distant stripe must spread with roughness");
      assert.ok(r.farTilt < r.nearStripe * .1, "a tilted normal must move the distant stripe off center");
    });
    await t.test("grazing glossy surface with mild unbent AO avoids directional SO blackout", () => {
      assert.ok(r.grazingOpen > 0.05, "grazing open IBL should be visible: " + r.grazingOpen);
      assert.ok(r.grazingMildOccluded > r.grazingOpen * 0.65,
        `grazing glossy mild AO=0.88 should not black out: ${r.grazingMildOccluded} vs ${r.grazingOpen}`);
    });
    await t.test("soft_shadow clamps receiver-plane slope to avoid leaking through thin grazing occluders", () => {
      assert.ok(r.sunLit > 0.5, "unoccluded grazing sun should illuminate receiver: " + r.sunLit);
      assert.ok(r.sunShadowed < 0.02,
        `grazing receiver behind solid 9cm wall should stay shadowed without slope leak: ${r.sunShadowed} (lit=${r.sunLit})`);
    });
    await t.test("rectangle light behind receiver geometric plane does not leak specular reflection", () => {
      assert.ok(r.rectBehind < 1e-3,
        `rect light strictly behind geometric plane should be occluded: ${r.rectBehind}`);
    });
    await t.test("backlit normal-mapped surface respects geometric shadow terminator while preserving cloth translucency", () => {
      assert.ok(r.terminatorOpaque < 1e-3,
        `normal map facing backlit sun behind geom_n should not leak direct specular/diffuse: ${r.terminatorOpaque}`);
      assert.ok(r.terminatorTranslucent > 0.04,
        `back-side cloth translucency scatter should stay visible behind geom_n: ${r.terminatorTranslucent}`);
    });
    await t.test("specular AA measures the normal change on each row and column of a pixel quad", () => {
      assert.ok(r.quadFlat > 1 && Math.abs(r.quadFlat - r.quadDiagonal) < .02 * r.quadFlat);
      assert.ok(r.quadAbove > 0 && r.quadAbove < .2 * r.quadFlat);
      assert.ok(r.quadLeft > 0 && r.quadLeft < .2 * r.quadFlat);
      assert.ok(Math.abs(r.quadAbove - r.quadLeft) < .05 * r.quadAbove);
    });
    await t.test("a one-pixel post keeps the same light as a solid wall in both deferred paths", () => {
      assert.ok(r.postForward > .15);
      for (const value of [r.postWall, r.postBase, r.postGeneric, r.coatWall, r.coatGeneric]) {
        assert.ok(Math.abs(value - r.postForward) < .02 * r.postForward,
          `expected direct light ${r.postForward}, got ${value}`);
      }
      assert.equal(r.postCode, 0x81);
      assert.equal(r.coatCode, 0x82);
      assert.ok(r.legacyBase < .001 && r.legacyGeneric < .001);
    });
    await t.test("DefaultLit preserves the geometric terminator independently of the shading normal", () => {
      assert.equal(r.octX, Math.round(65535 * (.5 + .5 * 12 / 19)));
      assert.equal(r.octY, Math.round(65535 * (.5 + .5 * 4 / 19)));
      assert.ok(r.tiltBase < .001 && r.tiltGeneric < .001);
      // smoothstep(0, .15, dot(normalize(12,4,3), normalize(-.2,0,1))).
      // Reading the two high bytes alone gives .255 instead of .218.
      assert.ok(Math.abs(r.grazingRatio - .218) < .005);
    });
    await t.test("foliage keeps the baked horizon beside two 12-bit normal components", () => {
      assert.equal(r.leafCode, 0x85);
      assert.equal(r.leafHorizon, Math.round(255 * .25));
      assert.equal(r.leafX, Math.round(4095 * (.5 + .5 * 12 / 19)));
      assert.equal(r.leafY, Math.round(4095 * (.5 + .5 * 4 / 19)));
      assert.ok(r.leafBase < .001 && r.leafGeneric < .001);
      assert.ok(Math.abs(r.leafGrazingRatio - .213) < .005);
      assert.ok(Math.abs(r.legacyLeaf - r.postWall) < .02 * r.postWall);
    });
    await t.test("soft_shadow scales slope clamp at grazing incidence to avoid leaking across thin curtain folds", () => {
      assert.ok(r.foldLit > 0.1, "unoccluded grazing fold should still receive sunlight: " + r.foldLit);
      assert.ok(r.foldShadowed < 0.005,
        `grazing fold (nl=0.05) behind 2.5cm occluder should stay shadowed: ${r.foldShadowed} (lit=${r.foldLit})`);
    });
  } finally {
    await browser.close();
  }
});

async function measureLitSpecularOcclusion({ variants, litLayout }) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  const { queue } = device;
  const format = "rgba16float";
  const size = 9;
  const center = Math.floor(size / 2);
  const origin = [center, center];
  device.pushErrorScope("validation");

  const vertexBuffer = device.createBuffer({ size: 6 * 96, usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST });
  const quad = [[-1, -1], [1, -1], [1, 1], [-1, -1], [1, 1], [-1, 1]];
  const vRaw = new ArrayBuffer(6 * 96);
  const vF32 = new Float32Array(vRaw);
  const vU32 = new Uint32Array(vRaw);
  quad.forEach(([x, y], i) => {
    const o = i * 24;
    vF32.set([x, y, 0, 0, 0, 1, 1, 0, 0, 1, 0.5, 0.5, 0.5, 0.5, 1, 1, 1, 1, 0, 0, 0, 0], o);
    vU32[o + 22] = 0;
    vU32[o + 23] = 0;
  });
  queue.writeBuffer(vertexBuffer, 0, vRaw);

  // No emission or baked light. Ignore SceneColor to fit the default 32 B
  // attachment budget while retaining all four production GBuffer formats.
  const mrt = [null, "rgb10a2unorm", "rgba8unorm-srgb", "rgba8unorm", "rgba8unorm"]
    .map(format => format && device.createTexture({
      size: [size, size], format,
      usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_SRC | GPUTextureUsage.COPY_DST,
    }));
  const pipelines = new Map();
  for (const [key, variant] of Object.entries(variants)) {
    const gbuffer = variant.role === "deferred";
    const vsMod = device.createShaderModule({ code: variant.vsCode });
    const fsMod = variant.fsCode === variant.vsCode ? vsMod : device.createShaderModule({ code: variant.fsCode });
    for (const mod of vsMod === fsMod ? [vsMod] : [vsMod, fsMod]) {
      const errors = (await mod.getCompilationInfo()).messages.filter(m => m.type === "error");
      if (errors.length) throw Error(`${key}: ${errors.map(m => m.message).join("\n")}`);
    }
    pipelines.set(key, device.createRenderPipeline({
      layout: "auto",
      vertex: {
        module: vsMod,
        entryPoint: variant.vsEntry,
        buffers: variant.role === "tiled_lighting" ? [] : [{
          arrayStride: 96,
          attributes: [
            { shaderLocation: 0, offset: 0, format: "float32x3" },
            { shaderLocation: 1, offset: 12, format: "float32x3" },
            { shaderLocation: 2, offset: 24, format: "float32x4" },
            { shaderLocation: 3, offset: 40, format: "float32x2" },
            { shaderLocation: 4, offset: 48, format: "float32x2" },
            { shaderLocation: 5, offset: 56, format: "float32x4" },
            { shaderLocation: 6, offset: 72, format: "float32x4" },
            { shaderLocation: 7, offset: 88, format: "uint32x2" },
          ],
        }],
      },
      fragment: {
        module: fsMod,
        entryPoint: variant.fsEntry,
        targets: gbuffer ? mrt.map(tex => tex && ({ format: tex.format })) : [{ format }],
      },
      depthStencil: gbuffer ? { format: "depth32float", depthWriteEnabled: true, depthCompare: "always" } : undefined,
      primitive: { topology: "triangle-list", cullMode: "none" },
    }));
  }

  const linearSampler = device.createSampler({ minFilter: "linear", magFilter: "linear", addressModeU: "repeat", addressModeV: "repeat" });
  const clampSampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const pointSampler = device.createSampler({ minFilter: "nearest", magFilter: "nearest" });
  const shadowSampler = device.createSampler({ compare: "less" });
  const userGlobalsBuf = device.createBuffer({ size: 256, usage: GPUBufferUsage.UNIFORM });
  const tex2d = (rgba, w = 1, h = 1) => {
    const tex = device.createTexture({
      size: [w, h], format,
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
    });
    const data = new Float16Array(w * h * 4);
    for (let i = 0; i < w * h; ++i) data.set(rgba, i * 4);
    queue.writeTexture({ texture: tex }, data, { bytesPerRow: w * 8 }, [w, h]);
    return tex;
  };
  const texCube = (rgba) => {
    const tex = device.createTexture({
      size: [1, 1, 6], format,
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
    });
    const data = new Float16Array(6 * 4);
    for (let i = 0; i < 6; ++i) data.set(rgba, i * 4);
    queue.writeTexture({ texture: tex }, data, { bytesPerRow: 8, rowsPerImage: 1 }, [1, 1, 6]);
    return tex;
  };
  const depthTex = (clearDepth = 1, dim = 1) => {
    const tex = device.createTexture({
      size: [dim, dim], format: "depth32float",
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.RENDER_ATTACHMENT,
    });
    const enc = device.createCommandEncoder();
    enc.beginRenderPass({ colorAttachments: [], depthStencilAttachment: {
      view: tex.createView(), depthLoadOp: "clear", depthClearValue: clearDepth, depthStoreOp: "store",
    } }).end();
    queue.submit([enc.finish()]);
    return tex;
  };

  const black2d = tex2d([0, 0, 0, 1]);
  const white2d = tex2d([1, 1, 1, 1]);
  const brdf2d = tex2d([0.9, 0.05, 0, 1]);
  const blackCube = texCube([0, 0, 0, 1]);
  const brightCube = texCube([4, 4, 4, 1]);
  const dummyDepth = depthTex();
  const postDepth = depthTex(1, size);
  const emptyTiles = device.createBuffer({ size: 16, usage: GPUBufferUsage.STORAGE });
  const target = device.createTexture({
    size: [size, size], format,
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });

  const packStruct = (meta, values) => {
    const buf = new ArrayBuffer(meta.minimum_size);
    const f32 = new Float32Array(buf);
    const u32 = new Uint32Array(buf);
    for (const field of meta.fields) {
      const val = values[field.name];
      if (val === undefined) continue;
      if (val instanceof Uint32Array) u32.set(val, field.offset / 4);
      else if (typeof val === "number") f32[field.offset / 4] = val;
      else f32.set(val, field.offset / 4);
    }
    return buf;
  };

  const packMaterialHeap = (layout, values) => {
    const stride = Math.max(layout.stride_bytes || 16, 16);
    const buf = new ArrayBuffer(stride);
    const u8 = new Uint8Array(buf);
    const view = new DataView(buf);
    for (const p of layout.params) {
      if (Array.isArray(p.default_bytes)) {
        for (let i = 0; i < Math.min(p.default_bytes.length, p.size); ++i) {
          u8[p.offset + i] = p.default_bytes[i] & 0xff;
        }
      }
      const val = values[p.name];
      if (val === undefined) continue;
      if (p.ty === "u32") view.setUint32(p.offset, Number(val) >>> 0, true);
      else if (p.ty === "i32") view.setInt32(p.offset, Number(val) | 0, true);
      else if (p.ty === "bool") view.setUint32(p.offset, val ? 1 : 0, true);
      else if (typeof val === "number") view.setFloat32(p.offset, val, true);
      else if (Array.isArray(val)) {
        const count = Math.min(val.length, Math.floor(p.size / 4));
        for (let i = 0; i < count; ++i) view.setFloat32(p.offset + i * 4, val[i], true);
      }
    }
    return buf;
  };

  const packObject192 = (obj) => {
    const buf = new ArrayBuffer(192);
    const f32 = new Float32Array(buf);
    const u32 = new Uint32Array(buf);
    const id3x4 = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0];
    f32.set(obj.model_rows ?? id3x4, 0);
    // normal_meta: 3 columns of normal_to_world in .xyz, with baked_scale / flags_bits / excluded_lights in .w.
    const bakedScale = obj.baked_scale ?? (obj.lighting ? obj.lighting[0] : 0);
    const receiveShadow = obj.receive_shadow ?? (obj.lighting ? obj.lighting[1] > 0.5 : true);
    const excludedLights = obj.excluded_lights ?? (obj.lighting ? obj.lighting[2] : 0);
    const planarIndex = obj.planar_index ?? null;
    let flagsBits = (1 << 1); // OBJECT_FLAG_STANDARD_VERTEX_PATH
    if (receiveShadow) flagsBits |= (1 << 2);
    if (obj.dual_state) flagsBits |= (1 << 6);
    if (planarIndex !== null && planarIndex >= 0 && planarIndex < 8) {
      flagsBits |= ((planarIndex + 1) << 8);
    }
    f32.set([1, 0, 0, bakedScale], 12);
    f32.set([0, 1, 0, 0], 16);
    u32[19] = flagsBits >>> 0;
    f32.set([0, 0, 1, 0], 20);
    u32[23] = excludedLights >>> 0;
    f32.set(obj.prev_model_rows ?? id3x4, 24);
    f32.set(obj.lightmap_uv ?? [1, 1, 0, 0], 36);
    f32.set(obj.custom_data ?? [0, 0, 0, 0, 0, 0, 0, 0], 40);
    return buf;
  };

  // Perspective-flagged VP that maps z=0 quad directly to NDC [-1,1]^2 with w=1.
  const vp = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, -1, 0, 0, 0.5, 1];
  const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];

  async function renderPixels({
    variantKey = "base", view = {}, material = {}, object = {}, textures = {},
    volume = emptyTiles, channel = 0, post = false, deferred = {},
  }) {
    const variant = variants[variantKey];
    const gbuffer = variant.role === "deferred";
    const lighting = variant.role === "tiled_lighting";
    const pipeline = pipelines.get(variantKey);
    const bindingOf = name => variant.bindings.find(b => b.name === name);
    const viewMeta = bindingOf("view");
    const objMeta = bindingOf("objects");

    const uniform = (meta, values) => {
      const buffer = device.createBuffer({ size: meta.minimum_size, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
      queue.writeBuffer(buffer, 0, packStruct(meta, values));
      return buffer;
    };
    const viewBuf = uniform(viewMeta, {
      view_projection: vp,
      shadow_view_projection: identity,
      eye: [-0.6, 0, 0.8, 0],
      light_direction: [0, 0, 1, 0],
      light_color: [0, 0, 0, 0],
      shadow_params: [0, 0, 0, 0],
      ibl_ambient: [0, 0, 0, 1],
      env_params: [0, 1, 1, 0],
      probe_position: [0, 0, 0, 0],
      reflection: [0.1, 10, 5, 0],
      planar_plane: [0, 0, 0, 0],
      planar_transform: [0, 0, 0, 0],
      ...view,
    });

    const matData = packMaterialHeap(litLayout, {
      base_color: [0, 0, 0, 1],
      metallic: 0,
      roughness: 0.22,
      specular: 0.5,
      specular_color: [1, 1, 1, 1],
      ior: 1.5,
      normal_scale: 1,
      occlusion_strength: 1,
      alpha_cutoff: 0.5,
      uv_transform: [1, 1, 0, 0],
      emissive_factor: [0, 0, 0, 1],
      emissive_strength: 1,
      coat_weight: 0,
      coat_roughness: 0.12,
      sheen: 0,
      sheen_color: [0, 0, 0, 0.5],
      sheen_roughness: 0.5,
      translucency: 0,
      ...material,
    });
    const matBuf = device.createBuffer({ size: matData.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
    queue.writeBuffer(matBuf, 0, matData);

    const objData = packObject192(object);
    const objBuf = device.createBuffer({ size: Math.max(objMeta?.minimum_size ?? 0, objData.byteLength), usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
    queue.writeBuffer(objBuf, 0, objData);

    const tMap = {
      shadow_map: dummyDepth,
      irradiance_map: blackCube,
      prefilter_map: brightCube,
      brdf_lut: brdf2d,
      screen_ao: white2d,
      reflection_depth: lighting ? postDepth : dummyDepth,
      gb_a: mrt[1], gb_b: mrt[2], gb_c: mrt[3], gb_d: mrt[4],
      plane0: black2d, plane1: black2d, plane2: black2d, plane3: black2d,
      reflection_velocity: black2d,
      reflection_history: black2d,
      base_color_map: white2d,
      normal_map: white2d,
      metallic_roughness_map: white2d,
      occlusion_map: white2d,
      emissive_map: white2d,
      detail_map: white2d,
      lightmap: tex2d([0, 0, 0, 1]),
      planar_color: black2d,
      ...textures,
    };

    const groupBindings = g => variant.bindings.filter(b => b.group === g).map(({ name, binding }) => {
      if (name === "view") return { binding, resource: { buffer: viewBuf } };
      if (name === "deferred_params" || name === "planar_receivers") {
        return { binding, resource: { buffer: uniform(bindingOf(name), deferred) } };
      }
      if (name === "user_globals") return { binding, resource: { buffer: userGlobalsBuf } };
      if (name === "material_heap" || name === "materials") return { binding, resource: { buffer: matBuf } };
      if (name === "objects") return { binding, resource: { buffer: objBuf } };
      if (name === "light_tiles") return { binding, resource: { buffer: emptyTiles } };
      if (name === "irradiance_volume") return { binding, resource: { buffer: volume } };
      if (name === "shadow_sampler") return { binding, resource: shadowSampler };
      if (name === "sampler_linear_clamp") return { binding, resource: clampSampler };
      if (name === "sampler_point_clamp") return { binding, resource: pointSampler };
      if (name === "ibl_sampler" || name === "sampler_linear_repeat" || name === "sampler_aniso_repeat") {
        return { binding, resource: linearSampler };
      }
      const tex = tMap[name];
      const viewOpts = (name === "irradiance_map" || name === "prefilter_map") ? { dimension: "cube" } : undefined;
      return { binding, resource: tex.createView(viewOpts) };
    });

    const enc = device.createCommandEncoder();
    const pass = enc.beginRenderPass({
      colorAttachments: (gbuffer ? mrt : [target]).map(tex => tex && ({
        view: tex.createView(), loadOp: "clear", clearValue: [0, 0, 0, 0], storeOp: "store",
      })),
      depthStencilAttachment: gbuffer ? {
        view: postDepth.createView(), depthLoadOp: "clear", depthClearValue: .8, depthStoreOp: "store",
      } : undefined,
    });
    pass.setPipeline(pipeline);
    if (post) pass.setScissorRect(center, 0, 1, size);
    if (!lighting) pass.setVertexBuffer(0, vertexBuffer);
    for (let g = 0; g < 3; ++g) {
      const entries = groupBindings(g);
      if (entries.length === 0) continue;
      pass.setBindGroup(g, device.createBindGroup({
        layout: pipeline.getBindGroupLayout(g),
        entries,
      }));
    }
    pass.draw(lighting ? 3 : 6);
    pass.end();
    const bytesPerRow = 256;
    const readBuf = device.createBuffer({ size: bytesPerRow * size, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    if (gbuffer) {
      for (const i of [1, 3, 4]) {
        enc.copyTextureToBuffer({ texture: mrt[i], origin }, { buffer: readBuf, offset: i * 4 }, [1, 1]);
      }
    } else {
      enc.copyTextureToBuffer({ texture: target }, { buffer: readBuf, bytesPerRow }, [size, size]);
    }
    queue.submit([enc.finish()]);
    await readBuf.mapAsync(GPUMapMode.READ);
    const raw = readBuf.getMappedRange().slice(0);
    readBuf.destroy();
    if (gbuffer) {
      const pixel = i => new Uint8Array(raw, i * 4, 4);
      return { a: pixel(1), c: pixel(3), d: pixel(4) };
    }
    const data = new Float16Array(raw);
    return (x, y) => data[y * (bytesPerRow / 2) + x * 4 + channel];
  }

  async function renderCenter(options) {
    return (await renderPixels(options))(center, center);
  }

  const aoOpen = tex2d([0.45, 0.6, 0, 0.8], size, size);
  const aoBlocked = tex2d([0.45, -0.6, 0, 0.8], size, size);
  const sheenEye = [-0.95, 0, 0.31225, 0];
  const aoSheenOpen = tex2d([0.45, 0.95, 0, 0.31225], size, size);
  const aoSheenBlocked = tex2d([0.45, -0.95, 0, 0.31225], size, size);

  const iblOpen = await renderCenter({ textures: { screen_ao: aoOpen } });
  const iblBlocked = await renderCenter({ textures: { screen_ao: aoBlocked } });

  const coatMat = {
    specular: 0,
    specular_color: [0, 0, 0, 0],
    coat_weight: 1,
    coat_roughness: 0.12,
  };
  const coatOpen = await renderCenter({ variantKey: "coat", material: coatMat, textures: { screen_ao: aoOpen } });
  const coatBlocked = await renderCenter({ variantKey: "coat", material: coatMat, textures: { screen_ao: aoBlocked } });

  const sheenMat = {
    specular: 0,
    specular_color: [0, 0, 0, 0],
    sheen_color: [1, 1, 1, 1],
    sheen_roughness: 0.3,
  };
  const sheenOpen = await renderCenter({ variantKey: "cloth", view: { eye: sheenEye }, material: sheenMat, textures: { screen_ao: aoSheenOpen } });
  const sheenBlocked = await renderCenter({ variantKey: "cloth", view: { eye: sheenEye }, material: sheenMat, textures: { screen_ao: aoSheenBlocked } });

  const rectView = {
    shadow_params: [1, 0, 0, 0],
    env_params: [0, 1, 0, 0],
    lights: [1.2, 0, 1.6, 3, -0.6, 0, -0.8, 10, 20, 20, 20, 0, 0, 0, 0.05, 1],
    areas: [0, 0.5, 0, 0.5],
  };
  const rectOpen = await renderCenter({ view: rectView, textures: { screen_ao: aoOpen } });
  const rectBlocked = await renderCenter({ view: rectView, textures: { screen_ao: aoBlocked } });

  const punctualView = (shadowTile) => ({
    shadow_params: [1, 0, 0, 0],
    env_params: [0, 1, 0, 0],
    lights: [1.2, 0, 1.6, 1, 0, 0, -1, 10, 20, 20, 20, shadowTile, 0, 0, 0.1, 1],
  });
  const bakedObj = { lighting: [1, 0, 0, 0] };
  const punctualOpen = await renderCenter({ view: punctualView(0), object: bakedObj, textures: { screen_ao: aoOpen } });
  const punctualBlocked = await renderCenter({ view: punctualView(0), object: bakedObj, textures: { screen_ao: aoBlocked } });
  const shadowedOpen = await renderCenter({ view: punctualView(1), object: bakedObj, textures: { screen_ao: aoOpen } });
  const shadowedBlocked = await renderCenter({ view: punctualView(1), object: bakedObj, textures: { screen_ao: aoBlocked } });

  const grazingEye = [-0.9, 0, 0.43589, 0];
  const fallbackOpen = await renderCenter({ view: { eye: grazingEye } });
  const fallbackMatOccluded = await renderCenter({
    variantKey: "occlusion",
    view: { eye: grazingEye },
    material: { occlusion_strength: 1 },
    textures: { occlusion_map: tex2d([0.25, 0.25, 0.25, 1]) },
  });
  const horizonCase = {
    view: { eye: grazingEye },
    object: { lighting: [1, 1, 0, 0] },
    textures: { lightmap: tex2d([0, 0, 0, 0.25]) },
  };
  const fallbackHorizonOccluded = await renderCenter(horizonCase);

  const planarView = { planar_receivers: [0, 0, 1, 0, 1, 1, 0, 0] };
  const planarObj = { planar_index: 0 };
  const planarTex = tex2d([3, 3, 3, 0], size, size);
  const planarMat = { roughness: 0.15 };
  const planarOpen = await renderCenter({ view: planarView, material: planarMat, object: planarObj, textures: { screen_ao: aoOpen, planar_color: planarTex } });
  const planarBlocked = await renderCenter({ view: planarView, material: planarMat, object: planarObj, textures: { screen_ao: aoBlocked, planar_color: planarTex } });

  // Capture the same opaque quad at W=1 and W=3. In the mirror the receiver
  // is at W=1, so these depths produce exactly zero and two units of travel.
  const captureAlpha = (z, projection = vp, lens = false, variantKey = "base") => renderCenter({
    channel: 3, variantKey,
    view: { view_projection: projection, planar_transform: [-1, 1, .25, Number(lens)], planar_plane: [0, 0, -1, 0] },
    object: { model_rows: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, z] },
  });
  const nearAlpha = await captureAlpha(0);
  const farAlpha = await captureAlpha(-2);
  const nativeAlpha = await captureAlpha(-2, vp, false, "nativeW");
  const orthoAlpha = await captureAlpha(-2, vp.map((x, i) => i === 11 ? 0 : x));
  const lensAlpha = await captureAlpha(-2, vp, true);
  const stripe = async (alpha, roughness, nx) => {
    const tex = tex2d([0, 0, 0, alpha], 129);
    queue.writeTexture({ texture: tex, origin: [64, 0, 0] }, new Float16Array([4, 4, 4, alpha]), { bytesPerRow: 8 }, [1, 1]);
    return renderCenter({
      variantKey: "normalCloth", view: { ...planarView, eye: [0, 0, 1, 0] },
      object: planarObj, material: { roughness },
      textures: { planar_color: tex, normal_map: tex2d([nx, .5, 1, 1]), screen_ao: aoOpen },
    });
  };
  const nearStripe = await stripe(nearAlpha, .43, .58);
  const farStripe = await stripe(farAlpha, .05, .5);
  const farBlur = await stripe(nativeAlpha, .43, .5);
  const farTilt = await stripe(nativeAlpha, .05, .58);

  // Grazing glossy bevel (12 deg elevation, roughness 0.14) with mild unbent AO = 0.88.
  const shallowEye = [-0.97815, 0, 0.20791, 0];
  const grazingMat = { roughness: 0.14 };
  const aoFull = tex2d([1.0, 0, 0, 1], size, size);
  const aoMild = tex2d([0.88, 0, 0, 1], size, size);
  const grazingOpen = await renderCenter({ view: { eye: shallowEye }, material: grazingMat, textures: { screen_ao: aoFull } });
  const grazingMildOccluded = await renderCenter({ view: { eye: shallowEye }, material: grazingMat, textures: { screen_ao: aoMild } });

  // Grazing directional sunlight against a solid 9cm blocker (depth 0.4985 vs receiver 0.50 in 59.5m ortho).
  const shadowDim = 512;
  const wallShadow = depthTex(0.4985, shadowDim);
  const openShadow = depthTex(0.95, shadowDim);
  // Column-major ortho shadow VP matching [-12,12] lateral and [0.5,60] depth for light_dir=(0.96825,0,0.25).
  // x_view = 0.25*x - 0.96825*z, y_view = y, z_view = 0.96825*x + 0.25*z - 30.25 => receiver (0,0,0) maps to ndc=(0,0,0.5).
  const grazingShadowVp = [
    0.25 / 12, 0, -0.96825 / 59.5, 0,
    0, 1 / 12, 0, 0,
    -0.96825 / 12, 0, -0.25 / 59.5, 0,
    0, 0, 0.5, 1,
  ];
  const sunView = {
    shadow_view_projection: grazingShadowVp,
    eye: [0, 0, 1, 0],
    light_direction: [0.96825, 0, 0.25, 0.05],
    light_color: [10, 10, 10, 0],
    shadow_params: [0, 1, 0.00026, 1 / shadowDim],
    env_params: [0, 1, 0, 0],
  };
  const matteWhite = { base_color: [1, 1, 1, 1], roughness: 0.8 };
  // Centre of a 2x2x2 volume on a +Z facing white surface. The ambient
  // contribution must disappear, while a live light still adds the same energy.
  const grid = [-.5, -.5, -.5, 1, 1, 1, 1, .2, 2, 2, 2, 0];
  for (let i = 0; i < 8 * 6; ++i) grid.push(i % 6 === 4 ? .8 : .03, 0, 0, 2);
  const volume = device.createBuffer({ size: grid.length * 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
  queue.writeBuffer(volume, 0, new Float32Array(grid));
  const indirect = { env_params: [0, 1, 0, 0], ibl_ambient: [.2, .2, .2, 0] };
  const withLamp = { ...indirect, light_color: [1, 1, 1, 0] };
  const ambientOnly = await renderCenter({ material: matteWhite, view: indirect });
  const probeOn = await renderCenter({ material: matteWhite, view: indirect, volume });
  const probeNoAmbient = await renderCenter({ material: matteWhite, view: { env_params: [0, 1, 0, 0] }, volume });
  const ambientDirect = await renderCenter({ material: matteWhite, view: withLamp });
  const probeDirect = await renderCenter({ material: matteWhite, view: withLamp, volume });
  const baked = { material: matteWhite, view: indirect, object: bakedObj, textures: { lightmap: tex2d([.5, .5, .5, 1]) } };
  const bakedWithoutProbe = await renderCenter(baked);
  const bakedWithProbe = await renderCenter({ ...baked, volume });
  // The centre pixel is at the world origin. Translate it in box space,
  // with only the +X face feathered. Strengths already include the weight.
  const box = (lightmap, irradiance = 0, x = 0) => [
    1, 0, 0, x, 0, 1, 0, 0, 0, 0, 1, 0,
    0, 0, 0, lightmap, .5, 0, 0, irradiance,
  ];
  const regions = (channels, ...boxes) => ({
    baked_occlusion: new Uint32Array([boxes.length, channels, 0, 0]),
    baked_occluders: boxes.flat(),
  });
  const mapOnly = regions(1, box(1));
  const volumeOnly = regions(2, box(0, 1));
  const mapSample = (mask, channel = 0) =>
    renderCenter({ ...baked, volume, view: { ...indirect, ...mask }, channel });
  const mapCenter = await mapSample(regions(1, box(.375)));
  const mapFeather = await mapSample(regions(1, box(1, 0, .875)), 1);
  const outside = box(1, 0, -1.01);
  const mapOutside = await mapSample(regions(1, outside));
  const mapOverlap = await mapSample(regions(1, outside, box(.5, 0, -.875), outside, box(.5)), 2);
  const mapVolumeOnly = await mapSample(volumeOnly);
  const mapHorizon = await renderCenter({ ...horizonCase, view: { ...horizonCase.view, ...mapOnly } });
  const probeMapOnly = await renderCenter({ material: matteWhite, view: { ...indirect, ...mapOnly }, volume });
  const probeOccluded = await renderCenter({ material: matteWhite, view: { ...indirect, ...volumeOnly }, volume });
  const directOccluded = await renderCenter({ material: matteWhite, view: { ...withLamp, ...volumeOnly }, volume });
  const ambientOccluded = await renderCenter({ material: matteWhite, view: { ...indirect, ...volumeOnly } });
  // Reflection-only environment. The local RGB=1 atlas must replace the
  // RGB=4 sky exactly. No BRDF, AO or lightmap weight should change.
  const atlasData = new Uint32Array((1 + 1 + 3 + 230) * 4);
  atlasData.set([1, 16, 230, 2], 4);
  const descriptor = new Float32Array(atlasData.buffer, 32, 12);
  descriptor.set([0, 0, 0, 1, -1, -1, -1, .2, 1, 1, 1, 1]);
  atlasData.fill(0x3c003c00, 20);
  const atlas = device.createBuffer({ size: atlasData.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
  queue.writeBuffer(atlas, 0, atlasData);
  const localView = { probe_min: [0, 0, 0, 1] };
  const localOptions = { volume: atlas, view: localView, textures: { screen_ao: aoOpen } };
  const localBase = await renderCenter(localOptions);
  const localBaked = await renderCenter({ ...localOptions, object: bakedObj });
  const localPlanar = await renderCenter({
    volume: atlas, view: { ...localView, ...planarView }, material: planarMat,
    object: planarObj, textures: { screen_ao: aoOpen, planar_color: planarTex },
  });
  const singleProbe = await renderCenter({
    textures: { screen_ao: aoOpen },
    view: { probe_position: [0, 0, 0, 1], probe_min: [-1, -1, -1, 0], probe_max: [1, 1, 1, 1] },
  });
  const localCoat = await renderCenter({ ...localOptions, variantKey: "coat", material: coatMat });
  const localSheen = await renderCenter({
    variantKey: "cloth", view: { ...localView, eye: sheenEye }, material: sheenMat,
    volume: atlas, textures: { screen_ao: aoSheenOpen },
  });
  // As in a cooked dual-state IBL, concatenate a single grid header, two
  // lattices, one atlas descriptor table and two complete sets of mipmaps.
  // B changes only radiance. The exact same visibility and captures apply.
  const atlasOffset = (grid.length * 2 - 12) / 4;
  const combined = new Uint32Array((atlasOffset + 1 + 3 + 2 * 230) * 4);
  const floats = new Float32Array(combined.buffer);
  floats.set(grid);
  floats.set(grid.slice(12).map((v, i) => i % 4 === 3 ? v : v * .25), grid.length);
  combined.set(atlasData.subarray(4), atlasOffset * 4);
  combined.fill(0x34003400, (atlasOffset + 1 + 3 + 230) * 4); // 0.25, 0.25 in binary16
  const dual = device.createBuffer({ size: combined.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
  queue.writeBuffer(dual, 0, combined);
  const dualCenter = (blend, options = {}, mask = {}) => renderCenter({
    view: { probe_min: [0, 0, 0, atlasOffset], probe_max: [0, 0, 0, blend], ...mask },
    material: matteWhite, volume: dual, ...options,
  });
  const dualOn = await dualCenter(0);
  const dualHalf = await dualCenter(.5);
  const dualOff = await dualCenter(1);
  const dualReverse = await dualCenter(.25);
  const dualRestored = await dualCenter(0);
  // Two one-texel lightmap pages. Decode sqrt(E) before interpolation,
  // leaving the same quarter-strength specular response as the dynamic mesh.
  const pair = tex2d([.5, .5, .5, 1], 2);
  queue.writeTexture({ texture: pair, origin: [1, 0, 0] }, new Float16Array([.25, .25, .25, 1]),
    { bytesPerRow: 8 }, [1, 1]);
  const mapped = { object: { ...bakedObj, dual_state: true }, textures: { lightmap: pair } };
  const dualBakedOn = await dualCenter(0, mapped);
  const dualBakedHalf = await dualCenter(.5, mapped);
  const dualBakedOff = await dualCenter(1, mapped);
  const dualMapOccluded = await dualCenter(.5, mapped, regions(3, box(.25, 1)));
  const staticBakedOff = await dualCenter(1, { object: bakedObj, textures: baked.textures });
  const off = { probe_max: [0, 0, 0, 1] };
  const singleGridOff = await renderCenter({ material: matteWhite, view: { ...indirect, ...off }, volume });
  const singleAtlasOff = await renderCenter({ ...localOptions, view: { ...localView, ...off } });
  descriptor[0] = 3;
  descriptor[4] = 2;
  descriptor[8] = 4;
  queue.writeBuffer(atlas, 0, atlasData);
  const localOutside = await renderCenter(localOptions);
  const sunLit = await renderCenter({ view: sunView, material: matteWhite, textures: { shadow_map: openShadow } });
  const sunShadowed = await renderCenter({ view: sunView, material: matteWhite, textures: { shadow_map: wallShadow } });

  // Unshadowed rectangle light strictly behind the z=0 receiver plane (z in [-0.5, -0.1]).
  const rectBehindView = {
    shadow_params: [1, 0, 0, 0],
    env_params: [0, 1, 0, 0],
    lights: [0.6, 0, -0.3, 3, -1, 0, 0, 10, 20, 20, 20, 0, 0, 0, 0.05, 1],
    areas: [0, 0.2, 0, 0.2],
  };
  const rectBehind = await renderCenter({ view: rectBehindView, material: { roughness: 0.5 }, textures: { screen_ao: aoFull } });

  // Backlit surface (geom_n=(0,0,1), sun_dir=(0.98869,0,-0.15) behind geometric plane) with normal map tilting +X.
  const backlitView = {
    eye: [-0.95, 0, 0.31225, 0],
    light_direction: [0.98869, 0, -0.15, 0],
    light_color: [10, 10, 10, 0],
    shadow_params: [0, 0, 0, 0],
    env_params: [0, 1, 0, 0],
  };
  const tiltedNormalTex = tex2d([0.85, 0.5, 0.85, 1]);
  const terminatorOpaque = await renderCenter({
    variantKey: "normalCloth",
    view: backlitView,
    material: { base_color: [0.6, 0.2, 0.2, 1], roughness: 0.85, sheen: 0.2, normal_scale: 1 },
    textures: { normal_map: tiltedNormalTex, screen_ao: aoFull },
  });
  const terminatorTranslucent = await renderCenter({
    variantKey: "foliageCloth",
    view: backlitView,
    material: { base_color: [0.6, 0.2, 0.2, 1], roughness: 0.85, sheen: 0.2, translucency: 0.25 },
    textures: { screen_ao: aoFull },
  });

  // Grazing curtain fold (nl=0.05) behind a 2.5cm fold crest (depth 0.49958 vs receiver 0.50).
  const foldShadow = depthTex(0.49958, shadowDim);
  const foldShadowVp = [
    0.05 / 12, 0, -0.99875 / 59.5, 0,
    0, 1 / 12, 0, 0,
    -0.99875 / 12, 0, -0.05 / 59.5, 0,
    0, 0, 0.5, 1,
  ];
  const foldView = {
    shadow_view_projection: foldShadowVp,
    eye: [-0.95, 0, 0.31225, 0],
    light_direction: [0.99875, 0, 0.05, 0.05],
    light_color: [40, 40, 40, 0],
    shadow_params: [0, 1, 0.0001, 1 / shadowDim],
    env_params: [0, 1, 0, 0],
  };
  const foldLit = await renderCenter({ view: foldView, material: matteWhite, textures: { shadow_map: openShadow } });
  const foldShadowed = await renderCenter({ view: foldView, material: matteWhite, textures: { shadow_map: foldShadow } });

  // One texel per pixel. Only (3,3) tilts, so the other three lanes have
  // identical N, V, L. Fine derivatives broaden the highlight above and left
  // of the tilt but spare the diagonal. Coarse derivatives affect all alike.
  quad.forEach(([x, y], i) => vF32.set([(x + 1) / 2, (1 - y) / 2], i * 24 + 10));
  queue.writeBuffer(vertexBuffer, 0, vRaw);
  const normalPatch = tex2d([.5, .5, 0, 1], size, size);
  queue.writeTexture({ texture: normalPatch, origin: [3, 3] }, new Float16Array([.65, .5, 0, 1]),
    { bytesPerRow: 8 }, [1, 1]);
  const ortho = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, -1, 0, 0, 0, .5, 1];
  const highlight = await renderPixels({
    variantKey: "normalCloth",
    view: { view_projection: ortho, light_color: [1, 1, 1, 0], env_params: [0, 1, 0, 0] },
    material: { roughness: .15 },
    textures: { normal_map: normalPatch, prefilter_map: blackCube },
  });

  // The orthographic projection is its own inverse. The post at depth .5
  // has background at .8 just one pixel (2/9 world units) to either side.
  // Reconstructing across this gap would turn +Z away from the light.
  const sunPost = {
    material: matteWhite,
    deferred: { inverse_vp: ortho },
    view: { view_projection: ortho, light_direction: [-.8, 0, .6, 0], light_color: [1, 1, 1, 0], env_params: [0, 1, 0, 0] },
    textures: { prefilter_map: blackCube },
  };
  const light = (variantKey, post = false) => renderCenter({ ...sunPost, variantKey, post });
  const grazing = (variantKey = "resolveBase") => renderCenter({
    ...sunPost, variantKey, view: { ...sunPost.view, light_direction: [-.2, 0, 1, 0] },
  });
  const postForward = await light("base", true);
  await renderPixels({ ...sunPost, variantKey: "gbBase" });
  const postWall = await light("resolveBase");
  const grazingWall = await grazing();
  const flat = await renderPixels({ ...sunPost, variantKey: "gbBase", post: true });
  const postBase = await light("resolveBase");
  const postGeneric = await light("generic");
  // Clear only the new marker. A legacy pixel still reconstructs from depth.
  const clearMarker = ({ c }) => {
    const legacy = c.slice();
    legacy[3] &= 0x7f;
    queue.writeTexture({ texture: mrt[3], origin }, legacy, {}, [1, 1]);
  };
  clearMarker(flat);
  const legacyBase = await light("resolveBase");
  const legacyGeneric = await light("generic");
  // ClearCoat uses the same bit for a different payload. Its geometry is flat.
  const coat = await renderPixels({ ...sunPost, variantKey: "gbCoat" });
  const coatWall = await light("resolveCoat");
  const coatGeneric = await light("generic");

  // (12,4,3)/13 faces away from the sun. Replace the low 20 bits of A to
  // simulate a normal map facing the light, preserving roughness and flags.
  const flattenShading = ({ a }) => {
    a.set(flat.a.subarray(0, 2));
    a[2] = (a[2] & 0xf0) | (flat.a[2] & 0x0f);
    queue.writeTexture({ texture: mrt[1], origin }, a, {}, [1, 1]);
  };
  quad.forEach((_, i) => vF32.set([12 / 13, 4 / 13, 3 / 13], i * 24 + 3));
  queue.writeBuffer(vertexBuffer, 0, vRaw);
  const tilted = await renderPixels({ ...sunPost, variantKey: "gbBase" });
  flattenShading(tilted);
  const tiltBase = await light("resolveBase");
  const tiltGeneric = await light("generic");
  const grazingRatio = (await grazing()) / grazingWall;

  const leaf = await renderPixels({
    ...sunPost, variantKey: "gbLeaf", object: { baked_scale: 1 },
    textures: { ...sunPost.textures, lightmap: tex2d([0, 0, 0, .25]) },
  });
  flattenShading(leaf);
  const leafBase = await light("resolveLeaf");
  const leafGeneric = await light("generic");
  const leafGrazingRatio = (await grazing("resolveLeaf")) / grazingWall;
  clearMarker(leaf);
  const legacyLeaf = await light("resolveLeaf");

  const error = await device.popErrorScope();
  device.destroy();
  if (error) throw Error(error.message);
  return {
    ambientOnly, probeOn, probeNoAmbient, ambientDirect, probeDirect, bakedWithoutProbe, bakedWithProbe,
    mapCenter, mapFeather, mapOutside, mapOverlap, mapVolumeOnly, mapHorizon, dualMapOccluded,
    probeMapOnly, probeOccluded, directOccluded, ambientOccluded,
    localBase, localBaked, localCoat, localSheen, localOutside, localPlanar, singleProbe,
    dualOn, dualHalf, dualOff, dualReverse, dualRestored, singleGridOff, singleAtlasOff,
    dualBakedOn, dualBakedHalf, dualBakedOff, staticBakedOff,
    iblOpen, iblBlocked, coatOpen, coatBlocked, sheenOpen, sheenBlocked,
    rectOpen, rectBlocked, punctualOpen, punctualBlocked, shadowedOpen, shadowedBlocked,
    fallbackOpen, fallbackMatOccluded, fallbackHorizonOccluded, planarOpen, planarBlocked,
    nearAlpha, farAlpha, nativeAlpha, orthoAlpha, lensAlpha, nearStripe, farStripe, farBlur, farTilt,
    grazingOpen, grazingMildOccluded, sunLit, sunShadowed, rectBehind,
    terminatorOpaque, terminatorTranslucent, foldLit, foldShadowed,
    quadFlat: highlight(6, 6), quadDiagonal: highlight(2, 2), quadAbove: highlight(3, 2), quadLeft: highlight(2, 3),
    postForward, postWall, postCode: flat.c[3], postBase, postGeneric, legacyBase, legacyGeneric,
    coatCode: coat.c[3], coatWall, coatGeneric, tiltBase, tiltGeneric, grazingRatio,
    octX: tilted.d[0] * 256 + tilted.d[2], octY: tilted.d[1] * 256 + tilted.d[3],
    leafCode: leaf.c[3], leafHorizon: leaf.d[0], leafBase, leafGeneric, leafGrazingRatio, legacyLeaf,
    leafX: leaf.d[1] * 16 + (leaf.d[3] & 15), leafY: leaf.d[2] * 16 + (leaf.d[3] >> 4),
  };
}

test("WebGPU deferred GBuffer bitfield and conservative transparent light tiles", { timeout: 90000 }, async () => {
  const library = await loadFlxShd02("dist/editor/shaders.fshader");
  const tilesVariant = library.variants.find(v => v.role === "build_light_tiles");
  const lightingVariant = library.variants.find(v => v.role === "tiled_lighting");
  assert.ok(tilesVariant && lightingVariant, "build_light_tiles and tiled_lighting must exist in FLXSHD02");
  const tilesCode = library.wgslOf(tilesVariant, "compute");
  const lightingCode = library.wgslOf(lightingVariant, "fragment");
  const unpackFnMatch = lightingCode.match(/fn\s+(\w*unpack_gbuffer_c)\s*\(/);
  assert.ok(unpackFnMatch, "tiled_lighting WGSL must include unpack_gbuffer_c");
  const unpackFn = unpackFnMatch[1];
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("http://localhost/");
    const viewBytes = tilesVariant.bindings.find(b => b.name === "view").minimum_size;
    const { masks, badSlots } = await page.evaluate(async ({ tiles, lighting, unpackFn, viewBytes }) => {
      const adapter = await navigator.gpu?.requestAdapter();
      if (!adapter) throw Error("WebGPU adapter required");
      const device = await adapter.requestDevice();
      device.pushErrorScope("validation");
      const encoder = device.createCommandEncoder();
      const depth = device.createTexture({
        size: [17, 1], format: "depth32float",
        usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING,
      }).createView();
      encoder.beginRenderPass({
        colorAttachments: [],
        depthStencilAttachment: { view: depth, depthClearValue: 0.75, depthLoadOp: "clear", depthStoreOp: "store" },
      }).end();
      const uniform = data => {
        const buffer = device.createBuffer({ size: data.byteLength, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
        device.queue.writeBuffer(buffer, 0, data);
        return { buffer };
      };
      const identity = new Float32Array(16);
      for (let i = 0; i < 4; ++i) identity[i * 5] = 1;
      const view = new Float32Array(viewBytes / 4);
      view.set(identity);
      view[44] = 32;
      const light = (i, x, z, r) => view.set([x, 0, z, 1, 0, 0, 1, r], 56 + i * 16);
      for (let i = 0; i < 32; ++i) light(i, -5, 0.75, 0.1);
      light(0, 0, 0.75, 0.2);
      light(1, 0, 0.1, 0.1); // Hits glass in front of the opaque depth.
      light(2, 0.94, 0.75, 0.04); // Only the final partial tile.
      light(31, 0, 0.75, 0.2);
      const output = size => device.createBuffer({ size, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      const grid = output(24), errors = output(4);
      async function dispatch(code, entryPoint, resources, x, first = 0) {
        const pipeline = await device.createComputePipelineAsync({
          layout: "auto", compute: { module: device.createShaderModule({ code }), entryPoint },
        });
        const group = device.createBindGroup({
          layout: pipeline.getBindGroupLayout(0), entries: resources.map((resource, binding) => ({ binding: first + binding, resource })),
        });
        const pass = encoder.beginComputePass();
        pass.setPipeline(pipeline);
        pass.setBindGroup(0, group);
        pass.dispatchWorkgroups(x);
        pass.end();
      }
      await dispatch(tiles, "tile_main", [uniform(view), uniform(identity), depth, { buffer: grid }], 2);
      await dispatch(lighting + `
        @group(0) @binding(25) var<storage, read_write> bad_slots: atomic<u32>;
        @compute @workgroup_size(64)
        fn check_gbuffer_c(@builtin(global_invocation_id) id: vec3<u32>) {
            let b = id.x & 255u;
            let dec = ${unpackFn}(vec4<f32>(0.5, 0.5, 0.5, f32(b) / 255.0));
            let re = (dec.shading_model & 15u) | ((dec.mirror_or_field & 7u) << 4u) | select(0u, 128u, dec.selective_flag);
            if (re != b) { atomicAdd(&bad_slots, 1u); }
        }`, "check_gbuffer_c", [{ buffer: errors }], 4, 25);
      const read = device.createBuffer({ size: 28, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
      encoder.copyBufferToBuffer(grid, 0, read, 0, 24);
      encoder.copyBufferToBuffer(errors, 0, read, 24, 4);
      device.queue.submit([encoder.finish()]);
      const error = await device.popErrorScope();
      if (error) throw Error(error.message);
      await read.mapAsync(GPUMapMode.READ);
      const data = [...new Uint32Array(read.getMappedRange())];
      device.destroy();
      return { masks: data.slice(0, 6), badSlots: data[6] };
    }, { tiles: tilesCode, lighting: lightingCode, unpackFn, viewBytes });
    assert.deepEqual(masks, [2, 1, 0x80000001, 0x80000003, 4, 4]);
    assert.equal(badSlots, 0);
  } finally {
    await browser.close();
  }
});
