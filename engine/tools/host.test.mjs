import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile, writeFile, mkdir } from "node:fs/promises";
import { once } from "node:events";
import { HttpFileSystem } from "../launchers/web/host/file-system.js";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

async function server(handler) {
  const server = createServer(handler);
  server.listen(0, "127.0.0.1"); await once(server, "listening");
  return { url: "http://127.0.0.1:" + server.address().port + "/", close: () => new Promise(resolve => server.close(resolve)) };
}
test("HTTP ranges, bounded fallback, versions, read-only and conditional write errors", async () => {
  const payload = Buffer.from(Array.from({ length: 10000 }, (_, i) => i % 251));
  let etag = '"one"';
  const host = await server((request, response) => {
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

test("editor Wasm bindings preserve the project format and edit history", async () => {
  const exports = await import(pathToFileURL(resolve("dist/editor/editor-runtime.js")));
  const wasm = await exports.default({ module_or_path: await readFile("dist/editor/editor-runtime_bg.wasm") });
  const input = data => {
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
    const pointer = exports.engine_input(bytes.length);
    new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
  };
  const output = () => new Uint8Array(wasm.memory.buffer, exports.engine_output_ptr(), exports.engine_output_len()).slice();
  const state = () => { exports.editor_state(); return JSON.parse(new TextDecoder().decode(output())); };
  input("Roundtrip 中文"); assert.equal(exports.editor_new(), 0);
  assert.equal(state().objects.length, 2);
  assert.equal(exports.editor_save_bytes(), 0);
  const source = output();
  input(source); assert.equal(exports.editor_ack_save(), 0); assert.equal(state().dirty, false);
  assert.equal(exports.editor_add(0), 0); assert.equal(state().objects.length, 3);
  exports.editor_undo(); assert.equal(state().dirty, false);
  exports.editor_redo(); assert.equal(state().objects.length, 3);
  assert.equal(exports.editor_transform(1, 2, 0.5, 0, 0, 0, 0, 1, 1, 1), 0);
  assert.equal(state().objects[0].position[0], 2);
  const before = state();
  assert.equal(exports.editor_transform(1, 0, 0, 0, 0, 0, 0, 0, 1, 1), -1);
  assert.deepEqual(state(), before);
  input(source); exports.editor_ack_save(); assert.equal(state().dirty, true);
  exports.editor_save_bytes(); const changedSource = output();
  input(source); assert.equal(exports.editor_open(), 0); assert.equal(state().objects.length, 2);
  input(changedSource); assert.equal(exports.editor_open(), 0); assert.equal(state().objects.length, 3);
  assert.equal(state().dirty, false);
  const root = "build/verification";
  await mkdir(root, { recursive: true });
  await writeFile(root + "/project.falx", changedSource);
});
