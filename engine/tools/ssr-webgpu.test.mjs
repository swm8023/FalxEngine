// Run the working tree's two SSR fragment entries on a perspective floor / wall.
// No editor, project, packaged shader library or network is required.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { chromium } from "playwright";
import { loadWgslIncludes, VIEW_BYTES } from "./shader-test-utils.mjs";

async function source() {
  const base = new URL("../assets/shaders/system/", import.meta.url);
  const manifest = await readFile(new URL("post-ssr.shader.toml", base), "utf8");
  const file = manifest.match(/^source\s*=\s*"([^"]+)"/m)?.[1];
  assert.ok(file, "post-ssr.shader.toml must identify its WESL source");
  const ssr = await readFile(new URL(file, base), "utf8");
  for (const role of ["post_ssr_trace", "post_ssr_denoise"]) {
    assert.ok(ssr.includes("@pass(role(" + role + "), vertex(vertex_main)"), role);
  }
  // Strip WESL module metadata only. Keep the entry points and production helpers.
  const post = await loadWgslIncludes("post_common");
  const shading = await loadWgslIncludes("shading");
  return [
    await loadWgslIncludes("scene_common", "gbuffer"),
    post.match(/struct Screen\s*\{[\s\S]*?fn view_depth\([\s\S]*?\n\}/)[0],
    shading.match(/fn unit_vector\([\s\S]*?\n\}/)[0],
    ssr.replace(/^import [^;]*;|^@(?:shader|pass)\(.*$/gm, ""),
  ].join("\n");
}

// Camera at (0,1,0), looking towards +Z, 60° vertical field of view. Generate
// current/old depth independently, with the wall's previous clip W in velocity.
// The old HDR wall has a bright vertical strip, or a constant reference colour.
const fixture = `
struct Setup {
    camera: vec4f, // pitch, previous pitch, wall distance, floor roughness
    flags: vec4f,  // validity, previous depth scale, previous UV shift, strip width
    size: vec4f,   // viewport, near, far
    extras: vec4f, // depth step, old V shift, shading model, strip centre
}
@group(0) @binding(1) var<uniform> setup: Setup;
struct Inputs {
    @location(0) a: vec4f,
    @location(1) c: vec4f,
    @location(2) mv: vec4f,
    @location(3) old: vec4f,
    @builtin(frag_depth) depth: f32,
}
fn surfaces(y: f32, pitch: f32) -> vec2f {
    let floor_z = 1.0 / max(1e-5, sin(pitch) - cos(pitch) * y);
    let wall_z = setup.camera.z / (cos(pitch) + sin(pitch) * y);
    return vec2f(floor_z, wall_z);
}
@fragment fn make_inputs(screen: Screen) -> Inputs {
    let uv = screen.position.xy / setup.size.xy;
    let y = (1.0 - 2.0 * uv.y) / sqrt(3.0);
    let pitch = setup.camera.x;
    let d = surfaces(y, pitch);
    let old = surfaces(y, setup.camera.y);
    // The blocker frame has a horizontal depth step in the ray path and
    // a one-pixel unlit foreground strip to exercise the bilateral upsampler.
    let strip_x = floor(setup.size.x * .38);
    let foreground = setup.extras.x < setup.size.w && floor(screen.position.x) == strip_x;
    let step_z = select(setup.size.w, setup.extras.x, uv.y < 0.43);
    let occluder = select(step_z, 1.0, foreground);
    let z = min(occluder, min(d.x, d.y));
    let angle = pitch - setup.camera.y;
    let w = cos(angle) + sin(angle) * y;
    let old_ndc = vec2f(uv.x - 0.5, -0.5 * sqrt(3.0) * (cos(angle)*y - sin(angle))) / w;
    let previous = old_ndc + 0.5 + vec2f(setup.flags.z, setup.extras.y);
    let n = vec3f(0.0, cos(pitch), -sin(pitch));
    let rough = select(1.0, setup.camera.w, d.x < d.y);
    let stripe = abs(uv.x - setup.extras.w) < setup.flags.w;
    let color = select(vec3f(0.0, 0.0, 0.25), vec3f(2.0, 1.0, 0.5), stripe);
    let near = setup.size.z;
    let far = setup.size.w;
    return Inputs(
        vec4f(oct_pack_unorm(n), rough, 0.0),
        vec4f(0.0, 0.5, 0.0, select(setup.extras.z/255.0, 0.0, foreground)),
        vec4f(uv - previous, z * w, setup.flags.x),
        vec4f(color, min(occluder, min(old.x, old.y)) * setup.flags.y),
        far * (1.0 - near / z) / (far - near)
    );
}
`;

async function render({ code, viewBytes, cases }) {
  const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw Error("WebGPU adapter required");
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  const module = device.createShaderModule({ code });
  const errors = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
  if (errors.length) throw Error(errors.map(m => m.lineNum + ": " + m.message).join("\n"));
  const hdr = "rgba16float", depth = "depth24plus-stencil8";
  const pipeline = (entryPoint, formats, depthStencil) => device.createRenderPipelineAsync({
    layout: "auto", vertex: { module, entryPoint: "vertex_main" },
    fragment: { module, entryPoint, targets: formats.map(format => ({ format })) },
    depthStencil,
  });
  const formats = ["rgb10a2unorm", "rgba8unorm", hdr, hdr];
  const inputs = await pipeline("make_inputs", formats,
    { format: depth, depthWriteEnabled: true, depthCompare: "always" });
  const trace = await pipeline("post_ssr_trace", [hdr]);
  const denoise = await pipeline("post_ssr_denoise", [hdr]);
  const sampler = device.createSampler({ minFilter: "linear", magFilter: "linear" });
  const outputs = [];
  for (const { width, height, full, frames, sweep } of cases) {
    const rw = full ? width : Math.ceil(width / 2), rh = full ? height : Math.ceil(height / 2);
    const resources = [];
    function buffer(size, usage) {
      const b = device.createBuffer({ size, usage });
      resources.push(b);
      return b;
    }
    function uniform(data) {
      const b = buffer(data.byteLength, GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST);
      device.queue.writeBuffer(b, 0, data);
      return { buffer: b };
    }
    function texture(format, size = [width, height]) {
      const t = device.createTexture({ size, format, usage: GPUTextureUsage.RENDER_ATTACHMENT |
        GPUTextureUsage.TEXTURE_BINDING | (format === hdr ? GPUTextureUsage.COPY_SRC : 0) });
      resources.push(t);
      return t;
    }
    const [a, c, velocity, history] = formats.map(f => texture(f));
    const z = texture(depth), raw = texture(hdr, [rw, rh]), result = texture(hdr);
    const near = 0.1, far = 30;
    const sx = Math.sqrt(3) * height / width, sy = Math.sqrt(3);
    const A = far / (far - near), B = -near * A;
    const view = new Float32Array(viewBytes / 4);
    view.set([sx,0,0,0, 0,sy,0,0, 0,0,A,1, 0,0,B,0]);
    view.set([near, far, 16, 1], 2832 / 4);
    const params = uniform(new Float32Array([
      1/sx,0,0,0, 0,1/sy,0,0, 0,0,0,1/B, 0,0,1,-A/B,
      width, height, near, far, Number(full), 1, 16, 0,
    ]));
    const scene = { 0: uniform(view) };
    const common = { 0: params, 1: a.createView(), 3: z.createView({ aspect: "depth-only" }) };
    const traceData = { ...common, 2: c.createView(), 4: velocity.createView(), 5: history.createView(), 6: sampler };
    const denoiseData = { ...common, 7: raw.createView() };
    const row = w => Math.ceil(w * 8 / 256) * 256;
    // Only read back the centre strip during full-frame sweeps.
    const left = sweep ? Math.floor(width / 2) - 48 : 0;
    const readWidth = width - 2 * left;
    const offset = sweep ? 0 : row(rw) * rh;
    const read = buffer(offset + row(readWidth) * height, GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST);
    const captures = [], previousBands = [];
    for (const frame of frames) {
      const { pitch, prev = pitch, wall = 4, rough = .04, valid = 1, scale = 1,
        shift = 0, strip = 1, blocker = far, dy = 0, model = 1, center = .5 } = frame;
      const commands = device.createCommandEncoder();
      function draw(pso, targets, groups, depthStencilAttachment) {
        const pass = commands.beginRenderPass({
          colorAttachments: targets.map(t => ({
            view: t.createView(), loadOp: "clear", storeOp: "store", clearValue: [0,0,0,0],
          })), depthStencilAttachment,
        });
        pass.setPipeline(pso);
        groups.forEach((bindings, group) => pass.setBindGroup(group, device.createBindGroup({
          layout: pso.getBindGroupLayout(group),
          entries: Object.entries(bindings).map(([binding, resource]) => ({ binding: +binding, resource })),
        })));
        pass.draw(3);
        pass.end();
      }
      const data = uniform(new Float32Array([
        pitch, prev, wall, rough, valid, scale, shift, strip, width, height, near, far, blocker, dy, model, center,
      ]));
      draw(inputs, [a, c, velocity, history], [{ 1: data }], {
        view: z.createView(), depthLoadOp: "clear", depthClearValue: 1, depthStoreOp: "store",
        stencilLoadOp: "clear", stencilClearValue: 0, stencilStoreOp: "discard",
      });
      draw(trace, [raw], [scene, traceData]);
      draw(denoise, [result], [scene, denoiseData]);
      if (!sweep) {
        commands.copyTextureToBuffer({ texture: raw }, { buffer: read, bytesPerRow: row(rw) }, [rw, rh]);
      }
      commands.copyTextureToBuffer({ texture: result, origin: [left, 0] },
        { buffer: read, offset, bytesPerRow: row(readWidth) }, [readWidth, height]);
      device.queue.submit([commands.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const pixels = new Float16Array(read.getMappedRange());
      function pixel(x, y, low = false) {
        const index = ((low ? 0 : offset) + y * row(low ? rw : width) + x * 8) / 2;
        return Array.from(pixels.subarray(index, index + 4));
      }
      function at(v, low = false) {
        return pixel(Math.floor((low ? rw : width) / 2), Math.floor(v * (low ? rh : height)), low);
      }
      if (!sweep) {
        const x = Math.floor(.38 * width), y = Math.floor(.80 * height);
        captures.push({
          strip: pixel(x, y), neighbor: pixel(x - 3, y),
          raw: at(.6, true), resolved: at(.6), far: at(.8), wall: at(.2),
          side: pixel(Math.floor(.44 * width), Math.floor(.6 * height)),
        });
      } else {
        // Project the same 53 x 21 world points from pitch .30 into every frame.
        // A planar reflection of a uniform wall has zero change. Normalise by
        // the HDR wall luminance so alpha-only and RGB-only losses both count.
        const light = (x, y) => {
          const i = (y * row(readWidth) + (x - left) * 8) / 2;
          const Y = .2126 * pixels[i] + .7152 * pixels[i+1] + .0722 * pixels[i+2];
          return Y * pixels[i+3] / (2 * .2126 + .7152 + .5 * .0722);
        };
        const lerp = (a, b, f) => a + (b - a) * f;
        const sample = (x, y) => {
          const i = Math.floor(x), j = Math.floor(y);
          const line = k => lerp(light(i, k), light(i + 1, k), x - i);
          return lerp(line(j), line(j + 1), y - j);
        };
        captures.push(sweep.map((edgePitch, band) => {
          // From the mirror image of the eye at height -1, solve for the
          // floor point whose wall hit reaches the top edge at edgePitch.
          const reference = .30;
          const slope = 2 / wall + Math.tan(Math.PI / 6 - edgePitch);
          const center = Math.tan(Math.atan(slope) - reference);
          const values = [];
          let mean = 0;
          for (let dy = -10; dy <= 10; ++dy) {
            const angle = Math.atan(center + 2 * dy / (height * sy)) + reference;
            const v = .5 + .5 * sy * Math.tan(angle - pitch);
            const scaleX = Math.cos(angle - reference) / Math.cos(angle - pitch);
            for (let dx = -26; dx <= 26; ++dx) {
              const value = sample(width * .5 + dx * scaleX - .5, v * height - .5);
              values.push(value);
              if (dy === 0 && Math.abs(dx) <= 14 && dx % 2 === 0) mean += value / 15;
            }
          }
          const last = previousBands[band];
          previousBands[band] = values;
          const delta = last && values.map((v, i) => Math.abs(v - last[i])).sort((a, b) => a - b);
          return { mean, p95: last ? delta[Math.ceil(delta.length * .95) - 1] : 0 };
        }));
      }
      read.unmap();
    }
    resources.forEach(r => r.destroy());
    outputs.push(captures);
  }
  const error = await device.popErrorScope();
  device.destroy();
  if (error) throw Error(error.message);
  return { adapter: [adapter.info.vendor, adapter.info.architecture], outputs };
}

function checkPixels(captures, label) {
  const [still, detail, shifted, tracked, glossy, moving, blocked, ...rejected] = captures;
  for (const { raw, resolved, wall } of [still, detail, tracked, glossy, moving]) {
    for (const [r, g, b, confidence] of [raw, resolved]) {
      assert.ok(confidence > .95 && Math.abs(r - 2) < .05 && Math.abs(g - 1) < .03 &&
        Math.abs(b - .5) < .02, label + " stationary HDR detail lost");
    }
    assert.deepEqual(wall, [0, 0, 0, 0], label + " rough wall");
  }
  assert.ok(still.far[3] > .95, label + " coarse overshoot punched a hole in a flat wall");
  for (const [r, g, b, confidence] of [detail.side, shifted.raw, shifted.resolved]) {
    assert.ok(confidence > .95 && r < .01 && g < .01 && Math.abs(b - .25) < .01,
      label + " did not sample the reprojected stripe background");
  }
  assert.ok(blocked.far[3] > .95, label + " visible blocker must reflect");
  assert.deepEqual(blocked.strip, [0, 0, 0, 0], label + " upsampling leaked onto a one-pixel foreground");
  assert.ok(blocked.neighbor[3] > .95, label + " lost the reflection next to the foreground");
  for (const { raw, resolved } of [blocked, ...rejected]) {
    assert.deepEqual(raw, [0, 0, 0, 0], label + " invalid hit");
    assert.deepEqual(resolved, [0, 0, 0, 0], label + " resolve leaked across a rejection");
  }
}

const startPitch = .19, pitchStep = .02;

function checkSweep(t, captures, label, sweep) {
  for (const [band, edgePitch] of sweep.entries()) {
    const series = captures.map(frame => frame[band]);
    const means = series.map(f => f.mean);
    const changes = means.slice(1).map((v, i) => Math.abs(v - means[i]));
    const mid = series.length / 2;
    const cross = Math.floor((edgePitch - startPitch) / pitchStep);
    const outgoing = Math.max(...changes.slice(0, mid - 1));
    const local = Math.max(...changes.slice(cross - 2, cross + 3));
    const returning = Math.max(...changes.slice(mid));
    const p95 = Math.max(...series.slice(0, mid).map(v => v.p95));
    const p95Back = Math.max(...series.slice(mid).map(v => v.p95));
    const fmt = n => n.toFixed(4);
    const tag = label + " pitch " + edgePitch;
    t.diagnostic(tag + " exit/local/return/P95-out/P95-back " +
      [outgoing, local, returning, p95, p95Back].map(fmt).join("/") +
      " frames 6-9 " + means.slice(5, 9).map(fmt).join("/"));
    assert.ok(means.slice(0, 4).every(v => Math.abs(v - 1) < .015), tag + " early fading");
    assert.ok(means.at(-1) > .985 && means[mid - 1] === 0, tag + " incorrect visibility");
    for (let i = 1; i < mid; ++i) {
      assert.ok(means[i] <= means[i - 1] + .015, tag + " brightened on exit");
      assert.ok(means[mid + i] >= means[mid + i - 1] - .015, tag + " dimmed on return");
    }
    // At .02 rad/frame a .048 UV smoothstep spans about two frames.
    // Bound the whole trajectory so a jump cannot just move outside the window.
    assert.ok(Math.max(outgoing, returning, p95, p95Back) < .8, tag + " abrupt transition");
  }
}

test("WebGPU production SSR trace and bilateral resolve", { timeout: 90000 }, async t => {
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  try {
    const page = await browser.newPage();
    await page.route("**/*", route => route.fulfill({ body: "<!doctype html>", contentType: "text/html" }));
    await page.goto("http://localhost/");
    const frames = [
      {}, { strip: .027 }, { strip: .027, shift: .12 }, { strip: .027, center: .62, shift: .12 },
      { rough: .12 }, { prev: .23 },
      { blocker: 3.15 }, { valid: 0 }, { scale: .5 }, { model: 0 }, { rough: .5 },
    ];
    for (const shift of [-.7, 0, .7]) {
      for (const dy of [-.7, 0, .7]) {
        if (shift || dy) frames.push({ shift, dy });
      }
    }
    const cases = [[160, 90, false], [161, 91, false], [320, 180, false], [321, 181, false], [321, 181, true]]
      .map(([width, height, full]) => ({ width, height, full, frames: frames.map(f => ({ pitch: .25, ...f })) }));
    // Repeat the turn backwards with fresh velocities.
    const forward = Array.from({ length: 13 }, (_, i) => startPitch + i * pitchStep);
    const pitches = [...forward, ...forward.toReversed()];
    for (const [width, height, full] of [[1280, 720, false], [1920, 1080, false], [541, 1081, false], [1920, 1080, true]]) {
      cases.push({ width, height, full, sweep: [.32, .335],
        frames: pitches.map((pitch, i) => ({ pitch, prev: pitches[i - 1] })) });
    }
    const { adapter, outputs } = await page.evaluate(render, { code: await source() + fixture, viewBytes: VIEW_BYTES, cases });
    t.diagnostic("Adapter " + adapter.join("/"));
    for (const [i, { width, height, full, sweep }] of cases.entries()) {
      const label = width + "x" + height + (full ? " full" : " half");
      await t.test(label, child => {
        if (sweep) checkSweep(child, outputs[i], label, sweep);
        else checkPixels(outputs[i], label);
      });
    }
  } finally {
    await browser.close();
  }
});
