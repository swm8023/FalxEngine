import test from "node:test";
import assert from "node:assert/strict";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile, readdir, utimes } from "node:fs/promises";
import { basename, join } from "node:path";
import { precompressWeb } from "./precompress-web.mjs";
import { buildCli, start } from "./test-cli.mjs";
import { validateWebCompression } from "./zip-test-utils.mjs";

test("project bootstrap negotiates compression and keeps external edits and rescans fresh", async t => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/bootstrap-");
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
  const project = join(root, "project"), web = join(root, "web");
  await mkdir(web);
  await cp("examples/small-scene", project, { recursive: true, filter: p => basename(p) !== ".falx" });
  const server = await start(buildCli(), [
    "serve", "--directory", web, "--project", project, "--host", "127.0.0.1", "--port", "0", "--read-only",
  ]);
  try {
    const request = (accept, rescan = false) => fetch(server.base + "/api/project/" + (rescan ? "rescan" : "bootstrap"), {
      method: rescan ? "POST" : "GET", headers: { "Accept-Encoding": accept, Origin: server.base },
    });
    const plain = await (await request("identity")).text();
    const { files, registry } = JSON.parse(plain);
    assert.ok(files["project.toml"]);
    assert.ok(!files["assets/textures/stone_albedo.png"]);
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
    const added = JSON.parse(await check("br", "br"));
    assert.equal(added.files["cameras.json"], '{"test":1}');
    await writeFile(path, '{"test":2}');
    const edited = await check("gzip", "gzip");
    assert.equal(JSON.parse(edited).files["cameras.json"], '{"test":2}');
    assert.equal(await check("br", "br"), edited);
    assert.equal(await check("br", "br", true), edited);
    await rm(path);
    assert.equal(await check("br", "br"), plain);

    const source = "// editor source\n".repeat(128);
    await writeFile(join(project, "gameplay/preview.rs"), source);
    const headers = { "Accept-Encoding": "br, gzip" };
    const dynamic = await fetch(server.base + "/api/project/gameplay", { headers });
    assert.equal(dynamic.headers.get("content-encoding"), "br");
    assert.equal((await dynamic.json()).files["gameplay/preview.rs"], source);
    const uid = registry.path_to_uid["/assets/textures/stone_albedo"];
    assert.ok(uid);
    const binary = await fetch(server.base + "/.falx/cache/web/" + uid + ".fcook", { headers });
    assert.equal(binary.status, 200);
    assert.equal(binary.headers.get("content-encoding"), null);
    await binary.arrayBuffer();
  } finally {
    server.process.kill();
  }
});

test("Web compression reuses unchanged bytes, repairs corruption and skips packaged data", async t => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/compression-");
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
