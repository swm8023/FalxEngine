import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile, readdir, utimes } from "node:fs/promises";
import { basename, join } from "node:path";
import { precompressWeb } from "./precompress-web.mjs";
import { buildCli, start } from "./test-cli.mjs";
import { validateWebCompression } from "./zip-test-utils.mjs";

const verification = "build/verification/ecs-v2-h-validation";

test("project bootstrap negotiates compression and keeps external edits and rescans fresh", async t => {
  await mkdir(verification, { recursive: true });
  const root = await mkdtemp(join(verification, "bootstrap-"));
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
  const project = join(root, "project"), web = join(root, "web");
  await mkdir(web);
  await cp("examples/small-scene", project, { recursive: true, filter: p => basename(p) !== ".falx" });
  const script = Buffer.from("export const ready = true;\n" + "// editor runtime\n".repeat(512));
  await writeFile(join(web, "engine.js"), script);
  await precompressWeb(web, join(root, "cache"));
  const server = await start(buildCli(), [
    "serve", "--directory", web, "--project", project, "--host", "127.0.0.1", "--port", "0", "--read-only",
  ]);
  try {
    for (const [coding, suffix] of [["br", ".br"], ["gzip", ".gz"], ["identity", ""]]) {
      const res = await fetch(server.base + "/engine.js", { headers: { "Accept-Encoding": coding } });
      const stored = await readFile(join(web, "engine.js" + suffix));
      assert.equal(res.status, 200);
      assert.equal(res.headers.get("cache-control"), "no-store");
      assert.match(res.headers.get("vary"), /Accept-Encoding/i);
      assert.equal(res.headers.get("content-encoding"), suffix ? coding : null);
      assert.equal(Number(res.headers.get("content-length")), stored.length);
      assert.deepEqual(Buffer.from(await res.arrayBuffer()), script);
      t.diagnostic("GET /engine.js " + coding + " no-store " + stored.length + " bytes");
    }
    const request = (accept, rescan = false) => fetch(server.base + "/api/project/" + (rescan ? "rescan" : "bootstrap"), {
      method: rescan ? "POST" : "GET", headers: { "Accept-Encoding": accept, Origin: server.base },
    });
    const plain = await (await request("identity")).text();
    const info = JSON.parse(plain);
    for (const key of ["files", "registry", "file_hashes"]) assert.ok(!(key in info));
    const openMap = async () => {
      const res = await fetch(server.base + "/api/project/map", {
        method: "POST", headers: { Origin: server.base, "Content-Type": "application/json" },
        body: JSON.stringify({ project_id: info.project_id, revision: info.revision,
          map: info.entry_scene, platform: "web", purpose: "play" }),
      });
      assert.equal(res.status, 200);
      assert.equal(res.headers.get("cache-control"), "no-store");
      return res.json();
    };
    const cold = await openMap();
    assert.equal(cold.hit, false);
    const warm = await openMap();
    assert.equal(warm.hit, true);
    assert.equal(cold.version, warm.version);
    const url = "/api/project/map/" + warm.version + "/" + warm.entry;
    const entry = await fetch(server.base + url, { headers: { "Accept-Encoding": "br, gzip" } });
    assert.equal(entry.status, 200);
    assert.equal(entry.headers.get("cache-control"), "no-store");
    assert.equal(entry.headers.get("content-encoding"), null);
    const wire = Buffer.from(await entry.arrayBuffer());
    assert.equal(entry.headers.get("etag"), '"' + createHash("sha256").update(wire).digest("hex") + '"');
    t.diagnostic("read-only GET " + url + " no-store bytes=" + wire.length);
    const rootDoc = async accept => {
      const res = await fetch(server.base + "/api/project/document?root=1", {
        headers: { "Accept-Encoding": accept },
      });
      assert.equal(res.status, 200);
      assert.equal(res.headers.get("cache-control"), "no-store");
      assert.equal(res.headers.get("content-encoding"), accept);
      return res.json();
    };
    const { files } = await rootDoc("br");
    assert.ok(files["project.toml"]);
    assert.ok(!files["assets/textures/stone_albedo.png"]);
    assert.ok(!Object.keys(files).some(p => /\.(?:rs|ui\.toml|scene\.toml|mesh\.toml)$/.test(p)));
    const check = async (accept, expected, rescan) => {
      const res = await request(accept, rescan);
      assert.equal(res.status, 200);
      assert.equal(res.headers.get("content-encoding"), expected);
      assert.match(res.headers.get("vary"), /Accept-Encoding/i);
      assert.equal(res.headers.get("cache-control"), "no-store");
      const decoded = await res.text();
      if (expected) assert.ok(Number(res.headers.get("content-length")) < Buffer.byteLength(decoded));
      return decoded;
    };
    assert.equal(await check("gzip, br", "br"), plain);
    assert.equal(await check("gzip;q=1, br;q=0.2", "gzip"), plain);
    assert.equal(await check("br;q=0, gzip;q=0", null), plain);
    assert.equal((await request("*;q=0")).status, 406);

    // A same-size external edit must invalidate both representations, even in read-only mode.
    const path = join(project, "cameras.json");
    await writeFile(path, '{"test":1}');
    const added = await rootDoc("br");
    assert.equal(added.files["cameras.json"], '{"test":1}');
    await writeFile(path, '{"test":2}');
    const edited = await rootDoc("gzip");
    assert.equal(edited.files["cameras.json"], '{"test":2}');
    assert.notEqual(edited.file_hashes["cameras.json"], added.file_hashes["cameras.json"]);
    assert.deepEqual(await rootDoc("br"), edited);
    assert.equal(JSON.parse(await check("br", "br", true)).project_id, info.project_id);
    await rm(path);
    assert.equal((await rootDoc("br")).files["cameras.json"], undefined);

    const source = "// editor source\n".repeat(128);
    await writeFile(join(project, "gameplay/preview.rs"), source);
    const headers = { "Accept-Encoding": "br, gzip" };
    const dynamic = await fetch(server.base + "/api/project/gameplay", { headers });
    const play = await dynamic.json();
    assert.ok(play.scenes && play.ui_layouts && !play.files);
    assert.equal(play.project_id, info.project_id);
    const catalog = await fetch(server.base + "/api/project/catalog?folder=/assets/textures", { headers });
    const { registry } = await catalog.json();
    assert.ok(Object.keys(registry.path_to_uid).every(path => path.startsWith("/assets/textures/")));
    const uid = registry.path_to_uid["/assets/textures/stone_albedo"];
    assert.ok(uid);
    const binary = await fetch(server.base + "/.falx/cache/web/" + uid + ".fcook", { headers });
    assert.equal(binary.status, 200);
    assert.equal(binary.headers.get("content-encoding"), null);
    assert.equal(binary.headers.get("cache-control"), "no-store");
    await binary.arrayBuffer();
  } finally {
    server.process.kill();
  }
});

