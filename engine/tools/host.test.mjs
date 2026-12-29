import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { cp, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { once } from "node:events";
import { HttpFileSystem } from "../launchers/web/host/file-system.js";
import { bindGameplayInput, prepareRenderPipeline, viewportSize } from "../launchers/web/host/engine.js";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { validateWebCompression } from "./zip-test-utils.mjs";
import { startTestEditor } from "./test-cli.mjs";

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
  const mouse = (type, button, buttons) => canvas.dispatchEvent(Object.assign(new Event(type), {
    pointerType: "mouse", button, buttons, clientX: 40, clientY: 42,
  }));
  mouse("pointerdown", 2, 2);
  mouse("pointermove", 0, 3);
  mouse("pointermove", -1, 3);
  mouse("pointermove", 0, 2);
  mouse("pointerup", 2, 0);
  globalThis.document.pointerLockElement = null;
  mouse("pointerdown", 0, 1);
  mouse("pointermove", 1, 5);
  mouse("pointermove", 0, 4);
  mouse("pointerup", 1, 0);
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
    { type: "pointer_down", button: "right", x: 40, y: 42 },
    { type: "pointer_down", button: "left", x: 40, y: 42 },
    { type: "pointer_up", button: "left", x: 40, y: 42 },
    { type: "pointer_up", button: "right", x: 40, y: 42 },
    { type: "pointer_down", button: "left", x: 40, y: 42 },
    { type: "pointer_down", button: "middle", x: 40, y: 42 },
    { type: "pointer_move", x: 40, y: 42 },
    { type: "pointer_up", button: "left", x: 40, y: 42 },
    { type: "pointer_move", x: 40, y: 42 },
    { type: "pointer_up", button: "middle", x: 40, y: 42 },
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

test("editor Wasm mounts Maps on demand, streams cooked assets and serializes texture metadata", async t => {
  const exports = await import(pathToFileURL(resolve("dist/editor/editor-runtime.js")));
  const wasm = await exports.default({ module_or_path: await readFile("dist/editor/editor-runtime_bg.wasm") });
  const zstd = await import(pathToFileURL(resolve("dist/editor/zstd-decoder.js")));
  await zstd.default({ module_or_path: await readFile("dist/editor/zstd-decoder_bg.wasm") });
  const input = data => {
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
    const pointer = exports.engine_input(bytes.length);
    new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
  };
  const output = () => new Uint8Array(wasm.memory.buffer, exports.engine_output_ptr(), exports.engine_output_len()).slice();
  const result = () => JSON.parse(new TextDecoder().decode(output()));
  const error = () => new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, exports.engine_error_ptr(), exports.engine_error_len()));
  const call = (fn, ...args) => assert.equal(exports[fn](...args), 0, fn + ": " + error());
  const command = (op, data = {}) => {
    input(JSON.stringify({ op, ...data }));
    call("editor_map_command");
    return result();
  };
  const hierarchy = () => command("hierarchy", { subscribe: true, since: null });
  const selected = id => {
    const { rows, cursor } = hierarchy();
    const row = rows.find(r => r.path?.length === 1 && r.path[0] === id);
    assert.ok(row, "missing entity " + id);
    return command("selected", { cursor, entity: row.entity });
  };
  for (const removed of ["editor_new", "editor_open_zip", "editor_manifest_json", "editor_texture_source",
    "editor_cook_web_texture", "editor_open_bootstrap", "editor_switch_scene"]) {
    assert.equal(exports[removed], undefined, "unexpected legacy Wasm export " + removed);
  }

  // Keep the source files on the project service. The Wasm client receives
  // settings, a Map entry, then the individual Cells it actually requests.
  const sceneUid = "11111111-1111-4111-8111-111111111111";
  const matUid = "22222222-2222-4222-8222-222222222222";
  const texUid = "923034cc-b7ae-5d89-856b-d0e809f878ee";
  const cubeUid = "d7b6e9ed-5167-5e12-8de7-6ee235e18c49";
  const next = "44444444-4444-4444-8444-444444444444";
  const mesh = "43283304-2681-5fde-a99b-582ff2877446";
  const script = "66666666-6666-4666-8666-666666666666";
  const verification = resolve("build/verification");
  await mkdir(verification, { recursive: true });
  const project = await mkdtemp(resolve(verification, "host-map-"));
  let server;
  t.after(async () => {
    if (server?.process.exitCode === null) {
      const exited = once(server.process, "exit");
      server.process.kill();
      await exited;
    }
    await rm(project, { recursive: true, force: true, maxRetries: 5 });
  });
  await cp("examples/small-scene/assets", resolve(project, "assets"), { recursive: true });
  await mkdir(resolve(project, "gameplay"));
  const write = (path, text) => writeFile(resolve(project, path), text);
  await write("project.toml", `name = "Bootstrap 中文"
engine_version = "0.2"
entry_scene = "${sceneUid}"
`);
  await write("gameplay/gate.rs.meta", `uid = "${script}"\nimporter_version = 2\nkind = "behavior"\n`);
  await write("gameplay/gate.rs", "// @property target asset\n");
  await write("assets/materials/brick.material.toml", `schema_version = 2
uid = "${matUid}"
shader = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568"

[keywords]
USE_BASE_COLOR_MAP = true

[textures]
base_color_map = "${texUid}"
`);
  const scene = (id, name, count) => `format = "falx.ecs"
version = 2
kind = "scene"
uid = "${id}"
name = "${name}"
next_id = ${count + 1}

[[entities]]
id = 1
[entities.components]
"falx.name" = { value = "${name}" }
"falx.hierarchy" = {}
"falx.transform" = { translation = [0.0, 0.5, 0.0] }
`;
  await write("assets/scenes/next.scene.toml", scene(next, "Next", 1) +
    `"falx.mesh_renderer" = { mesh = "${mesh}" }\n`);
  await write("assets/scenes/main.scene.toml", scene(sceneUid, "Cube", 2) + `"falx.mesh_renderer" = { mesh = "${cubeUid}", material_overrides = [{ slot = "main", material = "${matUid}" }] }
"falx.behaviors" = { bindings = [{ key = 1, behavior = "${script}", overrides = { target = { asset = "${next}" } } }] }

[[entities]]
id = 2
[entities.components]
"falx.name" = { value = "Far Level" }
"falx.hierarchy" = { order = 1 }
"falx.transform" = { translation = [400.0, 0.0, 0.0] }
"falx.level" = { scene = "${next}" }
"falx.lod" = { lod_range = 50.0 }
`);
  server = await startTestEditor(project, false);
  const request = async (path, method = "GET", body) => {
    const response = await fetch(server.base + path, {
      method, headers: method === "GET" ? {} : { Origin: server.base, "Content-Type": "application/json" },
      body: method === "GET" ? undefined : JSON.stringify(body),
    });
    if (!response.ok) assert.fail(path + " " + response.status + " " + await response.text());
    return response;
  };
  const info = await (await request("/api/project/bootstrap")).json();
  assert.equal(info.editor_startup_scene, sceneUid);
  const settings = await (await request("/api/project/document?root=1&revision=" + info.revision)).json();
  assert.equal(settings.revision, info.revision);
  assert.ok(!Object.keys(settings.files).some(path => /\.(?:scene\.toml|mesh\.toml|glb|png)$/.test(path)));
  const readDocument = async uid => {
    const { registry, files, behavior_schemas } = await (await request("/api/project/document?uid=" + uid)).json();
    input(JSON.stringify({ partial: true, query_only: true, registry, files, behavior_schemas }));
    call("editor_sync_backend");
  };
  input(await readFile("dist/editor/shaders.fshader"));
  call("editor_load_shaders");
  const stream = new exports.WebEditorStream();
  t.after(() => stream.free());
  const maps = [];
  const drain = async () => {
    for (let ticket; (ticket = command("next")); ) {
      if (ticket.method === "POST") maps.push(ticket.body.map);
      const response = await request(ticket.path, ticket.method, ticket.body);
      input(new Uint8Array(await response.arrayBuffer()));
      call("editor_map_reply", ticket.ticket, 200);
    }
  };
  const open = async (map, initial) => {
    input(JSON.stringify({
      project_id: info.project_id, revision: info.revision, editor_startup_scene: map,
      read_only: info.read_only, settings: initial ? settings : undefined,
    }));
    call("editor_map_open");
    await drain();
    assert.equal(command("status").map, map);
    call("editor_pending_scene_deps");
    assert.deepEqual(result(), []);
    assert.deepEqual(JSON.parse(stream.sync(initial, [])).reads, []);
  };
  // Resolve the real cooked material, leaving the texture and geometry in
  // flight so duplicate requests are observable without a GPU.
  const reads = [];
  const dispatch = async batch => {
    const { reads: pending, progress } = JSON.parse(batch);
    assert.ok(!progress.warning, progress.warning);
    for (const [ticket, [uid, platform]] of pending) {
      reads.push(uid);
      if (uid !== matUid) continue;
      const response = await request(`/.falx/cache/${platform}/${uid}.fcook`);
      input(zstd.decode_zstd(new Uint8Array(await response.arrayBuffer())));
      await dispatch(stream.finish(ticket));
    }
  };
  const pump = async () => {
    for (let i = 0; i < 6; i++) {
      call("engine_tick", 640, 480);
      const batch = stream.pump_play_scene();
      if (batch) await dispatch(batch);
      await drain();
    }
  };

  await open(sceneUid, true);
  assert.equal(command("status").dirty, false);
  exports.editor_state();
  assert.equal(result().name, "Bootstrap 中文");
  await pump();
  assert.deepEqual(maps, [sceneUid], "neither a script link nor a distant placement opens its target");
  assert.equal(reads.filter(uid => uid === texUid).length, 1, "the Cube requests its texture once");
  assert.ok(!reads.includes(mesh));
  assert.equal(hierarchy().rows.filter(row => row.path?.length === 1).length, 2);

  await readDocument(cubeUid);
  call("editor_add_entity", "cube", 0, "");
  const addedId = result();
  await pump();
  assert.ok(selected(addedId).mesh_renderer);
  call("editor_undo");
  await pump();
  assert.equal(command("status").dirty, false);
  call("editor_redo");
  await pump();
  call("editor_transform", addedId, 2, 0.5, 0, 0, 0, 0, 1, 1, 1);
  await pump();
  assert.equal(selected(addedId).transform.translation[0], 2);
  assert.equal(exports.editor_transform(addedId, 0, 0, 0, 0, 0, 0, 0, 1, 1), -1);
  assert.equal(selected(addedId).transform.translation[0], 2);
  call("editor_undo");
  await pump();
  call("editor_undo");
  await pump();
  assert.equal(command("status").dirty, false);

  await readDocument(texUid);
  input(JSON.stringify({
    texture_type: "color", color_space: "srgb", generate_mips: true, max_size: 2048,
    platforms: { web: { format: "rgba8_unorm_srgb" } },
  }));
  call("editor_prepare_texture_meta_write", texUid);
  const overrideWrite = result();
  assert.equal(overrideWrite.path, "assets/textures/stone_albedo.png.meta");
  assert.match(overrideWrite.content, /rgba8_unorm_srgb/);
  input(JSON.stringify({ texture_type: "color", platforms: {} }));
  call("editor_prepare_texture_meta_write", texUid);
  assert.doesNotMatch(result().content, /\[texture\.platforms/);

  call("editor_focus_entity", 2, 4 / 3);
  await pump();
  assert.deepEqual(maps, [sceneUid, next]);
  assert.ok(reads.includes(mesh), "camera proximity requests the child geometry");
  const hasChild = () => hierarchy().rows.some(row => row.path?.join("/") === "2/1");
  assert.ok(hasChild());
  call("editor_navigate", 0, 1, 5, 0, 0, 0, true);
  await pump();
  assert.ok(!hasChild(), "leaving the range releases only the child instance");
  await open(next, false);
  await pump();
  assert.equal(selected(1).row.name, "Next");

  // Creating an asset must preserve the metadata previously loaded on demand.
  call("editor_create_material", "assets/materials", "extra");
  const extraMatUid = new TextDecoder().decode(output());
  exports.editor_state();
  const { assets } = result();
  assert.ok(assets.some(a => a.uid === texUid), "external texture record must stay intact");
  assert.ok(assets.some(a => a.uid === extraMatUid));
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
