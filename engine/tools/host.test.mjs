import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile, writeFile, mkdir } from "node:fs/promises";
import { once } from "node:events";
import { HttpFileSystem } from "../launchers/web/host/file-system.js";
import { viewportSize } from "../launchers/web/host/engine.js";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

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
test("HTTP ranges, manifest, bounded fallback, versions, read-only and conditional write errors", async () => {
  const payload = Buffer.from(Array.from({ length: 10000 }, (_, i) => i % 251));
  const manifest = Buffer.from(JSON.stringify({ version: 1, files: { "project.toml": { size: 10, sha256: "abc" } } }));
  let etag = '"one"';
  const host = await server((request, response) => {
    if (request.url === "/.falx/manifest.json") {
      response.writeHead(200, { "Content-Type": "application/json", "Content-Length": manifest.length, ETag: etag });
      response.end(manifest);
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
    const parsed = await fs.readManifest();
    assert.ok(parsed.files["project.toml"]);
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

test("editor Wasm bindings preserve directory project, UID move stability, asset editors, and ZIP roundtrip", async () => {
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

  input("Roundtrip 中文");
  assert.equal(exports.editor_new(), 0);
  const initialCount = state().scene.entities.length;
  assert.ok(initialCount >= 3);
  exports.editor_ack_save();
  assert.equal(state().dirty, false);

  // Add entity, undo, redo, transform validation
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

  // Import external PNG, create material referencing UID, move PNG, confirm UID link stays intact
  const tilesPng = await readFile("examples/pbr/assets/textures/tiles.png");
  input(tilesPng);
  assert.equal(exports.editor_import_asset("assets/textures", "tiles.png"), 0);
  const texUid = textOut();
  assert.equal(exports.editor_create_material("assets/materials", "brick"), 0);
  const matUid = textOut();
  input(JSON.stringify({
    uid: matUid,
    baseColor: [1, 1, 1, 1],
    emissiveFactor: [0, 0, 0],
    metallic: 0.1,
    roughness: 0.5,
    normalScale: 1.0,
    occlusionStrength: 1.0,
    alphaMode: "Opaque",
    alphaCutoff: 0.5,
    doubleSided: false,
    baseColorTexture: texUid,
    normalTexture: null,
    metallicRoughnessTexture: null,
    occlusionTexture: null,
    emissiveTexture: null,
  }));
  assert.equal(exports.editor_update_material(matUid), 0);
  assert.equal(exports.editor_move_asset(texUid, "assets/moved/brick_tiles.png"), 0);
  const movedAsset = state().assets.find(a => a.uid === texUid);
  assert.equal(movedAsset.packagePath, "/assets/moved/brick_tiles");

  // Inspect texture for PC & Android compressed formats
  assert.equal(exports.editor_inspect_texture(texUid, "pc", 0), 0);
  const pcInsp = JSON.parse(textOut());
  assert.match(pcInsp.cooked_format, /bc7/i);

  // ZIP roundtrip + manifest generation
  assert.equal(exports.editor_manifest_json(), 0);
  const manifest = JSON.parse(textOut());
  assert.ok(manifest.files["project.toml"]);
  assert.equal(exports.editor_zip_bytes(), 0);
  const zipBytes = output();
  assert.equal(zipBytes[0], 0x50);
  assert.equal(zipBytes[1], 0x4b);

  input(zipBytes);
  assert.equal(exports.editor_open_zip(), 0);
  assert.equal(state().dirty, false);
  assert.equal(state().scene.entities.length, initialCount + 1);
  assert.equal(state().assets.find(a => a.uid === texUid).packagePath, "/assets/moved/brick_tiles");

  const root = "build/verification";
  await mkdir(root, { recursive: true });
  await writeFile(root + "/project.zip", zipBytes);
});
