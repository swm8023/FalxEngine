// Build the Release CLI, then set FALX_PHYSICS_TARGETS=dx12,vulkan,web,android.
// Optional editor-web and editor-win also exercise the dynamically loaded behavior.
// Device execution additionally requires an explicit FALX_PHYSICS_ANDROID_SERIAL.
// For devices with a short installation prompt, set FALX_PHYSICS_ANDROID_STAGE
// to "prepare" first, then "device" when the phone is unlocked and attended.
import assert from "node:assert/strict";
import test from "node:test";
import { spawnSync } from "node:child_process";
import { constants, copyFile, mkdir, mkdtemp, readdir, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { chromium } from "playwright";
import { physicsDemo } from "../physics-demo.mjs";
import { start } from "../test-cli.mjs";
import { launchDesktop, stop, webBrowser } from "../volume-system/host.mjs";
import { extractExport } from "../zip-test-utils.mjs";

const result = /physics tick=4 dynamic=7 sensors=1 dx=[\d.]+ dy=-[\d.]+ world_tick=\d+/;
const cli = resolve(process.env.FALX_CLI || "target/release/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
const targets = new Set((process.env.FALX_PHYSICS_TARGETS || "").split(",").filter(Boolean));
const appId = "org.falxengine.game.p27ea0ca2062bd984";
const staged = resolve("build/verification/physics-device/impact.apk");
const stage = process.env.FALX_PHYSICS_ANDROID_STAGE || "all";
const behavior = "57d0b0eb-d043-4ef9-93ec-e40f6755d71b";

async function projectAt(root) {
  const {files} = physicsDemo();
  const scene = "assets/scenes/impact.scene.toml";
  const roller = /"falx.name" = .*"Roller".*$/m;
  assert.match(files[scene], roller);
  // Only the roller has a mass of five. Release it when its behavior is ready.
  assert.match(files[scene], /mass = 5,/);
  files[scene] = files[scene].replace("mass = 5,", "mass = 5, gravity_scale = 0,").replace(roller, line => line +
    '\n"falx.behaviors" = { bindings = [{ key = 1, behavior = "' + behavior + '" }] }');
  files["project.toml"] = files["project.toml"].replace(/^name = .+$/m, 'name = "Falx Physics Impact Acceptance"');
  files["gameplay/impact.rs.meta"] = 'uid = "' + behavior + '"\nimporter_version = 2\nkind = "behavior"\n';
  for (const [name, data] of Object.entries(files)) {
    await mkdir(dirname(join(root, name)), { recursive: true });
    await writeFile(join(root, name), data);
  }
  await copyFile(new URL("./player.rs", import.meta.url), join(root, "gameplay/impact.rs"));
}

function run(exe, args, options = {}) {
  const p = spawnSync(exe, args, { encoding: "utf8", windowsHide: true, timeout: 120000, maxBuffer: 16 * 1024 * 1024, ...options });
  const output = (p.stdout || "") + (p.stderr || "");
  assert.equal(p.status, 0, p.error?.message || output.slice(-3500));
  return output;
}

async function web(player) {
  const server = await start(join(player, process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server"),
    ["--directory", player, "--host", "127.0.0.1", "--port", "0"]);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage();
    await page.goto(server.base);
    await page.waitForFunction(() => {
      const state = window.__falxEngine?.playState();
      return state?.errors.length || state?.logs.some(s => s.includes("physics tick=4")) &&
        document.querySelector("canvas")?.dataset.psoWarm === "true";
    }, null, {timeout: 90000}).catch(async error => {
      const state = await page.evaluate(() => [document.body.innerText, window.__falxEngine?.playState()]);
      throw Error(error + JSON.stringify(state).slice(-1800) + server.errors().slice(-1000));
    });
    const {logs, errors} = await page.evaluate(() => window.__falxEngine.playState());
    assert.deepEqual(errors, []);
    return logs.join("\n");
  } finally {
    await browser?.close();
    server.process.kill();
  }
}

async function android(t, apk) {
  const tools = join(process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT, "build-tools");
  const version = (await readdir(tools)).sort((a,b) => a.localeCompare(b,"en",{numeric:true})).at(-1);
  const info = run(join(tools, version, "aapt2"), ["dump","badging",apk]);
  assert.equal(info.match(/^package: name='([^']+)'/m)?.[1], appId);
  assert.match(info, /^native-code: 'arm64-v8a'/m);
  if (stage === "prepare") {
    await mkdir(dirname(staged), { recursive: true });
    await copyFile(apk, staged, constants.COPYFILE_EXCL);
    t.diagnostic("APK ready for device verification at " + staged);
    return;
  }
  const serial = process.env.FALX_PHYSICS_ANDROID_SERIAL;
  if (stage === "device") assert.ok(serial, "set FALX_PHYSICS_ANDROID_SERIAL");
  if (!serial) {
    t.diagnostic("APK verified. Device execution disabled.");
    return;
  }
  const adb = (...args) => run("adb", ["-s",serial,...args]).trim();
  const installed = () => adb("shell","pm","list","packages","-u",appId).split(/\r?\n/).includes("package:" + appId);
  assert.ok(!installed(),"refusing to replace an installed application");
  assert.match(adb("install","-R",apk), /Success/);
  try {
    assert.match(adb("shell","am","start","-W","-n",appId + "/android.app.NativeActivity"), /Status: ok/);
    const pid = adb("shell","pidof",appId);
    assert.match(pid,/^\d+$/);
    let output = "";
    const deadline = Date.now() + 60000;
    while (Date.now() < deadline) {
      output = adb("logcat","-d","--pid=" + pid,"-s","FalxEngine:I");
      if (output.includes("Android Vulkan presented") && result.test(output)) {
        t.diagnostic(adb("shell","getprop","ro.product.model") + " " + output.match(/Android Vulkan presented.*/)[0]);
        return output;
      }
      await new Promise(resolve => setTimeout(resolve,500));
    }
    throw Error(output.slice(-1800) || "No Android gameplay result");
  } finally {
    assert.match(adb("uninstall",appId), /Success/);
    assert.ok(!installed());
    t.diagnostic("Removed and verified absent: " + appId);
  }
}

for (const platform of ["editor-web", "editor-win"]) {
  test("Gameplay module · " + platform, { skip: !targets.has(platform) }, async t => {
    const base = resolve("build/verification");
    await mkdir(base, { recursive: true });
    const root = await mkdtemp(join(base, "physics-" + platform + "-"));
    t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
    const project = join(root, "project");
    await projectAt(project);
    const server = await start(cli, ["serve", "--project", project, "--host", "127.0.0.1", "--port", "0"]);
    let child, page, browser;
    try {
      if (platform === "editor-win") {
        ({ child, browser } = await launchDesktop(root, process.env.FALX_PHYSICS_DESKTOP));
        const pages = browser.contexts()[0].pages();
        const startup = pages.find(p => p.url().includes("falx-start.invalid"));
        page = pages.find(p => p.url() === "about:blank");
        await startup.fill("#addr", new URL(server.base).host);
        await startup.selectOption("#backend", "dx12");
        await startup.click("#submit:enabled");
      } else {
        browser = await webBrowser();
        page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
        await page.goto(server.base);
      }
      const errors = [];
      page.on("pageerror", e => errors.push(e.message));
      await page.waitForSelector('#viewport[data-assets-settled="true"]', { timeout: 120000 });
      assert.match(await page.getAttribute("#viewport", "data-backend"),
        child ? /dx12/i : /BrowserWebGpu/i);
      await page.click('[data-dock="console"]');
      // Desktop fetches the DLL in Rust. Only Web exposes the build request to Playwright.
      const compiled = child ? undefined :
        page.waitForResponse(r => new URL(r.url()).pathname === "/api/gameplay/build", { timeout: 240000 });
      const [build] = await Promise.all([compiled, page.click("#vt-play")]);
      if (build && !build.ok()) throw Error((await build.text()).slice(-1800));
      await page.waitForFunction(() => document.querySelector("#logs")?.textContent.includes("physics tick=4"),
        null, { timeout: child ? 240000 : 60000 });
      const logs = await page.textContent("#logs");
      assert.match(logs, result);
      t.diagnostic(logs.match(result)[0]);
      await page.click("#vt-stop");
      await page.waitForSelector('#viewport[data-play-status="editing"]');
      assert.deepEqual(errors, []);
    } catch (error) {
      const logs = await page?.locator("body").innerText({ timeout: 1000 }).catch(() => "");
      throw Error([error.stack, logs?.slice(-1200), server.errors().slice(-1400)].join("\n"));
    } finally {
      try { await browser?.close(); }
      finally { await Promise.all([stop(child), stop(server.process)]); }
    }
  });
}

for (const platform of ["dx12","vulkan","web","android"]) {
  test("Packaged physics · " + platform, {skip:!targets.has(platform)}, async t => {
    if (platform === "android") {
      assert.ok(["all", "prepare", "device"].includes(stage));
      if (stage === "device") {
        const output = await android(t, staged);
        assert.match(output, result);
        t.diagnostic(output.match(result)[0]);
        await rm(staged);
        return;
      }
    }
    const base = resolve("build/verification");
    await mkdir(base, { recursive: true });
    const root = await mkdtemp(join(base,"physics-" + platform + "-"));
    t.after(() => rm(root,{recursive:true, force:true, maxRetries:3}));
    const project = join(root,"project");
    await projectAt(project);
    const file = join(root, platform === "android" ? "release.apk" : "release.zip");
    run(cli, ["export","--platform",platform,"--project",project,"--output",file], {timeout: 2700000});
    t.diagnostic("Archive bytes " + (await stat(file)).size);
    let output;
    if (platform === "android") {
      output = await android(t,file);
      if (!output) return;
    } else {
      const dir = join(root,"player");
      const archive = await extractExport(file, dir, platform);
      assert.match(new TextDecoder().decode(archive.get("THIRD-PARTY-NOTICES.txt")), /Rapier 3D/);
      if (platform === "web") output = await web(dir);
      else {
        output = run(join(dir,"FalxGame.exe"),["--verify-offscreen",dir,join(root,"frame.ppm")],
          { env: {...process.env, LOCALAPPDATA:root, RUST_LOG:"info"} });
        assert.match(output, /offscreen verified .*warmed=true/);
      }
    }
    assert.match(output, result);
    t.diagnostic(output.match(result)[0]);
  });
}
