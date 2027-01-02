// node --test engine/tools/temporal-glass.test.mjs
// Production v7 glass and TAA, with two test-only interventions at the final
// history weight. Each variant feeds its own result into the next frame.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { chromium } from "playwright";
import { loadWgslIncludes } from "./shader-test-utils.mjs";
import { loadTemporalShaders } from "./temporal-shader-fixture.mjs";

const { variants, wgslOf } = await loadTemporalShaders();

function program(role, reactive) {
  const matches = variants.filter(v => v.role === role && v.values.TAA_REACTIVE === reactive);
  assert.equal(matches.length, 1, role);
  const [v] = matches;
  const stages = Object.fromEntries(v.stages.map(s => [s.kind, { code: wgslOf(v, s.kind), entryPoint: s.entry }]));
  return { ...stages, bindings: v.bindings };
}

// Same bindings. Require a step spanning both colors and a locally uniform
// history. A thin feature or a one-pixel shift should keep its history.
const colorStep = `
    let difference = distance(current_working, old);
    if (difference > 0.15 * (mean.x + 0.1) && length(sigma) > 0.01) {
        var mismatch = difference;
        var spread = 0.0;
        let q = pixel_coord(old_uv, params.size.xy);
        let end = vec2<i32>(params.size.xy) - 1;
        for (var i = 0; i < 2; i++) {
            let axis = select(vec2<i32>(1, 0), vec2<i32>(0, 1), i == 1);
            let a = to_working(textureLoad(src, clamp(p + 2 * axis, vec2<i32>(0), end), 0).rgb);
            let b = to_working(textureLoad(src, clamp(p - 2 * axis, vec2<i32>(0), end), 0).rgb);
            mismatch = min(mismatch, min(max(distance(a, current_working), distance(b, old)),
                                         max(distance(b, current_working), distance(a, old))));
            let c = to_working(textureLoad(history, clamp(q + axis, vec2<i32>(0), end), 0).rgb);
            let d = to_working(textureLoad(history, clamp(q - axis, vec2<i32>(0), end), 0).rgb);
            spread = max(spread, max(distance(c, old), distance(d, old)));
        }
        weight *= 1.0 - params.eye.w * (1.0 - smoothstep(0.1, 0.3, max(spread, mismatch) / difference));
    }`;

// Experimental coverage only. A one-pixel search accounts for jitter without
// confusing an edge changing sample phase with a large uncovered region.
const coverageInputs = `
@group(0) @binding(6) var coverage_now: texture_2d<f32>;
@group(0) @binding(7) var coverage_old: texture_2d<f32>;
override GUARD_JITTER: bool = false;

// A subpixel strip may vanish completely on one jitter phase. Require
// contiguous coverage in both axes on the frame with the larger alpha.
fn has_area(tex: texture_2d<f32>, p: vec2<i32>, cutoff: f32) -> bool {
    let end = vec2<i32>(textureDimensions(tex)) - 1;
    for (var i = 0; i < 2; i++) {
        let axis = select(vec2<i32>(1, 0), vec2<i32>(0, 1), i == 1);
        let a = textureLoad(tex, clamp(p + axis, vec2<i32>(0), end), 0).a;
        let b = textureLoad(tex, clamp(p - axis, vec2<i32>(0), end), 0).a;
        if (max(a, b) < cutoff) { return false; }
    }
    return true;
}
`;
const coverageChange = `
    let a = textureLoad(coverage_now, p, 0).a;
    // Geometry vectors omit jitter. The coverage samples still contain it.
    let corrected = old_uv + params.jitter.zw - params.jitter.xy;
    let q = pixel_coord(select(old_uv, corrected, GUARD_JITTER), params.size.xy);
    let b = textureLoad(coverage_old, q, 0).a;
    var delta = abs(a - b);
    if (GUARD_JITTER && delta > 0.02) {
        for (var i = 0; i < 4; i++) {
            let axis = select(vec2<i32>(1, 0), vec2<i32>(0, 1), i >= 2);
            let offset = axis * select(-1, 1, (i & 1) == 1);
            let pos = clamp(q + offset, vec2<i32>(0), vec2<i32>(params.size.xy) - 1);
            delta = min(delta, abs(a - textureLoad(coverage_old, pos, 0).a));
        }
        if (delta > 0.02) {
            if (a > b) {
                if (!has_area(coverage_now, p, a * 0.5)) { delta = 0.0; }
            } else if (!has_area(coverage_old, q, b * 0.5)) { delta = 0.0; }
        }
    }
    weight *= 1.0 - params.eye.w * smoothstep(0.02, 0.35, delta);`;

