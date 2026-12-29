// Read the actual v8 objects through the editor API. The local projects must
// already be migrated copies. Never fall back to the author's working files.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, readFile, readdir } from "node:fs/promises";
import { resolve } from "node:path";
import { test } from "node:test";
import * as zlib from "node:zlib";
import { buildCli, start } from "./test-cli.mjs";

const projects = {
  "small-scene": ["main"],
  "pbr": ["main"],
  "gameplay-ui-demo": ["arena", "title"],
  "shader-material-v2-demo": ["main"],
  "world-streaming-demo": ["sublevels/outpost_east", "sublevels/outpost_west", "world"],
};
const local = {
  "college-office": ["main"],
  "after-the-rain": ["main"],
  "starfall-front": ["cinder", "daybreak", "eclipse", "front"],
};
const localDir = process.env.FALX_LOCAL_EXAMPLES_DIR || "build/verification/ecs-cell-layout/local-examples";
if (process.env.FALX_LOCAL_EXAMPLES === "1") Object.assign(projects, local);
const platforms = ["web", "pc", "android"];
const purposes = ["edit", "play", "release"];
const sha = data => createHash("sha256").update(data).digest("hex");
const uidAt = (data, offset) => data.toString("hex", offset, offset + 16)
  .replace(/(.{8})(.{4})(.{4})(.{4})(.{12})/, "$1-$2-$3-$4-$5");

for (const [name, expected] of Object.entries(projects)) test("Map and Cell sources in " + name, async t => {
  const dir = resolve(name in local ? localDir : "examples", name);
  const scenes = resolve(dir, "assets/scenes");
  const files = (await readdir(scenes, { recursive: true })).filter(p => p.endsWith(".scene.toml"))
    .map(p => p.replaceAll("\\", "/")).sort();
  assert.deepEqual(files, expected.map(path => path + ".scene.toml"));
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
  const { project_id, revision, read_only } = await (await request("bootstrap")).json();
  assert.equal(read_only, true);
  const index = await (await request("gameplay")).json();
  assert.equal(index.revision, revision);
  assert.deepEqual(Object.keys(index.scenes).sort(), expected.map(path => "/assets/scenes/" + path));
  const versions = new Set();
  for (const file of files) {
    const source = await readFile(resolve(scenes, file), "utf8");
    assert.match(source, /^version\s*=\s*2\s*$/m);
    const map = source.match(/^uid\s*=\s*"([^"]+)"/m)?.[1];
    assert.ok(map);
    assert.equal(map, index.scenes["/assets/scenes/" + file.slice(0, -".scene.toml".length)]);
    for (const platform of platforms) for (const purpose of purposes) {
      const get = async () => (await request("map", { project_id, revision, map, platform, purpose })).json();
      const receipt = await get();
      assert.equal(receipt.hit, false);
      versions.add(receipt.version);
      assert.ok(Number.isInteger(receipt.next_order));
      const warm = await get();
      assert.equal(warm.hit, true);
      assert.equal(warm.version, receipt.version);
      assert.equal(warm.entry_hash, receipt.entry_hash);
      assert.equal(warm.encoded, 0);
      assert.deepEqual(warm.written, []);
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
      const platformLength = entry.readUInt32LE(pos);
      pos += 4;
      assert.equal(entry.toString("utf8", pos, pos + platformLength), platform);
      pos += platformLength;
      pos += 4 + entry.readUInt32LE(pos); // revision
      assert.equal(entry[pos++], purposes.indexOf(purpose));
      const hierarchy = uidAt(entry, pos);
      pos += 16;
      const count = entry.readUInt32LE(pos);
      pos += 4;
      const ids = new Set();
      for (let i = 0; i < count; i++, pos += 80) {
        const id = uidAt(entry, pos);
        ids.add(id);
        const tree = id === hierarchy;
        const raw = await object(id, entry.toString("ascii", pos + 16, pos + 80), tree ? "FLXTRE01" : "FLXCEL01");
        // Cells have a u32 directory length before the owner and file UIDs.
        assert.equal(uidAt(raw, tree ? 48 : 52), map);
        if (!tree) assert.equal(uidAt(raw, 68), id);
      }
      assert.ok(ids.has(hierarchy) && ids.size === count && count >= 2);
      assert.equal(receipt.encoded, count - 1);
      t.diagnostic(file + " " + platform + " " + purpose + " encoded=" + receipt.encoded + " warm=" + warm.encoded);
    }
  }
  assert.equal(versions.size, files.length * platforms.length * purposes.length);
});
