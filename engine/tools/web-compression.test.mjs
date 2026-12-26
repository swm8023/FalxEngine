import test from "node:test";
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile, readdir, utimes } from "node:fs/promises";
import { join } from "node:path";
import { precompressWeb } from "./precompress-web.mjs";
import { validateWebCompression } from "./zip-test-utils.mjs";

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