async function trials() {
  const source = await readFile(new URL("../assets/shaders/system/post_taa.wesl", import.meta.url), "utf8");
  const wgsl = await loadWgslIncludes("post_common") + "\n" + source
    .replace(/^import [^;]*;/m, "").replace(/^@(shader|keyword|pass)\b.*$/gm, "");
  const anchor = /let weight = [^;]+;/g;
  assert.equal(wgsl.match(anchor)?.length, 1, "expected one final TAA weight");
  function trial(body, inputs = "") {
    return inputs + wgsl.replace(anchor, line => line.replace("let weight", "var weight")
      + "\n    if (TAA_REACTIVE && params.eye.w > 0.0) {" + body + "\n    }");
  }
  return { step: trial(colorStep), mask: trial(coverageChange, coverageInputs) };
}

const fast = { left: 40, speed: -4, background: 2 };
const cases = {
  opposite: fast,
  lattice: { ...fast, opaque: "lattice" },
  brightBackground: { left: 10, speed: 3, background: -1, tint: [0.1, 0.2, 0.05, 0.375], base: [1.5, 1, 0.75] },
  hdrTexture: { left: 16, speed: 2, background: -2, tint: [6, 3, 1, 0.5], textured: true },
  dim: { left: 36, speed: -2, background: 1, tint: [0.2, 0.1, 0.3, 0.25], base: [0.01, 0.03, 0.02] },
  staticBackground: { left: 8, speed: 4 },
  staticPane: { background: -3 },
  parallel: { left: 12, speed: 3, background: 1 },
  aligned: { ...fast, background: -4 },
  alignedFractional: { left: 16.25, speed: 0.375, background: 0.375 },
  still: {},
  jitter: { left: 24.5 },
  finePane: { left: 24, span: 0.625 },
  subpixel: { left: 17.25, speed: 0.375 },
  fractional: { left: 31.125, speed: -0.625, background: 0.125, span: 5 },
  reset: { ...fast, reset: true },
  line: { opaque: "line" },
  glint: { opaque: "glint" },
  stripes: { opaque: "stripes" },
};

test("WebGPU glass boundaries, jitter and opaque look-alikes over eight frames", { timeout: 90000 }, async t => {
  const glass = program("forward_transparent");
  const passes = {
    glass, view: glass.bindings.find(b => b.name === "view"),
    off: program("post_taa", false), on: program("post_taa", true), ...await trials(),
  };
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", r => r.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("http://localhost/");
    const result = await page.evaluate(replay, { passes, cases });
    verify(result, t);
  } finally {
    await browser.close();
  }
});

