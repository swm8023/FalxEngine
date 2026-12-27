import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile, readdir } from "node:fs/promises";
import { once } from "node:events";
import { HttpFileSystem } from "../launchers/web/host/file-system.js";
import { bindGameplayInput, prepareRenderPipeline, viewportSize } from "../launchers/web/host/engine.js";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { validateWebCompression } from "./zip-test-utils.mjs";

test("asset downloads retry transient responses and truncated bodies but never 404 or cancellation", async t => {
  const attempts = new Map();
  const server = createServer((req, res) => {
    const count = (attempts.get(req.url) || 0) + 1;
    attempts.set(req.url, count);
    if (req.url === "/absent") return res.writeHead(404).end();
    if (count === 1) return res.writeHead(503).end();
    if (count === 2) return res.writeHead(200, { "Content-Length": 8, Connection: "close" }).end("cut");
    res.end("complete");
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());
  const fs = new HttpFileSystem(`http://127.0.0.1:${server.address().port}/`);
  assert.equal(new TextDecoder().decode(await fs.readAll("mesh.fcook")), "complete");
  assert.equal(attempts.get("/mesh.fcook"), 3);
  await assert.rejects(fs.readAll("absent"), /404/);
  assert.equal(attempts.get("/absent"), 1);
  const controller = new AbortController();
  const pending = fs.readAll("cancelled", controller.signal);
  await once(server, "request");
  controller.abort();
  await assert.rejects(pending, { name: "AbortError" });
  assert.equal(attempts.get("/cancelled"), 1);
});

test("the production editor ships matching compressed runtime and UI assets", async () => {
  const entries = new Map();
  for (const dir of ["dist/editor", "dist/editor/ui-assets"]) {
    for (const name of await readdir(dir)) {
      if (!/\.(wasm|js|css|fshader)$/.test(name)) continue;
      for (const suffix of ["", ".br", ".gz"]) {
        const path = resolve(dir, name + suffix);
        entries.set(path, await readFile(path));
      }
    }
  }
  assert.ok(entries.has(resolve("dist/editor/editor-runtime_bg.wasm")));
  assert.ok([...entries.keys()].some(name => name.endsWith(".css")));
  validateWebCompression(entries);
});

test("Gameplay forwards simultaneous touch contacts in canvas coordinates without mouse duplicates", t => {
  const events = [], captured = [];
  const canvas = Object.assign(new EventTarget(), {
    focus() {},
    getBoundingClientRect: () => ({ left: 10, top: 20 }),
    setPointerCapture: id => captured.push(id),
  });
  const oldWindow = globalThis.window;
  globalThis.window = new EventTarget();
  t.after(() => {
    if (oldWindow === undefined) delete globalThis.window;
    else globalThis.window = oldWindow;
  });
  bindGameplayInput(canvas, { pushInput: event => events.push(event) });
  const touch = (type, pointerId, clientX, clientY) => canvas.dispatchEvent(
    Object.assign(new Event(type), { pointerType: "touch", pointerId, clientX, clientY, button: 0 })
  );
  touch("pointerdown", 9, 45, 90);
  touch("pointerdown", 3, 260, 90);
  touch("pointermove", 3, 290, 90);
  touch("pointerup", 9, 45, 60);
  touch("pointerleave", 9, 45, 60);
  touch("pointercancel", 3, 290, 90);
  assert.deepEqual(captured, [9, 3]);
  assert.deepEqual(events, [
    { type: "touch_start", id: 9, x: 35, y: 70 },
    { type: "touch_start", id: 3, x: 250, y: 70 },
    { type: "touch_move", id: 3, x: 280, y: 70 },
    { type: "touch_end", id: 9, x: 35, y: 40 },
    { type: "touch_cancel", id: 3 },
  ]);
});

test("Gameplay web input bridges IME composition, PointerLock delta, wheel normalization, and fullscreen shortcuts", t => {
  const events = [], commands = [];
  const canvas = Object.assign(new EventTarget(), {
    focus() {},
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
    setPointerCapture() {},
  });
  const oldWindow = globalThis.window;
  const oldDocument = globalThis.document;
  globalThis.window = new EventTarget();
  globalThis.document = Object.assign(new EventTarget(), {
    pointerLockElement: null,
    fullscreenElement: null,
    hidden: false,
    hasFocus: () => true,
  });
  t.after(() => {
    if (oldWindow === undefined) delete globalThis.window;
    else globalThis.window = oldWindow;
    if (oldDocument === undefined) delete globalThis.document;
    else globalThis.document = oldDocument;
  });
  bindGameplayInput(canvas, {
    pushInput: event => events.push(event),
    applyWindowCommands: cmds => commands.push(...cmds),
    windowConfig: { fullscreen_shortcuts: true },
  });

  // Wheel normalization (pixel mode / 36, positive = scroll up)
  canvas.dispatchEvent(Object.assign(new Event("wheel"), { deltaMode: 0, deltaX: 0, deltaY: -108 }));
  // Pointer leave clears hover
  canvas.dispatchEvent(Object.assign(new Event("pointerleave"), { pointerType: "mouse" }));
  // PointerLock emits relative pointer_delta instead of absolute pointer_move
  globalThis.document.pointerLockElement = canvas;
  canvas.dispatchEvent(Object.assign(new Event("pointermove"), { pointerType: "mouse", movementX: 12, movementY: -7 }));
  globalThis.document.pointerLockElement = null;
  // IME suppresses intermediate keydown and commits CJK text on compositionend
  canvas.dispatchEvent(new Event("compositionstart"));
  globalThis.window.dispatchEvent(Object.assign(new Event("keydown"), { code: "KeyA", key: "a", preventDefault() {} }));
  canvas.dispatchEvent(Object.assign(new Event("compositionend"), { data: "你好" }));
  // F11 toggles fullscreen and is suppressed from gameplay key_down
  let prevented = false;
  globalThis.window.dispatchEvent(Object.assign(new Event("keydown"), { code: "F11", key: "F11", repeat: false, preventDefault() { prevented = true; } }));

  assert.equal(prevented, true);
  assert.deepEqual(commands, [{ type: "toggle_fullscreen" }]);
  assert.deepEqual(events, [
    { type: "wheel", dx: -0, dy: 3 },
    { type: "pointer_leave" },
    { type: "pointer_delta", dx: 12, dy: -7 },
    { type: "text_input", text: "你好" },
  ]);
});

test("WebGPU lowers once, keeps the device available, and wraps only the resolved PSO", async () => {
  const descriptor = { label: "Forward", fragment: { module: {}, constants: { USE_ALPHA_MASK: true } } };
  const scratch = {}, compiled = {};
  const { promise, resolve } = Promise.withResolvers();
  let requests = 0;
  class Device {
    createShaderModule() { return {}; }
    createRenderPipeline(d) {
      assert.notEqual(d, descriptor, "the expensive pipeline must not use synchronous creation");
      return scratch;
    }
    createRenderPipelineAsync(d) {
      assert.equal(d, descriptor);
      requests++;
      return promise;
    }
  }
  const device = new Device();
  let raw;
  const create = () => { raw = device.createRenderPipeline(descriptor); };
  const ticket = prepareRenderPipeline(device, undefined, create);
  assert.equal(Object.hasOwn(device, "createRenderPipeline"), false);
  assert.equal(prepareRenderPipeline(device, ticket, assert.fail), ticket);
  resolve(compiled);
  await promise;
  assert.equal(prepareRenderPipeline(device, ticket, create), undefined);
  assert.equal(raw, compiled);
  assert.equal(requests, 1);
  assert.equal(Object.hasOwn(device, "createRenderPipeline"), false);
  assert.throws(() => prepareRenderPipeline(device, undefined, () => { throw Error("bad layout"); }), /bad layout/);
  assert.equal(Object.hasOwn(device, "createRenderPipeline"), false);
  device.createRenderPipelineAsync = async () => { throw Error("compile failed"); };
  const failed = prepareRenderPipeline(device, undefined, create);
  await Promise.resolve();
  assert.throws(() => prepareRenderPipeline(device, failed, create), /compile failed/);
});

test("the editor scales the backing buffer uniformly at high density", () => {
  assert.deepEqual(viewportSize(1200, 800, 1, "auto", "1.5"), [1800, 1200]);
  assert.deepEqual(viewportSize(1200, 800, 2, "auto", "1.5"), [2400, 1600]);
  assert.deepEqual(viewportSize(1200, 800, 1, "1", "2"), [1200, 800]);
  assert.deepEqual(viewportSize(1280, 720, 1.5, "1.5"), [2880, 1620]);
  assert.deepEqual(viewportSize(2880, 1440, 1, "2"), [5760, 2880]);
  assert.deepEqual(viewportSize(5120, 1440, 2, "2"), [8192, 2304]);
  assert.deepEqual(viewportSize(1440, 5120, 2, "2"), [2304, 8192]);
  assert.deepEqual(viewportSize(0, 0, NaN), [1, 1]);
});

async function server(handler) {
  const server = createServer(handler);
  server.listen(0, "127.0.0.1"); await once(server, "listening");
  return { url: "http://127.0.0.1:" + server.address().port + "/", close: () => new Promise(resolve => server.close(resolve)) };
}

test("HTTP readAll, ranges, bounded fallback, versions, read-only and conditional write errors (no readManifest)", async () => {
  const payload = Buffer.from(Array.from({ length: 10000 }, (_, i) => i % 251));
  const fcookPayload = Buffer.from("FLXTEX01-cooked-payload");
  let etag = '"one"';
  const host = await server((request, response) => {
    if (request.url === "/.falx/cache/web/test.fcook") {
      response.writeHead(200, { "Content-Type": "application/octet-stream", "Content-Length": fcookPayload.length, ETag: etag });
      response.end(fcookPayload);
      return;
    }
    if (request.method === "PUT") {
      response.writeHead(request.headers["if-match"] === etag ? 204 : 412); response.end(); return;
    }
    response.setHeader("ETag", etag);
    const [start, end] = (request.headers.range?.match(/\d+/g) || [0, payload.length - 1]).map(Number);
    if (request.method === "HEAD") { response.setHeader("Content-Length", payload.length); response.end(); return; }
    if (request.url === "/ignore") { response.setHeader("Content-Length", payload.length); response.end(payload); return; }
    response.writeHead(206, {
      "Content-Range": request.url === "/bad" ? "bytes 2-8/10000" : `bytes ${start}-${end}/${payload.length}`,
      "Content-Length": end - start + 1,
    });
    response.end(payload.subarray(start, request.url === "/truncated" ? end - 1 : end + 1));
  });
  try {
    const fs = new HttpFileSystem(host.url);
    assert.equal(typeof fs.readManifest, "undefined", "HttpFileSystem must not expose legacy readManifest()");
    assert.deepEqual(await fs.readAll(".falx/cache/web/test.fcook"), new Uint8Array(fcookPayload));
    await fs.metadata("range");
    assert.deepEqual(await fs.readRange("range", 230, 55), new Uint8Array(payload.subarray(230, 285)));
    assert.deepEqual(await fs.readRange("ignore", 500, 31), new Uint8Array(payload.subarray(500, 531)));
    await assert.rejects(fs.readRange("bad", 0, 10), /Content-Range/);
    await assert.rejects(fs.readRange("truncated", 0, 10));
    await assert.rejects(fs.write("range", payload, etag), /只读/);
    etag = '"two"';
    await assert.rejects(fs.readRange("range", 0, 20), /版本/);
    const writer = new HttpFileSystem(host.url, { writable: true });
    await assert.rejects(writer.write("range", payload, '"old"'), /冲突/);
    await writer.write("range", payload, etag);
    await assert.rejects(fs.readRange("../outside", 0, 10), /路径/);
  } finally { await host.close(); }
});

test("editor Wasm bindings support zero-raw-image bootstrap, async cooked streaming, and .meta default/override serialization", async () => {
  const exports = await import(pathToFileURL(resolve("dist/editor/editor-runtime.js")));
  const wasm = await exports.default({ module_or_path: await readFile("dist/editor/editor-runtime_bg.wasm") });
  const input = data => {
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
    const pointer = exports.engine_input(bytes.length);
    new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
  };
  const output = () => new Uint8Array(wasm.memory.buffer, exports.engine_output_ptr(), exports.engine_output_len()).slice();
  const textOut = () => new TextDecoder().decode(output());
  const state = () => { exports.editor_state(); return JSON.parse(textOut()); };
  const error = () => new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, exports.engine_error_ptr(), exports.engine_error_len()));
  // Run the real ECS frame and editor reader without a GPU. Leave remote reads
  // outstanding so the test can distinguish first demand from repeated polling.
  input(await readFile("dist/editor/shaders.fshader"));
  assert.equal(exports.editor_load_shaders(), 0, error());
  const stream = new exports.WebEditorStream();
  const pump = () => {
    const reads = [];
    for (let i = 0; i < 4; i++) {
      assert.equal(exports.engine_tick(640, 480), 0, error());
      const dispatch = stream.pump_play_scene();
      if (dispatch) {
        const { reads: batch, progress } = JSON.parse(dispatch);
        assert.ok(!progress.warning, progress.warning);
        reads.push(...batch.map(([, [uid]]) => uid));
      }
    }
    return reads;
  };
  const streaming = () => {
    assert.equal(exports.editor_streaming_snapshot(), 0, error());
    return JSON.parse(textOut());
  };
  const open = (project) => {
    input(JSON.stringify(project));
    assert.equal(exports.editor_open_bootstrap(), 0, error());
    assert.deepEqual(JSON.parse(textOut()), [], "mounting the source file cannot enqueue its dependencies");
    assert.deepEqual(JSON.parse(stream.sync(true, [])).reads, []);
  };

  // Legacy raw-texture / manifest / ZIP Wasm entrypoints must be completely absent.
  for (const removed of [
    "editor_new",
    "editor_open_zip",
    "editor_manifest_json",
    "editor_texture_source",
    "editor_cook_web_texture",
  ]) {
    assert.equal(exports[removed], undefined, `legacy Wasm export ${removed} must be removed`);
  }

  const sceneUid = "11111111-1111-4111-8111-111111111111";
  const matUid = "22222222-2222-4222-8222-222222222222";
  const texUid = "33333333-3333-4333-8333-333333333333";
  const cubeUid = "d7b6e9ed-5167-5e12-8de7-6ee235e18c49";
  const litUid = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568";

  // Lightweight bootstrap payload: zero raw PNG/GLB bytes in memory.
  const bootstrap = {
    registry: {
      records: {
        [sceneUid]: {
          uid: sceneUid,
          package_path: "/assets/scenes/main",
          kind: "Scene",
          source_file: "assets/scenes/main.scene.toml",
          meta_file: null,
          sub_name: null,
          sub_index: null,
          source_hash: "aaaaaaaaaaaaaaaa",
          is_builtin: false,
        },
        [matUid]: {
          uid: matUid,
          package_path: "/assets/materials/brick",
          kind: "Material",
          source_file: "assets/materials/brick.material.toml",
          meta_file: null,
          sub_name: null,
          sub_index: null,
          source_hash: "bbbbbbbbbbbbbbbb",
          is_builtin: false,
        },
        [texUid]: {
          uid: texUid,
          package_path: "/assets/textures/albedo",
          kind: "Texture",
          source_file: "assets/textures/albedo.png",
          meta_file: "assets/textures/albedo.png.meta",
          sub_name: null,
          sub_index: null,
          source_hash: "cccccccccccccccc",
          is_builtin: false,
        },
      },
      path_to_uid: {
        "/assets/scenes/main": sceneUid,
        "/assets/materials/brick": matUid,
        "/assets/textures/albedo": texUid,
      },
    },
    files: {
      "project.toml": `name = "Bootstrap 中文"\nengine_version = "0.2"\nentry_scene = "${sceneUid}"\n`,
      "settings/render.toml": "shadow_map_size = 1024\nmax_lights = 16\ndefault_exposure = 1.0\n",
      "assets/textures/albedo.png.meta": `uid = "${texUid}"\nimporter_version = 1\nkind = "texture"\n\n[texture]\ncolor_space = "srgb"\ngenerate_mips = true\nmax_size = 2048\n`,
      "assets/materials/brick.material.toml": `schema_version = 2\nuid = "${matUid}"\nshader = "${litUid}"\n\n[params.base_color]\ntype = "vec4"\nvalue = [1.0, 1.0, 1.0, 1.0]\n\n[params.metallic]\ntype = "f32"\nvalue = 0.1\n\n[params.roughness]\ntype = "f32"\nvalue = 0.5\n\n[textures]\nbase_color_map = "${texUid}"\n\n[keywords]\nUSE_BASE_COLOR_MAP = true\n`,
      "assets/scenes/main.scene.toml": `format = "falx.ecs"
version = 1
kind = "scene"
uid = "${sceneUid}"
name = "Main"
next_id = 2
[[entities]]
id = 1
[entities.components]
"falx.name" = { version = 1, value = "Cube" }
"falx.hierarchy" = { version = 1, order = 0 }
"falx.transform" = { version = 1, translation = [0.0, 0.5, 0.0] }
"falx.mesh_renderer" = { version = 1, mesh = "${cubeUid}", materials = ["${matUid}"] }
`,
    },
  };

  open(bootstrap);
  assert.deepEqual(pump(), [texUid], "the visible Cube's resolved material requests its texture once");
  assert.equal(state().dirty, false);
  assert.equal(state().name, "Bootstrap 中文");

  // Add entity, undo, redo, transform validation
  const initialCount = state().scene.entities.length;
  assert.equal(exports.editor_add_entity("cube", 0, ""), 0);
  assert.equal(state().scene.entities.length, initialCount + 1);
  assert.equal(exports.editor_undo(), 0);
  assert.equal(state().dirty, false);
  assert.equal(exports.editor_redo(), 0);
  const addedId = state().scene.entities.at(-1).id;
  assert.equal(exports.editor_transform(addedId, 2, 0.5, 0, 0, 0, 0, 1, 1, 1), 0);
  assert.equal(state().scene.entities.find(e => e.id === addedId).position[0], 2);
  const before = state();
  assert.equal(exports.editor_transform(addedId, 0, 0, 0, 0, 0, 0, 0, 1, 1), -1);
  assert.deepEqual(state(), before);

  // Creating a native material preserves external registry entries without rescanning raw binaries.
  assert.equal(exports.editor_create_material("assets/materials", "extra"), 0);
  const extraMatUid = textOut();
  assert.ok(state().assets.some(a => a.uid === texUid), "external texture record must stay intact");
  assert.ok(state().assets.some(a => a.uid === extraMatUid));

  // Prepare texture .meta write: explicit override vs empty platforms (reset to default)
  input(JSON.stringify({
    texture_type: "color",
    color_space: "srgb",
    generate_mips: true,
    max_size: 2048,
    platforms: { web: { format: "rgba8_unorm_srgb" } },
  }));
  assert.equal(exports.editor_prepare_texture_meta_write(texUid), 0);
  const overrideWrite = JSON.parse(textOut());
  assert.equal(overrideWrite.path, "assets/textures/albedo.png.meta");
  assert.match(overrideWrite.content, /rgba8_unorm_srgb/);

  input(JSON.stringify({
    texture_type: "color",
    platforms: {},
  }));
  assert.equal(exports.editor_prepare_texture_meta_write(texUid), 0);
  const defaultWrite = JSON.parse(textOut());
  assert.doesNotMatch(defaultWrite.content, /\[texture\.platforms/);

  // A scene referenced by a script remains selectable, but its mesh belongs to that scene.
  const next = "44444444-4444-4444-8444-444444444444";
  const mesh = "55555555-5555-4555-8555-555555555555";
  const script = "66666666-6666-4666-8666-666666666666";
  for (const [uid, kind, path, ext] of [
    [next, "Scene", "assets/scenes/next", ".scene.toml"],
    [mesh, "Mesh", "assets/models/next", ".glb"],
    [script, "Behavior", "gameplay/gate", ".rs"],
  ]) {
    bootstrap.registry.records[uid] = {
      ...bootstrap.registry.records[sceneUid], uid, kind, package_path: "/" + path, source_file: path + ext,
    };
    bootstrap.registry.path_to_uid["/" + path] = uid;
  }
  const scenePath = "assets/scenes/main.scene.toml";
  bootstrap.registry.records[script].meta_file = "gameplay/gate.rs.meta";
  bootstrap.files["gameplay/gate.rs.meta"] = `uid = "${script}"\nimporter_version = 2\nkind = "behavior"\n`;
  bootstrap.files["gameplay/gate.rs"] = "// @property target asset\n";
  bootstrap.files["assets/scenes/next.scene.toml"] = bootstrap.files[scenePath]
    .replace(sceneUid, next).replace(cubeUid, mesh).replace("Main", "Next");
  bootstrap.files[scenePath] += `"falx.behaviors" = { bindings = [{ key = 1, behavior = "${script}", overrides = { target = { asset = "${next}" } } }] }\n`;
  open(bootstrap);
  assert.deepEqual(pump(), [texUid], "a gameplay link does not open its destination");
  assert.equal(exports.editor_switch_scene(next), 0, error());
  exports.editor_pending_scene_deps();
  assert.deepEqual(JSON.parse(textOut()), []);
  assert.ok(pump().includes(mesh), "the destination viewport requests its mesh");

  bootstrap.files[scenePath] = bootstrap.files[scenePath].replace("next_id = 2", "next_id = 3") + `
[[entities]]
id = 2
[entities.components]
"falx.name" = { value = "Far Level" }
"falx.hierarchy" = { order = 1 }
"falx.transform" = { translation = [400.0, 0.0, 0.0] }
"falx.level" = { scene = "${next}" }
"falx.lod" = { lod_range = 50.0 }
`;
  open(bootstrap);
  assert.equal(state().scene.entities.length, 2);
  assert.deepEqual(pump(), [texUid], "a distant Level placement must not request the child mesh");
  const distant = streaming();
  assert.equal(distant.levels[0].requested, false);
  assert.deepEqual(distant.mounted_entities, []);
  assert.equal(exports.editor_focus_entity(2, 4 / 3), 0, error());
  assert.deepEqual(pump(), [mesh], "camera proximity mounts the local child and requests its mesh");
  const entered = streaming();
  assert.equal(entered.levels[0].active, true);
  assert.equal(entered.levels[0].pins, 0);
  assert.equal(entered.mounted_entities[0].path, "2/1");
  assert.equal(exports.editor_navigate(0, 1, 5, 0, 0, 0, true), 0, error());
  pump();
  assert.deepEqual(streaming().mounted_entities, [], "leaving the range releases only the child instance");
  stream.free();
});

