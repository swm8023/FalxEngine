// node --test engine/tools/temporal-velocity.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { chromium } from "playwright";
import { loadTemporalShaders } from "./temporal-shader-fixture.mjs";

test("WebGPU skinning, velocity, transparent coverage and TAA reprojection", async t => {
  const { shaders, wgslOf } = await loadTemporalShaders();
  function program(name, role, keywords = {}) {
    const shader = shaders.find(s => s.name === name);
    assert.ok(shader, name);
    const matches = shader.variants.filter(v => v.role === role &&
      Object.entries(keywords).every(([k, value]) => v.values[k] === value));
    assert.equal(matches.length, 1, name + " " + role + " " + JSON.stringify(keywords));
    const [v] = matches;
    const stages = Object.fromEntries(v.stages.map(({ kind, entry }) =>
      [kind, { entryPoint: entry, code: wgslOf(v, kind) }]));
    return { ...stages, bindings: v.bindings, layout: shader.layout };
  }
  const passes = {
    skin: program("Skinning", "skinning"),
    solid: program("GeometryPrepass", "velocity_skinned_opaque"),
    mask: program("VelocityLeaf", "velocity_skinned_mask", { USE_WAVE: false }),
    rigid: program("VelocityLeaf", "velocity_opaque", { USE_WAVE: true }),
    wave: program("VelocityLeaf", "velocity_skinned_opaque", { USE_WAVE: true }),
    both: program("VelocityLeaf", "velocity_skinned_mask", { USE_WAVE: true }),
    glass: program("VelocityGlass", "forward_transparent"),
    taa: program("PostTaa", "post_taa", { TAA_REACTIVE: false }),
  };
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("http://localhost/**", r => r.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
    await page.goto("http://localhost/");
    const data = await page.evaluate(draw, passes);
    t.diagnostic(JSON.stringify(data));
    function check(name, expected) {
      const actual = data[name];
      assert.equal(actual.length, expected.length, name);
      // One binary16 step at the tested magnitude, after the UV to pixel conversion.
      expected.forEach((v, i) => assert.ok(Math.abs(actual[i] - v) <= Math.max(1, Math.abs(v)) / 1024,
        name + " got " + actual + ", expected " + expected));
    }
    // Signed pixels (right, down), previous clip w, valid. Both joints
    // have the same vertical travel. Horizontal motion varies by row.
    check("still", [0, 0, 2, 1]);
    check("top", [3.375, 2, 1, 1]);
    check("bottom", [0.625, 2, 1, 1]);
    check("reverse", [-4, -2, 1, 1]);
    check("mask", [2, 2, 1, 1]);
    check("maskHole", [0, 0, 0, 0]);
    check("waveStill", [0, 0, 1, 1]);
    check("timeOnly", [1, 1, 1, 1]);
    check("waveLeft", [1, 1, 1, 1]);
    // Previous world x adds 0.25 in x and 0.125 in y through WPO.
    // In screen pixels that's (-4,+2), plus (+1,+1) for the time step.
    for (const path of ["rigid", "skinned"]) {
      check(path + "WorldOnly", [-4, 2, 1, 1]);
      check(path + "WorldAndTime", [-3, 3, 1, 1]);
    }
    // Base motion (2,2), previous local y (-0.5,0), previous world x
    // (0,-1), and the time term (+1,+1) must be applied independently.
    check("both", [2.5, 2, 1, 1]);
    check("bothHole", [0, 0, 0, 0]);
    check("depths", [0.5, 1, 0.5, 1]);
    check("invalid", [0, 0, 0, 0]);
    check("behind", [0, 0, 0, 0]);
    check("invalidDepths", [0.5, 0.5]);
    // Blended pane travels left four pixels. Its two boundaries see the
    // underlying opaque geometry's motion and depth, including under glass.
    check("glassBefore", [0, 0.25, 0.25, 0]);
    check("glassNow", [0.25, 0.25, 0, 0]);
    check("underGlass", [2, 0, 1, 1]);
    check("uncovered", [2, 0, 1, 1]);
    check("glassDepth", [0.5, 0.5]);
    // Bound the current degradation without requiring a ghost. Verify that
    // history is actually used on a separate opaque, stationary texture.
    const leading = Math.abs(data.continuous[0] - data.glassNow[0]);
    const trailing = Math.abs(data.continuous[2] - data.glassNow[2]);
    t.diagnostic("Glass red edge error " + JSON.stringify({ leading, trailing }));
    assert.ok(leading <= 0.22 && trailing <= 0.20, "glass edge error increased");
    assert.equal(data.continuous[1], data.glassNow[1], "glass interior");
    assert.equal(data.continuous[3], data.glassNow[3], "clear background");
    const y = 0.1 * (0.25 / 1.25) + 0.9 * (0.3125 / 1.3125);
    check("opaqueHistory", [y / (1 - y)]);
    check("coMoving", data.glassNow);
    check("cut", data.glassNow);
    check("occluded", data.glassNow);
    check("lostTransform", data.glassNow);
  } finally {
    await browser.close();
  }
});

