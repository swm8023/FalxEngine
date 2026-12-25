import test from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync, execFileSync } from "node:child_process";
import { createServer, request } from "node:http";
import { once } from "node:events";
import { resolve } from "node:path";
import { cp, mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { chromium } from "playwright";
import { extractExport } from "./zip-test-utils.mjs";

const exe = process.platform === "win32" ? ".exe" : "";
const arenaBehavior = "a1000005-0000-4000-8000-000000000002";
const manifestPath = "/cloud/web.manifest";
const object = desc => "/cloud/objects/" + desc.hash;

function buildCli() {
  if (process.env.FALX_CLI) return resolve(process.env.FALX_CLI);
  const target = process.env.FALX_TEST_TARGET_DIR || "target";
  execFileSync("cargo", ["build", "--locked", "--release", "--quiet", "-p", "falx-cli", "--target-dir", target], {
    stdio: "inherit", windowsHide: true,
  });
  return resolve(target, "release/falx-cli" + exe);
}

function start(t, bin, args, env = process.env) {
  const child = spawn(bin, [...args, "--host", "127.0.0.1", "--port", "0"], { windowsHide: true, env });
  t.after(() => child.kill());
  child.stderr.pipe(process.stderr);
  return new Promise((ok, fail) => {
    let output = "";
    child.on("error", fail);
    child.on("exit", code => fail(new Error("Server quit " + code)));
    child.stdout.on("data", chunk => {
      output += chunk;
      const url = output.match(/http:\/\/127\.0\.0\.1:\d+/);
      if (url) ok(url[0]);
    });
  });
}

async function signed(base) {
  const response = await fetch(base + manifestPath);
  assert.equal(response.status, 200);
  return Buffer.from(await response.arrayBuffer());
}

async function title(browser, base) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  page.on("pageerror", e => console.error(e));
  page.on("response", r => {
    if (!r.ok() && !r.url().endsWith("favicon.ico")) console.error(r.status(), r.url());
  });
  try {
    const [ready] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/ready"), { timeout: 80000 }),
      page.goto(base).then(() => page.waitForFunction(
        () => window.__falxEngine?.playState()?.logs.includes("TITLE_STARTED") &&
          document.querySelector("canvas").dataset.psoWarm === "true",
        null, { timeout: 60000 },
      )),
    ]);
    assert.equal(ready.status(), 200);
  } catch (error) {
    console.error(await page.evaluate(() => [document.body.innerText, window.__falxEngine?.playState()]));
    throw error;
  }
  return page;
}

async function enter(page, marker) {
  await page.bringToFront();
  const box = await page.locator("canvas").boundingBox();
  await page.mouse.click(box.x + 131, box.y + 403, { delay: 70 });
  await page.waitForFunction(
    expected => window.__falxEngine.playState().logs.some(v => v.includes(expected)),
    marker, { timeout: 30000 },
  );
  assert.deepEqual(await page.evaluate(() => window.__falxEngine.playState().errors), []);
}