test("Web compression reuses unchanged bytes, repairs corruption and skips packaged data", async t => {
  await mkdir(verification, { recursive: true });
  const root = await mkdtemp(join(verification, "compression-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const out = join(root, "web"), cache = join(root, "cache");
  await mkdir(join(out, "ui-assets"), { recursive: true });
  await mkdir(join(out, "snippets", "lib"), { recursive: true });
  const files = ["editor-runtime_bg.wasm", "engine.js", "shaders.fshader", "ui-assets/app-1234abcd.css", "snippets/lib/code.js"];
  for (const name of [...files, "data.fpak", "boot.json"]) {
    await writeFile(join(out, name), name.repeat(100));
  }
  async function check() {
    const entries = new Map();
    for (const file of files) {
      for (const key of [file, file + ".br", file + ".gz"]) entries.set(key, await readFile(join(out, key)));
    }
    validateWebCompression(entries);
  }
  assert.deepEqual(await precompressWeb(out, cache), { files: 5, hits: 0 });
  await check();
  assert.ok(!(await readdir(out)).some(name => /^(data\.fpak|boot\.json)\./.test(name)));
  await rm(join(out, "engine.js.br"));
  assert.deepEqual(await precompressWeb(out, cache), { files: 5, hits: 10 });
  await check();
  await writeFile(join(cache, "engine.js.gz"), Buffer.alloc(80));
  assert.deepEqual(await precompressWeb(out, cache), { files: 5, hits: 9 });
  await check();
  const wasm = join(out, files[0]);
  await writeFile(wasm, "x".repeat(files[0].length * 100));
  await utimes(wasm, 0, 0);
  assert.deepEqual(await precompressWeb(out, cache), { files: 5, hits: 8 });
  await check();
});

// Exercise the deployed HTTP protocol without going through the editor panels.
for (const [example, scene, id, translation, scale] of [
  ["small-scene", "main", 7, [0, 0.5, 0], [1, 1, 1]],
  ["world-streaming-demo", "world", 9, [18, 4, -18], [3, 3, 3]],
]) {
  test(example + " isolates Play, retries a lost save reply and reopens published files", async t => {
    await mkdir(verification, { recursive: true });
    const root = await mkdtemp(join(verification, "map-"));
    t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
    const project = join(root, "project"), web = join(root, "web");
    await mkdir(web);
    await cp(join("examples", example), project, { recursive: true, filter: p => basename(p) !== ".falx" });
    const source = join(project, "assets/scenes", scene + ".scene.toml");
    const launch = () => start(buildCli(), ["serve", "--directory", web, "--project", project, "--host", "127.0.0.1", "--port", "0"]);
    let server = await launch();
    try {
      const bootstrap = async () => (await fetch(server.base + "/api/project/bootstrap")).json();
      const initial = await bootstrap();
      const base = { project_id: initial.project_id, revision: initial.revision, map: initial.entry_scene, platform: "web", purpose: "edit" };
      const request = async (body, method = "POST", expected = 200) => {
        const wire = JSON.stringify(body);
        const res = await fetch(server.base + "/api/project/map", {
          method, body: wire, headers: { Origin: server.base, "Content-Type": "application/json" },
        });
        const text = await res.text();
        assert.equal(res.status, expected, text);
        assert.equal(res.headers.get("cache-control"), "no-store");
        if (expected === 200) return JSON.parse(text);
      };
      const object = async (receipt, uid) => {
        const url = server.base + "/api/project/map/" + receipt.version + "/" + uid;
        const res = await fetch(url, { headers: { "Accept-Encoding": "br, gzip" } });
        assert.equal(res.status, 200);
        assert.equal(res.headers.get("cache-control"), "no-store");
        assert.equal(res.headers.get("content-encoding"), null);
        const bytes = Buffer.from(await res.arrayBuffer());
        assert.ok(bytes.length > 16);
        const etag = res.headers.get("etag");
        assert.equal(etag, '"' + createHash("sha256").update(bytes).digest("hex") + '"');
        const cached = await fetch(url, { headers: { "If-None-Match": etag } });
        assert.equal(cached.status, 304);
        assert.equal(cached.headers.get("cache-control"), "no-store");
        assert.equal(cached.headers.get("etag"), etag);
        t.diagnostic("GET " + new URL(url).pathname + " 200/304 no-store bytes=" + bytes.length);
        return bytes;
      };
      const cold = await request(base);
      assert.equal(cold.hit, false);
      assert.ok(cold.encoded >= (example === "small-scene" ? 1 : 2));
      const original = await object(cold, cold.entry);
      const warm = await request(base);
      assert.deepEqual([warm.version, warm.hit, warm.encoded, warm.written], [cold.version, true, 0, []]);
      const pose = translation => ({ "falx.transform": { version: 1, translation, rotation: [0, 0, 0], scale } });
      const patches = [{ path: [id], change: 1, before: pose(translation), after: pose([6400, ...translation.slice(1)]) }];
      const previous = await readFile(source);
      // A real edit to the same component must still conflict.
      const stale = structuredClone(patches);
      stale[0].before["falx.transform"].translation[0] += 0.125;
      await request({ ...base, patches: stale }, "PUT", 409);
      assert.deepEqual(await readFile(source), previous);
      const play = await request({ ...base, purpose: "play", patches });
      assert.notEqual(play.version, cold.version);
      await object(play, play.entry);
      assert.deepEqual(await readFile(source), previous);
      assert.equal((await request(base)).version, cold.version);
      const save = () => request({ ...base, patches }, "PUT");
      const saved = await save();
      assert.ok(saved.published, saved.build_error);
      assert.deepEqual(await save(), saved);
      assert.notEqual(saved.revision, initial.revision);
      assert.match(await readFile(source, "utf8"), /6400/);
      const cell = saved.published.cells[id];
      assert.ok(cell);
      const bytes = await object(saved.published, cell);
      assert.deepEqual(await object(cold, cold.entry), original);
      await request(base, "POST", 409);
      server.process.kill();
      server = await launch();
      const reopened = await bootstrap();
      const next = await request({ ...base, revision: reopened.revision });
      assert.equal(next.entry_hash, saved.published.entry_hash);
      assert.deepEqual(await object(next, cell), bytes);
      const replay = await request({ ...base, revision: reopened.revision, purpose: "play" });
      await object(replay, replay.entry);
      await object(replay, cell);
      t.diagnostic(example + " encoded=" + cold.encoded + " entry=" + original.length + " savedCell=" + bytes.length + " reopenHit=" + next.hit);
    } finally {
      server.process.kill();
    }
  });
}

test("a local Pose edit rebuilds just its Cell across platforms and purposes", async t => {
  await mkdir(verification, { recursive: true });
  const root = await mkdtemp(join(verification, "map-reuse-"));
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
  const project = join(root, "project"), web = join(root, "web");
  await mkdir(web);
  await cp("examples/world-streaming-demo", project, { recursive: true, filter: p => basename(p) !== ".falx" });
  const snapshots = new Map();
  // Restart for each pass to exercise the on-disk cache, including Play's snapshot key.
  async function check(pass) {
    const server = await start(buildCli(), ["serve", "--directory", web, "--project", project, "--host", "127.0.0.1", "--port", "0"]);
    try {
      const api = server.base + "/api/project/";
      const { project_id, revision, entry_scene: map } = await (await fetch(api + "bootstrap")).json();
      for (const platform of ["web", "pc", "android"]) for (const purpose of ["edit", "play", "release"]) {
        const key = platform + "/" + purpose;
        const res = await fetch(api + "map", {
          method: "POST", headers: { Origin: server.base, "Content-Type": "application/json" },
          body: JSON.stringify({ project_id, revision, map, platform, purpose }),
        });
        assert.equal(res.status, 200, key);
        const { version, encoded, hit, entry, entry_hash } = await res.json();
        const index = JSON.parse(await readFile(join(project, ".falx/cache/maps-v8/versions", version + ".json")));
        assert.equal(index.hashes[entry], entry_hash);
        const cells = Object.keys(index.cells);
        assert.ok(cells.length > 1);
        const old = snapshots.get(key);
        assert.equal(hit, pass === "reopen", key);
        if (pass === "cold") {
          assert.equal(encoded, cells.length, key);
          snapshots.set(key, { version, index });
        } else if (pass === "reopen") {
          assert.equal(version, old.version, key);
          assert.equal(encoded, 0, key);
        } else {
          assert.notEqual(version, old.version, key);
          assert.notEqual(entry_hash, old.index.hashes[entry], key);
          assert.deepEqual(cells, Object.keys(old.index.cells), key);
          assert.equal(encoded, 1, key);
          const changes = cells.filter(id => index.hashes[id] !== old.index.hashes[id]);
          assert.equal(changes.length, 1, key);
          t.diagnostic(key + " cold=" + cells.length + " reopen=0 changed=" + changes[0]);
        }
      }
    } finally {
      server.process.kill();
    }
  }
  await check("cold");
  await check("reopen");
  const source = join(project, "assets/scenes/world.scene.toml");
  const text = await readFile(source, "utf8");
  const edited = text.replace("translation = [18.0, 4.0, -18.0]", "translation = [19.0, 4.0, -18.0]");
  assert.notEqual(edited, text);
  await writeFile(source, edited);
  await check("edited");
});

// A read-only server keeps its Map cache in memory, isolated from the local project's .falx.
const allExamples = process.env.FALX_LOCAL_EXAMPLES === "1";
test("local four-map project publishes independent Play versions on each target", {
  skip: !allExamples && process.env.FALX_CITY_STARFALL !== "1",
}, async t => {
  const project = join(allExamples
    ? process.env.FALX_LOCAL_EXAMPLES_DIR || "build/verification/ecs-cell-layout/local-examples"
    : "examples", "starfall-front");
  const web = join(verification, "web");
  await mkdir(web, { recursive: true });
  const server = await start(buildCli(), [
    "serve", "--directory", web, "--project", project, "--host", "127.0.0.1", "--port", "0", "--read-only",
  ]);
  try {
    const get = async path => (await fetch(server.base + "/api/project/" + path)).json();
    const info = await get("bootstrap");
    const index = await get("gameplay");
    assert.equal(info.read_only, true);
    assert.equal(info.revision, index.revision);
    assert.equal(info.entry_scene, info.editor_startup_scene);
    assert.ok(!info.files && !info.registry && !index.files);
    const ids = new Map(Object.entries(index.scenes).map(([path, uid]) => [basename(path).split(".")[0], uid]));
    assert.equal(ids.get("front"), info.entry_scene);
    const versions = new Map();
    for (const platform of ["web", "pc", "android"]) {
      for (const name of ["front", "daybreak", "cinder", "eclipse", "front"]) {
        const start = performance.now();
        const map = ids.get(name);
        assert.ok(map);
        const body = { project_id: info.project_id, revision: index.revision, map, platform, purpose: "play" };
        const reply = await fetch(server.base + "/api/project/map", {
          method: "POST", body: JSON.stringify(body), headers: { Origin: server.base, "Content-Type": "application/json" },
        });
        const key = platform + "/" + name;
        assert.equal(reply.status, 200, key);
        const receipt = await reply.json();
        assert.equal(receipt.hit, versions.has(key), key);
        if (versions.has(key)) {
          assert.equal(receipt.version, versions.get(key), key);
          assert.equal(receipt.encoded, 0, key);
        }
        versions.set(key, receipt.version);
        const entry = await fetch(server.base + "/api/project/map/" + receipt.version + "/" + receipt.entry);
        assert.equal(entry.status, 200);
        assert.equal(entry.headers.get("cache-control"), "no-store");
        const length = (await entry.arrayBuffer()).byteLength;
        assert.ok(length > 16);
        t.diagnostic([platform, name, "hit=" + receipt.hit, "cells=" + receipt.encoded, "bytes=" + length,
          "ms=" + (performance.now() - start).toFixed(2)].join(" "));
      }
    }
    assert.equal(new Set(versions.values()).size, 12);
    assert.equal((await get("bootstrap")).revision, index.revision);
  } finally {
    server.process.kill();
  }
});