async function draw(passes) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("A WebGPU adapter is required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const U = GPUBufferUsage, T = GPUTextureUsage, size = [32, 32], format = "rgba16float";
  const cmd = device.createCommandEncoder();
  const buffer = (data, usage = U.STORAGE) => {
    const b = device.createBuffer({ size: data.byteLength, usage: usage | U.COPY_DST });
    device.queue.writeBuffer(b, 0, data);
    return { buffer: b };
  };
  const uniform = floats => buffer(new Float32Array(floats), U.UNIFORM);
  const image = (fmt = format) => device.createTexture({
    size, format: fmt, usage: T.RENDER_ATTACHMENT | T.TEXTURE_BINDING | T.COPY_SRC,
  });
  const stage = ({ code, entryPoint }) => ({ module: device.createShaderModule({ code }), entryPoint });
  function bind(pass, name, resources) {
    const pipeline = pipelines[name], bindings = passes[name].bindings;
    pass.setPipeline(pipeline);
    for (let i = 0; i <= Math.max(...bindings.map(b => b.group)); ++i) {
      const entries = bindings.filter(b => b.group === i).map(b => ({ binding: b.binding, resource: resources[b.name] }));
      pass.setBindGroup(i, device.createBindGroup({ layout: pipeline.getBindGroupLayout(i), entries }));
    }
  }
  const mesh = { arrayStride: 88, attributes: [3, 3, 4, 2, 2, 4, 4].map((n, shaderLocation) => ({
    shaderLocation, offset: [0, 12, 24, 40, 48, 56, 72][shaderLocation], format: "float32x" + n,
  })) };
  const ids = { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: 7, offset: 0, format: "uint32x2" }] };
  const previous = { arrayStride: 88, attributes: [{ shaderLocation: 8, offset: 0, format: "float32x3" }] };
  const blend = {
    color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha" },
    alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha" },
  };
  const pipelines = {}, heaps = {};
  for (const [name, p] of Object.entries(passes)) {
    if (p.compute) {
      pipelines[name] = await device.createComputePipelineAsync({ layout: "auto", compute: stage(p.compute) });
      continue;
    }
    const glass = name === "glass", taa = name === "taa";
    const curr = name === "solid" ? { ...mesh, attributes: mesh.attributes.slice(0, 1) } : mesh;
    const buffers = taa ? [] : [curr, ids];
    if (!taa && !glass && name !== "rigid") buffers.push(previous);
    pipelines[name] = await device.createRenderPipelineAsync({
      layout: "auto", vertex: { ...stage(p.vertex), buffers },
      fragment: { ...stage(p.fragment), targets: [{ format, blend: glass ? blend : undefined }] },
      primitive: { cullMode: name === "solid" ? "back" : "none" },
      depthStencil: taa ? undefined : { format: "depth32float", depthWriteEnabled: !glass, depthCompare: "less-equal" },
    });
    if (p.layout.stride_bytes) {
      const bytes = new Uint8Array(p.layout.stride_bytes);
      for (const field of p.layout.params) bytes.set(field.default_bytes, field.offset);
      heaps[name] = buffer(bytes);
    }
  }

  // Skin the same quad for three poses. Feed the compute outputs directly
  // to vertex slots 0 and 2, including the full 22-float MeshVertex stride.
  const corners = [[0, 0], [1, 0], [1, 1], [0, 0], [1, 1], [0, 1]];
  const vertices = buffer(new Float32Array(corners.flatMap(([u, v]) =>
    [u - 0.5, v - 0.5, 0.5, 0, 0, 1, 1, 0, 0, 1, u, v, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0])));
  const weights = new Float32Array(6 * 8);
  const joints = new Uint32Array(weights.buffer);
  corners.forEach(([, v], i) => { joints[i * 8] = v; weights[i * 8 + 4] = 1; });
  const influences = buffer(weights), zero = buffer(new Float32Array(4));
  const params = buffer(new Uint32Array([0, 6, 1, 0, 0, 0, 0, 0]), U.UNIFORM);
  const matrix = (x, y, w = 1) => [w, 0, 0, 0, 0, w, 0, 0, 0, 0, w, 0, x * w, y * w, 0, w];
  function skin(bottom, top, dy) {
    const palette = buffer(new Float32Array([...matrix(bottom, dy), ...matrix(top, dy)]));
    const deformed = device.createBuffer({ size: 6 * 88, usage: U.STORAGE | U.VERTEX });
    const pass = cmd.beginComputePass();
    bind(pass, "skin", { vertices, influences, palette, deformed: { buffer: deformed }, params,
      morph_offsets: zero, morph_deltas: zero, morph_weights: zero });
    pass.dispatchWorkgroups(1);
    pass.end();
    return deformed;
  }
  const home = skin(0, 0, 0), lifted = skin(-0.25, -0.25, 0.125), bent = skin(0, -0.25, 0.125);
  const drawIds = buffer(new Uint32Array(2), U.VERTEX).buffer;
  function object(prevX = 0, valid = true, x = 0, sx = 1, z = 0) {
    const data = new Float32Array(48);
    const rows = (scale, tx, tz) => [scale, 0, 0, tx, 0, 1, 0, 0, 0, 0, 1, tz];
    data.set(rows(sx, x, z));
    data.set(rows(1, 0, 0), 12);
    new Uint32Array(data.buffer)[19] = Number(valid);
    data.set(rows(sx, prevX, z), 24);
    return buffer(data);
  }
  function globals(oldTime) {
    const data = new Float32Array(40);
    data.set([1, oldTime, 1 / 60, 17]);
    return uniform(data);
  }
  const color = target => [{ view: target.createView(), loadOp: "clear", storeOp: "store", clearValue: [0, 0, 0, 0] }];
  function motion(name, { now = home, old = home, prevX = 0, valid = true, oldTime = 1, w = 1 } = {}) {
    const mv = image(), z = image("depth32float");
    // Previous projection includes half a pixel of jitter, cancelled by GeometryView.
    const geometry = uniform([...matrix(0, 0), ...matrix(1 / 32, 1 / 32, w), 0, 0, 1 / 64, -1 / 64]);
    const pass = cmd.beginRenderPass({ colorAttachments: color(mv), depthStencilAttachment: {
      view: z.createView(), depthLoadOp: "clear", depthStoreOp: "store", depthClearValue: 1,
    } });
    bind(pass, name, { geometry, objects: object(prevX, valid), user_globals: globals(oldTime), material_heap: heaps[name] });
    pass.setVertexBuffer(0, now);
    pass.setVertexBuffer(1, drawIds);
    if (name !== "rigid") pass.setVertexBuffer(2, old);
    pass.draw(6);
    pass.end();
    return { mv, z };
  }
  const still = motion("solid", { w: 2 }), bend = motion("solid", { old: bent });
  const reverse = motion("solid", { now: lifted }), mask = motion("mask", { old: lifted, prevX: 0.125 });
  const waveStill = motion("wave"), wave = motion("wave", { oldTime: 0.5 });
  const world = { prevX: 0.25 }, timed = { ...world, oldTime: 0.5 };
  const rigidWorld = motion("rigid", world), rigidTimed = motion("rigid", timed);
  const skinnedWorld = motion("wave", world), skinnedTimed = motion("wave", timed);
  const moving = { old: lifted, prevX: 0.125, oldTime: 0.5 };
  const both = motion("both", moving), invalid = motion("both", { ...moving, valid: false });
  const behind = motion("solid", { old: lifted, w: -1 });

  function pane(x, z) {
    const target = image(), view = passes.glass.bindings.find(b => b.name === "view");
    const data = new Float32Array(view.minimum_size / 4);
    data.set(matrix(0, 0));
    data[view.fields.find(f => f.name === "env_params").offset / 4 + 1] = 1;
    const pass = cmd.beginRenderPass({ colorAttachments: color(target), depthStencilAttachment: {
      view: z.createView(), depthLoadOp: "load", depthStoreOp: "store",
    } });
    bind(pass, "glass", { view: uniform(data), objects: object(x + 0.25, true, x, 0.5, -0.25),
      material_heap: heaps.glass, user_globals: globals(0.5) });
    pass.setVertexBuffer(0, home);
    pass.setVertexBuffer(1, drawIds);
    pass.draw(6);
    pass.end();
    return target;
  }
  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  function taa(src, { mv, z }, history, valid) {
    const target = image(), data = new Float32Array(48);
    data.set([32, 32, 0.1, 1.9, 1 / 60, 17, Number(valid), 0.9], 36);
    const pass = cmd.beginRenderPass({ colorAttachments: color(target) });
    bind(pass, "taa", { params: uniform(data), src: src.createView(), post_sampler: sampler,
      depth_tex: z.createView(), velocity: mv.createView(), history: history.createView() });
    pass.draw(3);
    pass.end();
    return target;
  }
  const background = motion("solid", { prevX: -0.125 });
  const before = pane(0.25, still.z), current = pane(0, background.z);
  const history = taa(before, still, image(), false);
  const continuous = taa(current, background, history, true), cut = taa(current, background, history, false);
  // The same colors and history should align when the opaque surface also moves left four pixels.
  const coMoving = taa(current, motion("solid", { prevX: 0.25 }), history, true);
  const occluded = taa(current, motion("solid", { prevX: -0.125, w: 2 }), history, true);
  const lost = taa(current, motion("solid", { prevX: -0.125, valid: false }), history, true);

  // At x=12 a gray 0.25 stripe has 0.375 neighbors. The old value
  // 0.3125 is inside the clip box and should retain the full 0.9 weight.
  function stripes(even, odd) {
    const target = device.createTexture({ size, format, usage: T.COPY_DST | T.TEXTURE_BINDING });
    const pixels = new Float16Array(32 * 32 * 4);
    for (let i = 0; i < pixels.length; i += 8) pixels.set([even, even, even, 1, odd, odd, odd, 1], i);
    device.queue.writeTexture({ texture: target }, pixels, { bytesPerRow: 256 }, size);
    return target;
  }
  const opaque = taa(stripes(0.25, 0.375), motion("solid"), stripes(0.3125, 0.3125), true);
  const images = [still.mv, bend.mv, reverse.mv, mask.mv, waveStill.mv, wave.mv, both.mv, invalid.mv, behind.mv,
    rigidWorld.mv, rigidTimed.mv, skinnedWorld.mv, skinnedTimed.mv, mask.z, both.z, invalid.z, behind.z,
    background.mv, background.z, before, current, continuous, coMoving, cut, occluded, lost, opaque];
  const stride = 32 * 256;
  const read = device.createBuffer({ size: images.length * stride, usage: U.MAP_READ | U.COPY_DST });
  images.forEach((texture, i) => cmd.copyTextureToBuffer({ texture }, { buffer: read, offset: i * stride, bytesPerRow: 256 }, size));
  device.queue.submit([cmd.finish()]);
  const error = await device.popErrorScope();
  if (error) throw Error(error.message);
  await read.mapAsync(GPUMapMode.READ);
  const bytes = read.getMappedRange();
  const offset = (texture, y) => images.indexOf(texture) * stride + y * 256;
  function speed({ mv }, x = 20, y = 16) {
    const [u, v, w, valid] = new Float16Array(bytes, offset(mv, y) + 8 * x, 4);
    return [u * 32, v * 32, w, valid];
  }
  const depth = ({ z }, x) => new Float32Array(bytes, offset(z, 16) + x * 4, 1)[0];
  const red = texture => [12, 19, 20, 24].map(x => new Float16Array(bytes, offset(texture, 16) + 8 * x, 1)[0]);
  const result = {
    adapter: adapter.info.vendor, fallback: adapter.info.isFallbackAdapter,
    still: speed(still), top: speed(bend, 18, 10), bottom: speed(bend, 18, 21), reverse: speed(reverse, 16),
    mask: speed(mask), maskHole: speed(mask, 14), waveStill: speed(waveStill), timeOnly: speed(wave),
    waveLeft: speed(wave, 14), both: speed(both), bothHole: speed(both, 14),
    rigidWorldOnly: speed(rigidWorld), rigidWorldAndTime: speed(rigidTimed),
    skinnedWorldOnly: speed(skinnedWorld), skinnedWorldAndTime: speed(skinnedTimed),
    depths: [depth(mask, 20), depth(mask, 14), depth(both, 20), depth(both, 14)],
    invalid: speed(invalid), behind: speed(behind), invalidDepths: [depth(invalid, 20), depth(behind, 20)],
    glassBefore: red(before), glassNow: red(current), underGlass: speed(background, 19),
    uncovered: speed(background, 20), glassDepth: [depth(background, 19), depth(background, 20)],
    continuous: red(continuous), coMoving: red(coMoving), cut: red(cut), occluded: red(occluded),
    lostTransform: red(lost), opaqueHistory: red(opaque).slice(0, 1),
  };
  read.unmap();
  device.destroy();
  return result;
}
