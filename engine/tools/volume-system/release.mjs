import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { extractExport } from "../zip-test-utils.mjs";
import { start } from "../test-cli.mjs";
import { android, apkPacks, checkApk } from "./android.mjs";
import { cli, command, stop, webBrowser, windows } from "./host.mjs";
import { ids, near, samples, scene } from "./project.mjs";

// Inspect the shipping v3 index, including dependencies and the content hash,
// without decoding or reimplementing the Volume loader.
function volumeIndex(packs) {
  const entries = {};
  for (const pack of packs) {
    assert.equal(pack.toString("ascii", 0, 8), "FLXPACK1");
    assert.equal(pack.readUInt32LE(8), 3);
    let offset = 28;
    for (let i = 0; i < pack.readUInt32LE(16); i++) offset += 20 + pack.readUInt32LE(offset);
    const uid = at => pack.toString("hex", at, at + 16).replace(/(.{8})(.{4})(.{4})(.{4})(.{12})/, "$1-$2-$3-$4-$5");
    for (let i = 0; i < pack.readUInt32LE(20); i++) {
      const kind = pack.readUInt32LE(offset + 16);
      const count = pack.readUInt32LE(offset + 68);
      if (kind === 14 || kind === 15) {
        const id = uid(offset);
        const hash = pack.toString("hex", offset + 36, offset + 68);
        const begin = Number(pack.readBigUInt64LE(offset + 20));
        const size = Number(pack.readBigUInt64LE(offset + 28));
        assert.equal(createHash("sha256").update(pack.subarray(begin, begin + size)).digest("hex"), hash);
        entries[id] = { kind, hash, deps: Array.from({ length: count }, (_, n) => uid(offset + 72 + 16*n)) };
      }
      offset += 72 + 16 * count;
    }
  }
  assert.deepEqual(Object.keys(entries).sort(), [ids.sun, ids.rain, ids.forest, ids.cave, ids.type]);
  assert.equal(entries[ids.type].kind, 14);
  assert.deepEqual(entries[ids.sun].deps, [ids.type]);
  return entries;
}

function checkConsumption(t, output, mobile) {
  const lines = output.match(/T13 (?:frame|sample) .+/g) ?? [];
  t.diagnostic(lines.join(" · "));
  const sample = output.match(/T13 sample (\[.*?\]) (\[.*?\]) (\[.*?\]) (\S+)/);
  assert.ok(sample, "missing Gameplay sample\n" + output.slice(-1300));
  for (const [index, expected] of [samples.map(row => row[3]), [.6, .6, .6], [1, 0, 0]].entries()) {
    const values = JSON.parse(sample[index + 1]);
    assert.equal(values.length, expected.length);
    values.forEach((v, i) => near(v, expected[i]));
  }
  near(Number(sample[4]), 12);
  for (const [i, frame] of [
    [60, 120, .009, 7.5], [30, 120, .009, 2], [30, 120, .024, 2], [60, 120, .024, 12],
  ].entries()) {
    const values = lines.find(l => l.startsWith("T13 frame " + i + " "))?.trim().split(/\s+/).slice(3);
    assert.ok(values, "missing frame " + i);
    if (mobile) frame[2] = .01; // Android disables DoF but preserves the resolved focus distance.
    frame.forEach((n, j) => {
      const actual = Number(values[j]);
      if (j < 2) assert.ok(Math.abs(n - actual) < 2e-5, values.join(" "));
      else near(actual, n);
    });
    assert.equal(values[4], String(!mobile));
    assert.equal(Number(values[5]), mobile ? 1 : 0);
  }
}