async function replay({ passes, cases }) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const { queue } = device, U = GPUBufferUsage, T = GPUTextureUsage;
  const size = [64, 16], [width, height] = size, format = "rgba16float", rowBytes = width * 8;
  const image = (fmt = format) => device.createTexture({ size, format: fmt,
    usage: T.TEXTURE_BINDING | T.RENDER_ATTACHMENT | T.COPY_SRC | (fmt === format ? T.COPY_DST : 0) });
  const buffer = (data, usage = U.UNIFORM) => {
    const buffer = device.createBuffer({ size: data.byteLength, usage: usage | U.COPY_DST });
    queue.writeBuffer(buffer, 0, data);
    return { buffer };
  };
  const stage = ({ code, entryPoint }) => ({ module: device.createShaderModule({ code }), entryPoint });
  const group = (pipe, index, resources) => device.createBindGroup({
    layout: pipe.getBindGroupLayout(index),
    entries: Object.entries(resources).map(([slot, resource]) => ({ binding: Number(slot), resource })),
  });

  // Draw the same unlit transparent material twice. The composited opaque
  // background has alpha one. Only the separate, cleared target records coverage.
  const mesh = { arrayStride: 88, attributes: [3, 3, 4, 2, 2, 4, 4].map((n, shaderLocation) => ({
    shaderLocation, offset: [0, 12, 24, 40, 48, 56, 72][shaderLocation], format: "float32x" + n,
  })) };
  const ids = { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 7, offset: 0, format: "uint32x2" }] };
  const pane = new Float32Array(6 * 22);
  [[0, -1], [1, -1], [1, 1], [0, -1], [1, 1], [0, 1]].forEach(([x, y], i) =>
    pane.set([x, y, 0.25, 0, 0, 1, 1, 0, 0, 1], i * 22));
  const vertices = buffer(pane, U.VERTEX), drawIds = buffer(new Uint32Array(2), U.VERTEX);
  const view = new Float32Array(passes.view.minimum_size / 4);
  for (const i of [0, 5, 10, 15]) view[i] = 1;
  view[passes.view.fields.find(f => f.name === "env_params").offset / 4 + 1] = 1;
  const globals = { 0: buffer(view), 12: buffer(new Float32Array(40)) };
  const material = buffer(new Float32Array(4), U.STORAGE), objects = buffer(new Float32Array(48), U.STORAGE);
  const src = image(), depth = image("depth32float"), mv = image();
  const masks = [image("rgba8unorm"), image("rgba8unorm")];
  const blend = {
    color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha" },
    alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha" },
  };
  const panes = await Promise.all([format, "rgba8unorm"].map(async format => {
    const pipe = await device.createRenderPipelineAsync({
      layout: "auto", vertex: { ...stage(passes.glass.vertex), buffers: [mesh, ids] },
      fragment: { ...stage(passes.glass.fragment), targets: [{ format, blend }] },
      depthStencil: { format: "depth32float", depthWriteEnabled: false, depthCompare: "less-equal" },
    });
    return { pipe, groups: [group(pipe, 0, globals), group(pipe, 1, [material]), group(pipe, 2, [objects])] };
  }));

  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const params = [buffer(new Float32Array(48)), buffer(new Float32Array(48))];
  const post = (stages, constants = {}) => device.createRenderPipelineAsync({
    layout: "auto", vertex: stage(stages.vertex),
    fragment: { ...stage(stages.fragment), targets: [{ format }], constants },
  });
  const trial = (code, constants) => post({
    vertex: { code, entryPoint: "vertex_main" }, fragment: { code, entryPoint: "post_taa" },
  }, constants);
  const [off, on, step, disabled, raw, guard, guardOff] = await Promise.all([
    post(passes.off), post(passes.on), trial(passes.step, { TAA_REACTIVE: true }),
    trial(passes.step, { TAA_REACTIVE: false }), trial(passes.mask, { TAA_REACTIVE: true }),
    trial(passes.mask, { TAA_REACTIVE: true, GUARD_JITTER: true }),
    trial(passes.mask, { TAA_REACTIVE: false, GUARD_JITTER: true }),
  ]);
  function mode(pipe, strength = 1) {
    const history = [image(), image()];
    const groups = history.map((_, i) => {
      const resources = [params[strength], sampler, src.createView(), depth.createView(),
        mv.createView(), history[1 - i].createView()];
      if ([raw, guard, guardOff].includes(pipe)) resources.push(masks[i].createView(), masks[1 - i].createView());
      return group(pipe, 0, resources);
    });
    return { pipe, history, groups };
  }
  const modes = { off: mode(off), zero: mode(on, 0), on: mode(on), step: mode(step), disabled: mode(disabled),
    stepZero: mode(step, 0), raw: mode(raw), guard: mode(guard), guardZero: mode(guard, 0), guardOff: mode(guardOff) };

  // First eight projection jitters from render/features/post/post.rs.
  const jitter = [0, -0.25, 0.25, -0.375, 0.125, -0.125, 0.375, -0.4375]
    .map((x, i) => [x, [3, 6, 1, 4, 7, 2, 5, 8][i] / 9 - 0.5]);
  // One fixed opaque pattern with eight subrows per pixel. Sampling a
  // different subrow each frame can mimic a pane moving over this surface.
  const subrow = jy => Math.floor((0.5 - jy) * 8);
  const bars = [];
  const { left, speed, background } = cases.opposite;
  jitter.forEach(([, jy], f) => { bars[subrow(jy)] = left + f * (speed - background); });
  const pixels = new Float16Array(width * height * 4);
  function fill({ opaque, base = [0, 0, 0], textured }, f, dx, jx, jy) {
    for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
      const local = x + 0.5 - dx * f - jx;
      const line = Math.floor(local + 0.5) === width / 2;
      let color = base;
      if (opaque === "lattice") {
        const u = local - bars[subrow(jy)];
        if (u >= 0 && u < 8) color = [0.25, 0.375, 0.5];
      } else if (opaque === "line" || opaque === "glint") {
        const lit = line && (opaque === "line" || y === height / 2);
        color = lit ? [4, 2, 1] : [0.04, 0.04, 0.04];
      } else if (opaque === "stripes") {
        const value = !f ? 0.3125 : (x % 2 ? 0.375 : 0.25);
        color = [value, value, value];
      } else if (textured) {
        color = (Math.floor(local) + y) & 1 ? [0.25, 0.1, 0.3] : [0.04, 0.12, 0.07];
      }
      pixels.set([...color, 1], (y * width + x) * 4);
    }
    queue.writeTexture({ texture: src }, pixels, { bytesPerRow: rowBytes }, size);
  }

  const rows = Object.keys(cases).length * jitter.length * (2 + Object.keys(modes).length);
  const read = device.createBuffer({ size: rows * rowBytes, usage: U.COPY_DST | U.MAP_READ });
  let offset = 0;
  const result = {}, paneDraws = [0, 0];
  for (const [name, spec] of Object.entries(cases)) {
    const { left = 24, speed = 0, background: dx = 0, opaque, reset, tint = [0.5, 0.75, 1, 0.5] } = spec;
    queue.writeBuffer(material.buffer, 0, new Float32Array(tint));
    result[name] = jitter.map(([jx, jy], f) => {
      const cmd = device.createCommandEncoder(), i = f % 2;
      const capture = texture => {
        const start = offset;
        cmd.copyTextureToBuffer({ texture, origin: [0, height / 2] }, { buffer: read, offset }, [width, 1]);
        offset += rowBytes;
        return start;
      };
      const attachment = (texture, clearValue = [0, 0, 0, 0]) =>
        ({ view: texture.createView(), loadOp: "clear", storeOp: "store", clearValue });
      const visible = !(reset && f === 3), valid = !(reset && f === 6), cut = reset && f === 1;
      const z = visible ? 0.5 : 0.125;
      // Controlled opaque motion. A foreground occluder both masks the pane
      // in hardware and changes the expected previous Z on entry and exit.
      const velocity = valid ? [dx / width, 0, 0.1 + 1.8 * z, 1] : [0, 0, 0, 0];
      cmd.beginRenderPass({ colorAttachments: [attachment(mv, velocity)], depthStencilAttachment: {
        view: depth.createView(), depthLoadOp: "clear", depthClearValue: z, depthStoreOp: "store",
      } }).end();
      fill(spec, f, dx, jx, jy);
      const tx = (left + speed * f + jx) * 2 / width - 1;
      queue.writeBuffer(objects.buffer, 0, new Float32Array([2 * (spec.span ?? 8) / width, 0, 0, tx, 0, 1, 0, 0, 0, 0, 1, 0,
        1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0]));
      for (const [n, { pipe, groups }] of panes.entries()) {
        const color = n ? attachment(masks[i]) : { view: src.createView(), loadOp: "load", storeOp: "store" };
        const pass = cmd.beginRenderPass({ colorAttachments: [color], depthStencilAttachment: {
          view: depth.createView(), depthReadOnly: true,
        } });
        if (!opaque) {
          paneDraws[n]++;
          pass.setPipeline(pipe);
          groups.forEach((g, slot) => pass.setBindGroup(slot, g));
          pass.setVertexBuffer(0, vertices.buffer);
          pass.setVertexBuffer(1, drawIds.buffer);
          pass.draw(6);
        }
        pass.end();
      }
      const frame = { src: capture(src), mask: capture(masks[i]) };
      params.forEach(({ buffer }, strength) => {
        const [px, py] = jitter[Math.max(f - 1, 0)];
        queue.writeBuffer(buffer, 128, new Float32Array([0, 0, 0, strength, width, height, 0.1, 1.9,
          1 / 60, f, Number(f > 0 && !cut), 0.9, jx / width, jy / height, px / width, py / height]));
      });
      for (const [key, { pipe, history, groups }] of Object.entries(modes)) {
        const pass = cmd.beginRenderPass({ colorAttachments: [attachment(history[i])] });
        pass.setPipeline(pipe);
        pass.setBindGroup(0, groups[i]);
        pass.draw(3);
        pass.end();
        frame[key] = capture(history[i]);
      }
      queue.submit([cmd.finish()]);
      return frame;
    });
  }
  const error = await device.popErrorScope();
  if (error) throw Error(error.message);
  await read.mapAsync(GPUMapMode.READ);
  const bytes = read.getMappedRange();
  for (const frames of Object.values(result)) for (const frame of frames) {
    for (const [key, start] of Object.entries(frame)) {
      frame[key] = key === "mask" ? Array.from(new Uint8Array(bytes, start, width * 4)).filter((_, i) => i % 4 === 3)
        : Array.from(new Float16Array(bytes, start, width * 4));
    }
  }
  read.unmap();
  device.destroy();
  return { result, bars, paneDraws, maskBytes: masks.length * width * height * 4,
    vendor: adapter.info.vendor, fallback: adapter.info.isFallbackAdapter };
}