test("zstd-decoder Wasm decodes FLXZ0001 and raw RFC 8878 frames and passes uncompressed payloads through", async () => {
  const mod = await import(pathToFileURL(resolve("dist/editor/zstd-decoder.js")));
  await mod.default({ module_or_path: await readFile("dist/editor/zstd-decoder_bg.wasm") });
  const raw = new TextEncoder().encode("FLXTEX01-uncompressed");
  assert.deepEqual(mod.decode_zstd(raw), raw);
  const zstdFrame = new Uint8Array([
    0x28, 0xb5, 0x2f, 0xfd,
    0x20,
    11,
    (11 << 3) | 1, 0x00, 0x00,
    ...new TextEncoder().encode("hello world"),
  ]);
  assert.equal(new TextDecoder().decode(mod.decode_zstd(zstdFrame)), "hello world");
  const envelope = new Uint8Array(16 + zstdFrame.length);
  envelope.set(new TextEncoder().encode("FLXZ0001"), 0);
  new DataView(envelope.buffer).setBigUint64(8, 11n, true);
  envelope.set(zstdFrame, 16);
  assert.equal(new TextDecoder().decode(mod.decode_zstd(envelope)), "hello world");
});

test("ThumbnailPipeline cancels hidden work, shares visible reads and discards stale results", async () => {
  const { ThumbnailPipeline } = await import("../editor/ui/src/core/thumbnailPipeline.ts");
  const original = globalThis.fetch;
  const pipeline = new ThumbnailPipeline();
  const reads = [];
  const asset = uid => ({ uid, kind: "Texture" });
  const resolve = (uid, signal) => pipeline.resolve(asset(uid), { mode: "native" }, signal);
  globalThis.fetch = (path, { signal }) => new Promise(done => {
    // A server may finish a read even after the client has cancelled it.
    reads.push({ path, signal, finish: () => done(new Response("png")) });
  });
  try {
    const first = new AbortController(), shared = new AbortController(), hidden = new AbortController();
    const started = [resolve("a", first.signal), resolve("a", shared.signal), resolve("b"), resolve("c"), resolve("d")];
    const queued = resolve("hidden", hidden.signal);
    const visible = resolve("visible");
    assert.equal(reads.length, 4);
    first.abort();
    hidden.abort();
    assert.equal(reads[0].signal.aborted, false);
    reads[0].finish();
    await started[1];
    assert.match(reads[4].path, /visible\.png/);
    assert.equal(pipeline.getStats().loaded, 1);
    pipeline.resetForProject();
    assert.ok(reads.slice(1).every(r => r.signal.aborted));
    for (const r of reads.slice(1)) r.finish();
    await Promise.allSettled([...started, queued, visible]);
    assert.equal(reads.length, 5);
    assert.equal(pipeline.getStats().loaded, 0);
    assert.equal(pipeline.getCachedSync(asset("visible")), undefined);
  } finally {
    globalThis.fetch = original;
    pipeline.resetForProject();
  }
});