async function web(player, root) {
  const host = join(player, windows ? "FalxWebServer.exe" : "falx-web-server");
  // start() spawns synchronously. Give the web host a cold cloud cache just
  // for the spawn and restore the environment before yielding.
  const previous = process.env.LOCALAPPDATA;
  let pending;
  try {
    process.env.LOCALAPPDATA = root;
    pending = start(host, ["--directory", player, "--host", "127.0.0.1", "--port", "0"]);
  } finally {
    if (previous === undefined) delete process.env.LOCALAPPDATA;
    else process.env.LOCALAPPDATA = previous;
  }
  const server = await pending;
  let browser;
  try {
    browser = await webBrowser();
    const page = await browser.newPage();
    await page.goto(server.base);
    await page.waitForFunction(() => window.__falxEngine?.playState()?.logs.some(s => s.includes("T13 frame 3 ")) &&
      document.querySelector("canvas").dataset.psoWarm === "true", null, { timeout: 90000 })
      .catch(async e => { throw Error(e + JSON.stringify(await page.evaluate(() =>
        [document.body.innerText, window.__falxEngine?.playState()])) + server.errors()); });
    const { logs, errors } = await page.evaluate(() => window.__falxEngine.playState());
    assert.deepEqual(errors, []);
    return logs.join("\n");
  } finally {
    try { await browser?.close(); } finally { await stop(server.process); }
  }
}

function dx12(player, root) {
  const result = spawnSync(join(player, "FalxGame.exe"), ["--verify-offscreen", player, join(root, "frame.ppm")], {
    windowsHide: true, timeout: 90000, encoding: "utf8",
    env: { ...process.env, LOCALAPPDATA: root, RUST_LOG: "info" },
  });
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 0, output.slice(-1800));
  assert.match(output, /offscreen verified .*warmed=true/);
  assert.doesNotMatch(output, /ERROR falx::gameplay/);
  return output;
}

export async function release(t, { project, root }, platform) {
  const mobile = platform === "android";
  if (mobile) {
    // The launcher derives its package ID from the project name.
    const path = join(project, "project.toml");
    const text = await readFile(path, "utf8");
    await writeFile(path, text.replace(/^name = .+$/m, 'name = "Falx T13 Volume Verification"'));
  }
  await scene(project, true);
  const dir = join(project, ".falx/deploy");
  await mkdir(dir, { recursive: true });
  const cloud = await start(cli, ["serve-cloud", "--directory", dir, "--host", "127.0.0.1", "--port", "0"]);
  try {
    let index;
    for (const mode of ["local", "cloud"]) {
      const remote = mode === "cloud";
      const player = join(root, mode);
      const file = player + (mobile ? ".apk" : ".zip");
      let exported = false;
      await t.test(mode + " export", async t => {
        command(cli, ["export", "--project", project, "--platform", platform, "--output", file,
          ...(remote ? ["--cloud-server", cloud.base] : [])]);
        if (mobile) await checkApk(t, file);
        const packs = mobile ? apkPacks(await readFile(file)) :
          [...await extractExport(file, player, platform, remote)].filter(([name]) => name.endsWith(".fpak")).map(([,bytes]) => bytes);
        if (!remote) index = volumeIndex(packs);
        else {
          assert.equal(packs.length, 0);
          const response = await fetch(cloud.base + "/cloud/" + platform + ".manifest");
          assert.equal(response.status, 200);
          const manifest = JSON.parse(Buffer.from(await response.arrayBuffer()).subarray(64));
          assert.equal(manifest.abi, 4);
          assert.ok(index, "missing package comparison");
          for (const [uid, { hash }] of Object.entries(index)) {
            assert.equal(manifest.assets[uid]?.hash, hash, uid);
            const object = await fetch(cloud.base + "/cloud/objects/" + hash);
            assert.equal(object.status, 200);
            assert.equal(createHash("sha256").update(Buffer.from(await object.arrayBuffer())).digest("hex"), hash);
          }
          t.diagnostic("identical local/cloud objects " + JSON.stringify(index));
        }
        exported = true;
      });
      await t.test(mode + " player", async t => {
        if (!exported) return t.skip("export verification failed");
        const output = mobile ? await android(t, file, remote && cloud.base)
          : platform === "web" ? await web(player, root) : dx12(player, root);
        if (output !== undefined) checkConsumption(t, output, mobile);
      });
    }
  } finally { await stop(cloud.process); }
}