function verify({ result, bars, paneDraws, maskBytes, vendor, fallback }, t) {
  const modes = ["off", "on", "step", "raw", "guard"];
  const equalError = (frames, a, b, alpha = false) => Math.max(...frames.flatMap(row =>
    row[a].map((v, i) => i % 4 === 3 && !alpha ? 0 : Math.abs(v - row[b][i]))));
  const glassFrames = Object.values(cases).filter(c => !c.opaque).length * 8;
  assert.deepEqual(paneDraws, [glassFrames, glassFrames]);
  t.diagnostic(JSON.stringify({ vendor, fallback, colorDraws: paneDraws[0], maskDraws: paneDraws[1], maskBytes }));
  assert.ok(result.finePane.some(row => !row.mask.some(Boolean)) && result.finePane.some(row => row.mask.some(Boolean)),
    "a subpixel pane must both appear and disappear under jitter");
  for (const [name, frames] of Object.entries(result)) {
    assert.equal(frames.length, 8);
    for (const key of ["zero", "disabled", "stepZero", "guardZero", "guardOff"]) {
      assert.equal(equalError(frames, key, "off", true), 0, name + " " + key);
    }
    frames.forEach((row, f) => {
      const covered = row.mask.filter(Boolean);
      const hidden = cases[name].opaque || (name === "reset" && f === 3);
      if (name === "finePane") assert.ok(covered.length <= 1);
      else assert.equal(covered.length, hidden ? 0 : cases[name].span ?? 8, name + " coverage " + f);
      for (const a of covered) assert.ok(Math.abs(a / 255 - (cases[name].tint?.[3] ?? 0.5)) <= 1 / 255);
      for (const key of modes) {
        assert.ok(row[key].every((v, i) => Number.isFinite(v) &&
          (i % 4 !== 3 || Math.abs(v - (name === "reset" && f === 3 ? 0.325 : 1)) < 0.001)), key + " depth");
        if (!f || (name === "reset" && [1, 3, 4, 6].includes(f))) {
          assert.equal(equalError([row], key, "src"), 0, name + " reset " + f + " " + key);
        }
      }
    });
  }
  for (const key of modes) {
    const row = result.opposite[1], x = row.mask.findIndex(Boolean);
    const leading = Math.abs(row[key][4 * x] - row.src[4 * x]);
    const trailing = Math.abs(row[key][4 * (x + 8)] - row.src[4 * (x + 8)]);
    t.diagnostic(key + " red " + JSON.stringify({ leading, trailing }));
    if (key === "off" || key === "on") {
      assert.ok(leading <= 0.22 && trailing <= 0.20, key + " glass regression");
    } else {
      assert.ok(Math.max(leading, trailing) < 0.001, key + " missed the fast boundary");
    }
  }

  // Average absolute linear RGB error on both sides of both boundaries.
  for (const name of ["opposite", "brightBackground", "hdrTexture", "dim", "staticBackground", "staticPane", "parallel"]) {
    const frames = result[name].slice(1);
    const mae = {};
    for (const key of modes) {
      let sum = 0;
      for (const row of frames) {
        const x = row.mask.findIndex(Boolean), end = row.mask.findLastIndex(Boolean);
        for (const p of [x - 1, x, end, end + 1]) for (let c = 0; c < 3; c++) {
          sum += Math.abs(row[key][4 * p + c] - row.src[4 * p + c]);
        }
      }
      mae[key] = sum / (frames.length * 12);
    }
    t.diagnostic(name + " edge MAE " + JSON.stringify(mae));
    assert.ok(mae.on <= mae.off + 0.001, name + " reactive regression");
    assert.ok(mae.step <= 0.5 * mae.off + 0.001, name + " color step");
    assert.ok(Math.max(mae.raw, mae.guard) <= 0.25 * mae.off + 0.001, name + " coverage");
  }
  for (const name of ["still", "aligned", "alignedFractional", "jitter", "finePane", "line", "glint", "stripes", "lattice"]) {
    const frames = result[name];
    const changed = {};
    for (const key of ["step", "raw", "guard"]) {
      let count = 0;
      for (const row of frames.slice(1)) for (let i = 0; i < row.on.length; i += 4) {
        if ([0, 1, 2].some(c => row[key][i + c] !== row.on[i + c])) count++;
      }
      changed[key] = count;
    }
    const retained = equalError(frames, "on", "src");
    t.diagnostic(name + " changed pixels " + JSON.stringify({ ...changed, retained }));
    assert.equal(changed.guard, 0, name + " coverage false positive");
    if (name !== "lattice") {
      assert.equal(changed.step, 0, name + " color false positive");
      assert.ok(equalError(frames, "on", "off") < 0.001, name + " reactive lost detail");
    }
    if (name === "still" || name === "aligned") assert.equal(retained, 0, name);
    else assert.ok(retained > 0.01, name + " must exercise temporal accumulation");
  }
  // For fractional coverage the current point sample isn't the ideal result.
  // Integrate the actual projected interval across each pixel instead.
  for (const name of ["jitter", "finePane", "subpixel", "fractional"]) {
    const { left, speed = 0, span = 8 } = cases[name];
    const errors = Object.fromEntries(modes.map(key => [key, 0]));
    let count = 0;
    result[name].forEach((row, f) => {
      if (!f) return;
      const a = left + f * speed, b = a + span;
      for (let x = 0; x < row.mask.length; x++) {
        if (Math.min(Math.abs(x + 0.5 - a), Math.abs(x + 0.5 - b)) > 1) continue;
        const truth = 0.25 * Math.max(0, Math.min(b, x + 1) - Math.max(a, x));
        for (const key of modes) errors[key] += Math.abs(row[key][x * 4] - truth);
        count++;
      }
    });
    for (const key of modes) errors[key] /= count;
    t.diagnostic(name + " area-integrated red MAE " + JSON.stringify(errors));
    assert.ok(errors.on <= errors.off + 0.001, name + " reactive lost antialiasing");
    assert.ok(errors.guard <= errors.on + 0.001, name + " coverage lost antialiasing");
  }
  // Same sampled input, different ground truth. Resolve a stationary grating
  // by integrating the eight equal-area subrows, not by following a pane.
  const square = Object.fromEntries(modes.map(key => [key, 0]));
  result.lattice.forEach((row, f) => {
    assert.deepEqual(row.src, result.opposite[f].src);
    for (const key of ["off", "on", "step"]) assert.deepEqual(row[key], result.opposite[f][key]);
    if (!f) return;
    for (let x = 0; x < row.mask.length; x++) {
      const local = x - f * fast.background;
      const truth = 0.25 * bars.filter(left => local >= left && local < left + 8).length / bars.length;
      for (const key of modes) square[key] += (row[key][x * 4] - truth) ** 2;
    }
  });
  const rmse = Object.fromEntries(modes.map(key => [key, Math.sqrt(square[key] / (7 * result.lattice[0].mask.length))]));
  t.diagnostic("Opaque lattice red RMSE " + JSON.stringify(rmse));
  assert.ok(rmse.on <= rmse.off + 0.001 && rmse.on < 0.076, "preserve opaque subpixel structure");
  assert.equal(rmse.guard, rmse.on);
}