test("ThumbnailPipeline fetches backend PNG thumbnails in native and wasm modes but falls back to SVG in mock mode", async () => {
  const { ThumbnailPipeline } = await import("../editor/ui/src/core/thumbnailPipeline.ts");
  const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x00]);
  const requests = [];
  const host = await server((req, res) => {
    requests.push(req.url);
    if (req.url?.startsWith("/.falx/thumbnails/")) {
      res.writeHead(200, { "Content-Type": "image/png", "Content-Length": pngBytes.length });
      res.end(pngBytes);
      return;
    }
    res.writeHead(404);
    res.end("not found");
  });
  const originalFetch = globalThis.fetch;
  globalThis.fetch = (input, init) => {
    const url = typeof input === "string" && input.startsWith("/") ? new URL(input, host.url).href : input;
    return originalFetch(url, init);
  };
  const pipeline = new ThumbnailPipeline();
  try {
    const makeAsset = (uid, kind, builtin = false) => ({
      uid,
      kind,
      packagePath: `/assets/${uid}`,
      sourceFile: `assets/${uid}`,
      contentHash: "abc123",
      builtin,
    });

    const nativeMesh = await pipeline.resolve(makeAsset("11111111-1111-4111-8111-111111111111", "Mesh"), { mode: "native" });
    assert.equal(nativeMesh.source, "cache");
    assert.equal(nativeMesh.cachePath, ".falx/thumbnails/11111111-1111-4111-8111-111111111111.png");
    assert.match(nativeMesh.url, /^blob:/);

    const nativeTex = await pipeline.resolve(makeAsset("22222222-2222-4222-8222-222222222222", "Texture"), { mode: "native" });
    assert.equal(nativeTex.source, "cache");

    const wasmMat = await pipeline.resolve(makeAsset("33333333-3333-4333-8333-333333333333", "Material"), { mode: "wasm" });
    assert.equal(wasmMat.source, "cache");
    assert.equal(pipeline.getStats().loaded, 3);
    assert.deepEqual(requests, [
      "/.falx/thumbnails/11111111-1111-4111-8111-111111111111.png?v=abc123",
      "/.falx/thumbnails/22222222-2222-4222-8222-222222222222.png?v=abc123",
      "/.falx/thumbnails/33333333-3333-4333-8333-333333333333.png?v=abc123",
    ]);

    const mockTex = await pipeline.resolve(makeAsset("44444444-4444-4444-8444-444444444444", "Texture"), { mode: "mock" });
    assert.equal(mockTex.source, "vector");
    assert.match(mockTex.url, /^data:image\/svg\+xml/);

    const builtinMesh = await pipeline.resolve(makeAsset("55555555-5555-4555-8555-555555555555", "Mesh", true), { mode: "native" });
    assert.equal(builtinMesh.source, "vector");
    assert.equal(requests.length, 3);
  } finally {
    pipeline.resetForProject();
    globalThis.fetch = originalFetch;
    await host.close();
  }
});