test("signed release is lazy, persists offline and pins an open map to its initial version", { timeout: 1500000 }, async t => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/cloud-"));
  const project = resolve(root, "demo");
  await cp("examples/gameplay-ui-demo", project, { recursive: true, filter: path => !path.endsWith(".falx") });
  // Only one of these layouts is needed by the player, through a behavior default.
  const popup = "a1000002-0000-4000-8000-000000000003";
  const tools = "a1000002-0000-4000-8000-000000000004";
  for (const [name, uid] of [["popup", popup], ["tools", tools]]) {
    await writeFile(resolve(project, "assets/ui/" + name + ".ui.toml"),
      `format = "falx.ecs"\nversion = 1\nkind = "ui"\nuid = "${uid}"\nname = "${name}"\nnext_id = 1\nentities = []\n`);
  }
  const titleScene = resolve(project, "assets/scenes/title.scene.toml");
  await writeFile(titleScene, (await readFile(titleScene, "utf8")).replace("next_id = 8", "next_id = 9") + `
[[entities]]
id = 8
[entities.components]
"falx.name" = { version = 1, value = "Tools" }
"falx.hierarchy" = { version = 1, order = 7 }
"falx.transform" = { version = 1 }
"falx.editor_only" = { version = 1 }
"falx.ui_document" = { version = 1, asset = "${tools}" }
`);
  const titleBehavior = resolve(project, "gameplay/title_mode.rs");
  await writeFile(titleBehavior, `// @property popup asset = {"asset":"${popup}"}\n` +
    (await readFile(titleBehavior, "utf8")).replace('ctx.log("TITLE_STARTED");',
      'ctx.log("TITLE_STARTED"); ctx.log(ctx.properties["popup"]["asset"].as_str().unwrap().to_owned());'));
  const dir = resolve(project, ".falx/deploy");
  const player = resolve(root, "player");
  const zip = resolve(root, "web.zip");
  const cli = buildCli();
  const command = (...args) => execFileSync(cli, args, { stdio: "inherit", windowsHide: true });

  // Bind a recording relay at export time. The player never receives a runtime URL override.
  let upstream;
  const requests = [];
  const relay = createServer((req, res) => {
    requests.push(req.url);
    const proxy = request(upstream + req.url, { headers: req.headers }, r => {
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    proxy.on("error", () => res.destroy());
    proxy.end();
  });
  relay.listen(0, "127.0.0.1");
  await once(relay, "listening");
  const disconnect = async () => {
    if (!relay.listening) return;
    const closed = once(relay, "close");
    relay.close();
    relay.closeAllConnections();
    await closed;
  };
  t.after(disconnect);
  command("export", "--project", project, "--platform", "web", "--output", zip,
    "--cloud-server", "127.0.0.1:" + relay.address().port);
  await extractExport(zip, player, "web", true);
  upstream = await start(t, cli, ["serve-cloud", "--directory", dir]);
  const editor = await start(t, cli, ["serve", "--project", project, "--directory", player]);
  const initial = await signed(upstream);
  assert.deepEqual(await signed(editor), initial);
  const first = JSON.parse(initial.subarray(64));
  assert.equal(first.boot.version, 2);
  assert.equal(first.abi, 3);
  assert.equal(first.boot.ui_layouts["/assets/ui/popup"], popup);
  assert.ok(first.assets[popup]);
  assert.ok(!first.assets[tools] && !first.boot.ui_layouts["/assets/ui/tools"]);
  assert.equal((await fetch(upstream + "/api/project/bootstrap")).status, 404);
  assert.equal((await fetch(upstream + "/api/shaders/compile", { method: "POST" })).status, 405);
  const host = resolve(player, exe ? "FalxWebServer.exe" : "falx-web-server");
  const base = await start(t, host, ["--directory", player], { ...process.env, LOCALAPPDATA: root, HOME: root });
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  t.after(() => browser.close());

  const old = await title(browser, base);
  assert.ok((await old.evaluate(() => window.__falxEngine.playState().logs)).includes(popup));
  assert.ok(requests.includes(object(first.shaders)) && requests.includes(object(first.gameplay)));
  assert.ok(!requests.includes(object(first.assets[arenaBehavior])));
  const behavior = resolve(project, "gameplay/arena_mode.rs");
  await writeFile(behavior, (await readFile(behavior, "utf8")).replace("ARENA_STARTED", "ARENA_UPDATED"));
  assert.deepEqual(await signed(editor), initial, "saving a behavior alone must not publish");
  command("build-cloud", "--project", project, "--platform", "web");
  const updated = await signed(upstream);
  const current = JSON.parse(updated.subarray(64));
  assert.deepEqual(current.shaders, first.shaders);
  assert.notEqual(current.gameplay.hash, first.gameplay.hash);
  assert.deepEqual(current.assets[arenaBehavior], first.assets[arenaBehavior]);

  requests.length = 0;
  const fresh = await title(browser, base);
  assert.deepEqual(requests, [manifestPath, object(current.gameplay)]);
  await enter(old, "ARENA_STARTED:Explorer:normal");
  assert.ok(requests.includes(object(first.assets[arenaBehavior])));

  requests.length = 0;
  await enter(fresh, "ARENA_UPDATED:Explorer:normal");
  assert.deepEqual(requests, []);
  requests.length = 0;
  await title(browser, base);
  assert.deepEqual(requests, [manifestPath]);
  await disconnect();
  await enter(await title(browser, base), "ARENA_UPDATED:Explorer:normal");

  await writeFile(resolve(project, "project.toml"), "broken #");
  assert.throws(() => execFileSync(cli, ["build-cloud", "--project", project, "--platform", "web"], {
    stdio: "pipe", windowsHide: true,
  }));
  assert.deepEqual(await signed(upstream), updated, "a broken rebuild must preserve the active release");
});

test("DX12 cloud player installs the signed gameplay DLL before creating PlayConfig", {
  skip: process.platform !== "win32", timeout: 1_500_000,
}, async t => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/cloud-dx12-"));
  const project = resolve(root, "demo");
  const dir = resolve(project, ".falx/deploy");
  const player = resolve(root, "player");
  const zip = resolve(root, "game.zip");
  const cli = buildCli();
  await cp("examples/gameplay-ui-demo", project, { recursive: true, filter: path => !path.endsWith(".falx") });
  await mkdir(dir, { recursive: true });
  const base = await start(t, cli, ["serve-cloud", "--directory", dir]);
  execFileSync(cli, ["export", "--project", project, "--platform", "dx12", "--cloud-server", base, "--output", zip],
    { stdio: "inherit", windowsHide: true });
  await extractExport(zip, player, "dx12", true);
  const result = spawnSync(resolve(player, "FalxGame.exe"),
    ["--verify-offscreen", player, resolve(root, "frame.ppm")],
    { windowsHide: true, timeout: 90000, encoding: "utf8", env: { ...process.env, LOCALAPPDATA: root, RUST_LOG: "info" } });
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 0, output);
  // A behavior fault can still leave a valid, static offscreen frame.
  assert.doesNotMatch(output, /ERROR falx::gameplay/, output);
  assert.match(output, /frames_differ=true/, output);
});
