// Smoke-test the checked-in source format through the actual web editor API.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, readFile, readdir } from "node:fs/promises";
import { resolve } from "node:path";
import { test } from "node:test";
import * as zlib from "node:zlib";
import { buildCli, start } from "./test-cli.mjs";

const projects = ["small-scene", "pbr", "gameplay-ui-demo", "shader-material-v2-demo", "world-streaming-demo"];
if (process.env.FALX_LOCAL_EXAMPLES === "1") projects.push("after-the-rain", "college-office", "starfall-front");
const sha = data => createHash("sha256").update(data).digest("hex");

for (const name of projects) test("Map and Cell sources in " + name, async t => {
  const dir = resolve("examples", name);
  const web = resolve("build/verification/map-examples");
  await mkdir(web, { recursive: true });
  const app = await start(buildCli(), ["serve", "--directory", web, "--project", dir,
    "--read-only", "--host", "127.0.0.1", "--port", "0"]);
  t.after(() => app.process.kill());
  const request = async (path, data) => {
    const response = await fetch(app.base + "/api/project/" + path, data && {
      method: "POST", headers: { "Content-Type": "application/json", Origin: app.base },
      body: JSON.stringify(data),
    });
    if (!response.ok) assert.fail(path + " " + response.status + " " + await response.text());
    return response;
  };
  const { project_id, revision } = await (await request("bootstrap")).json();
  const scenes = resolve(dir, "assets/scenes");
  const files = (await readdir(scenes, { recursive: true })).filter(p => p.endsWith(".scene.toml"));
  assert.ok(files.length);
  for (const file of files) {
    const source = await readFile(resolve(scenes, file), "utf8");
    assert.match(source, /^version\s*=\s*2\s*$/m);
    const map = source.match(/^uid\s*=\s*"([^"]+)"/m)?.[1];
    assert.ok(map);
    const versions = new Set();
    for (const purpose of ["edit", "play", "release"]) {
      const get = async () => (await request("map", { project_id, revision, map, platform: "web", purpose })).json();
      const receipt = await get();
      versions.add(receipt.version);
      assert.ok(Number.isInteger(receipt.next_order));
      const warm = await get();
      assert.equal(warm.hit, true);
      assert.equal(warm.version, receipt.version);
      assert.equal(warm.encoded, 0);
      const object = async (id, hash, magic) => {
        const response = await request("map/" + receipt.version + "/" + id);
        assert.equal(response.headers.get("cache-control"), "no-store");
        const body = Buffer.from(await response.arrayBuffer());
        const compressed = body.toString("ascii", 0, 8) === "FLXZ0001";
        const raw = compressed ? zlib.zstdDecompressSync(body.subarray(16)) : body;
        assert.equal(sha(raw), hash);
        assert.equal(raw.toString("ascii", 0, 8), magic);
        assert.equal(raw.readUInt32LE(8), 8, file + " " + purpose + " " + magic);
        assert.equal(raw.readUInt32LE(12), raw.length - 48);
        assert.equal(sha(raw.subarray(48)), raw.toString("hex", 16, 48));
        return raw;
      };
      const entry = await object(receipt.entry, receipt.entry_hash, "FLXWLD01");
      let pos = 48;
      for (let i = 0; i < 2; i++) pos += 4 + entry.readUInt32LE(pos);
      assert.equal(entry[pos++], ["edit", "play", "release"].indexOf(purpose));
      const uidAt = offset => entry.toString("hex", offset, offset + 16)
        .replace(/(.{8})(.{4})(.{4})(.{4})(.{12})/, "$1-$2-$3-$4-$5");
      const hierarchy = uidAt(pos);
      pos += 16;
      const count = entry.readUInt32LE(pos);
      pos += 4;
      const ids = new Set();
      for (let i = 0; i < count; i++, pos += 80) {
        const id = uidAt(pos);
        ids.add(id);
        await object(id, entry.toString("ascii", pos + 16, pos + 80), id === hierarchy ? "FLXTRE01" : "FLXCEL01");
      }
      assert.ok(ids.has(hierarchy) && ids.size === count && count >= 2);
      t.diagnostic(file + " " + purpose + " encoded=" + receipt.encoded);
    }
    assert.equal(versions.size, 3);
  }
});
