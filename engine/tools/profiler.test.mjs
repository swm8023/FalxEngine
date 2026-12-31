import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { buildCli } from "./test-cli.mjs";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { createServer as createNetServer } from "node:net";
import { dirname, join, resolve } from "node:path";
import { inflateRawSync } from "node:zlib";
import { chromium } from "playwright";
import { extractExport, validateExport, validateWebCompression } from "./zip-test-utils.mjs";

const SENTINEL = Buffer.from("FALX_PROFILER_RUNTIME_V1", "utf8");

async function copyFreshProject(src, dst) {
  await cp(src, dst, { recursive: true, force: true });
  await rm(resolve(dst, ".falx"), { recursive: true, force: true });
}

async function getFreePort() {
  return await new Promise((resolvePort, reject) => {
    const srv = createNetServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      srv.close(() => resolvePort(addr.port));
    });
  });
}

function readZipEntries(bytes) {
  const end = bytes.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
  assert.ok(end >= 0, "ZIP central directory missing");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = view.getUint16(end + 10, true);
  let pos = view.getUint32(end + 16, true);
  const entries = new Map();
  for (let i = 0; i < count; i++) {
    assert.equal(view.getUint32(pos, true), 0x02014b50);
    const method = view.getUint16(pos + 10, true);
    const compSize = view.getUint32(pos + 20, true);
    const nameLen = view.getUint16(pos + 28, true);
    const extraLen = view.getUint16(pos + 30, true);
    const commentLen = view.getUint16(pos + 32, true);
    const local = view.getUint32(pos + 42, true);
    const name = new TextDecoder().decode(bytes.subarray(pos + 46, pos + 46 + nameLen));
    const localNameLen = view.getUint16(local + 26, true);
    const localExtraLen = view.getUint16(local + 28, true);
    const dataOffset = local + 30 + localNameLen + localExtraLen;
    const raw = bytes.subarray(dataOffset, dataOffset + compSize);
    const payload = method === 8 ? inflateRawSync(raw) : raw;
    entries.set(name, payload);
    pos += 46 + nameLen + extraLen + commentLen;
  }
  return entries;
}

async function extractAnyZip(archivePath, outDir) {
  const bytes = await readFile(archivePath);
  const entries = readZipEntries(bytes);
  for (const [name, data] of entries) {
    const full = join(outDir, name);
    await mkdir(dirname(full), { recursive: true });
    await writeFile(full, data);
  }
  return entries;
}

async function startServer(executable, args, readyRegex = /http:\/\/(?:127\.0\.0\.1|localhost|0\.0\.0\.0):(\d+)/) {
  const child = spawn(executable, args, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
  let output = "", errors = "";
  try {
    const match = await new Promise((resolveMatch, reject) => {
      const timer = setTimeout(() => reject(new Error("process startup timed out:\n" + output + "\n" + errors)), 90000);
      timer.unref();
      let settled = false;
      const check = (text) => {
        if (settled) return;
        const m = text.match(readyRegex);
        if (m) {
          settled = true;
          clearTimeout(timer);
          resolveMatch(m);
        }
      };
      child.once("error", (err) => { if (!settled) { settled = true; clearTimeout(timer); reject(err); } });
      child.once("exit", (code) => { if (!settled) { settled = true; clearTimeout(timer); reject(new Error(`process exited ${code}:\n${output}\n${errors}`)); } });
      child.stdout.on("data", (chunk) => {
        output += chunk.toString();
        check(output);
      });
      child.stderr.on("data", (chunk) => {
        errors += chunk.toString();
        check(errors);
      });
    });
    return {
      match,
      base: match[1] ? `http://127.0.0.1:${match[1]}` : "",
      process: child,
      stdout: () => output,
      stderr: () => errors,
    };
  } catch (err) {
    child.kill();
    throw err;
  }
}

function hasAndroidToolchain() {
  const sdk = [
    process.env.ANDROID_HOME,
    process.env.ANDROID_SDK_ROOT,
    process.env.LOCALAPPDATA && join(process.env.LOCALAPPDATA, "Android", "Sdk"),
  ].find((p) => p && existsSync(p));
  if (!sdk) return false;
  const ndkDir = [process.env.ANDROID_NDK_HOME, process.env.ANDROID_NDK_ROOT, join(sdk, "ndk")].find(
    (p) => p && existsSync(p)
  );
  return Boolean(ndkDir);
}

test("compile-time profiler feature stripping & zero new crate dependencies across export targets", { timeout: 420000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/profiler-strip-"));
  const cli = buildCli();

  // 1. Dependency tree check: enabling `profiler` adds zero third-party crates.
  const baseTree = execFileSync("cargo", ["tree", "--locked", "-p", "falx-runtime", "--prefix", "none", "--edges", "normal"], {
    encoding: "utf8",
    windowsHide: true,
  });
  const profTree = execFileSync(
    "cargo",
    ["tree", "--locked", "-p", "falx-runtime", "--features", "profiler", "--prefix", "none", "--edges", "normal"],
    { encoding: "utf8", windowsHide: true }
  );
  assert.equal(profTree, baseTree, "enabling profiler feature on falx-runtime must add zero crate dependencies");

  const webSrvBaseTree = execFileSync("cargo", ["tree", "--locked", "-p", "falx-web-server", "--prefix", "none", "--edges", "normal"], {
    encoding: "utf8",
    windowsHide: true,
  });
  const webSrvProfTree = execFileSync(
    "cargo",
    ["tree", "--locked", "-p", "falx-web-server", "--features", "profiler", "--prefix", "none", "--edges", "normal"],
    { encoding: "utf8", windowsHide: true }
  );
  assert.equal(webSrvProfTree, webSrvBaseTree, "enabling profiler on falx-web-server must add zero crate dependencies");

  // 2. Web export: default (stripped) vs --profiler
  const webDefZip = resolve(root, "web-default.zip");
  const webProfZip = resolve(root, "web-profiler.zip");
  execFileSync(cli, ["export", "--platform", "web", "--project", "examples/small-scene", "--output", webDefZip], {
    stdio: "inherit",
    timeout: 240000,
    windowsHide: true,
  });
  execFileSync(
    cli,
    ["export", "--platform", "web", "--project", "examples/small-scene", "--profiler", "--profiler-port", "9177", "--output", webProfZip],
    { stdio: "inherit", timeout: 240000, windowsHide: true }
  );

  const webDefEntries = validateExport(await readFile(webDefZip), "web");
  assert.equal(webDefEntries.has("profiler-client.js"), false, "default Web export must not include profiler-client.js");
  assert.equal(webDefEntries.has("profiler.toml"), false, "default Web export must not include profiler.toml");
  assert.equal(
    Buffer.from(webDefEntries.get("runtime.js")).includes(Buffer.from("engine_profiler_")),
    false,
    "default Web runtime.js must not export engine_profiler_*"
  );
  assert.equal(
    Buffer.from(webDefEntries.get("runtime_bg.wasm")).includes(SENTINEL),
    false,
    "default Web runtime_bg.wasm must strip FALX_PROFILER_RUNTIME_V1 sentinel"
  );
  const webSrvName = process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server";
  assert.equal(
    Buffer.from(webDefEntries.get(webSrvName)).includes(SENTINEL),
    false,
    "default FalxWebServer must strip FALX_PROFILER_RUNTIME_V1 sentinel"
  );

  const webProfEntries = readZipEntries(await readFile(webProfZip));
  validateWebCompression(webProfEntries);
  assert.ok(webProfEntries.has("profiler-client.js"), "--profiler Web export must include profiler-client.js");
  assert.ok(webProfEntries.has("profiler.toml"), "--profiler Web export must include profiler.toml");
  assert.match(new TextDecoder().decode(webProfEntries.get("profiler.toml")), /port\s*=\s*9177/);
  assert.ok(
    Buffer.from(webProfEntries.get("runtime.js")).includes(Buffer.from("engine_profiler_start")),
    "--profiler Web runtime.js must export engine_profiler_start"
  );
  assert.ok(
    Buffer.from(webProfEntries.get("runtime_bg.wasm")).includes(SENTINEL),
    "--profiler Web runtime_bg.wasm must contain FALX_PROFILER_RUNTIME_V1 sentinel"
  );
  assert.ok(
    Buffer.from(webProfEntries.get(webSrvName)).includes(SENTINEL),
    "--profiler FalxWebServer must contain FALX_PROFILER_RUNTIME_V1 sentinel"
  );

  // 3. Windows DX12 & PC Vulkan: default (stripped) vs --profiler
  if (process.platform === "win32") {
    const dxDefZip = resolve(root, "dx12-default.zip");
    const dxProfZip = resolve(root, "dx12-profiler.zip");
    execFileSync(cli, ["export", "--platform", "dx12", "--project", "examples/small-scene", "--output", dxDefZip], {
      stdio: "inherit",
      timeout: 240000,
      windowsHide: true,
    });
    execFileSync(
      cli,
      ["export", "--platform", "dx12", "--project", "examples/small-scene", "--profiler", "--profiler-port", "9178", "--output", dxProfZip],
      { stdio: "inherit", timeout: 240000, windowsHide: true }
    );
    const dxDefEntries = validateExport(await readFile(dxDefZip), "dx12");
    assert.equal(dxDefEntries.has("profiler.toml"), false);
    assert.equal(Buffer.from(dxDefEntries.get("FalxGame.exe")).includes(SENTINEL), false, "default DX12 exe must strip sentinel");

    const dxProfEntries = readZipEntries(await readFile(dxProfZip));
    assert.ok(dxProfEntries.has("profiler.toml"));
    assert.match(new TextDecoder().decode(dxProfEntries.get("profiler.toml")), /port\s*=\s*9178/);
    assert.ok(Buffer.from(dxProfEntries.get("FalxGame.exe")).includes(SENTINEL), "--profiler DX12 exe must contain sentinel");

    const vkDefZip = resolve(root, "vulkan-default.zip");
    const vkProfZip = resolve(root, "vulkan-profiler.zip");
    execFileSync(cli, ["export", "--platform", "vulkan", "--project", "examples/small-scene", "--output", vkDefZip], {
      stdio: "inherit",
      timeout: 240000,
      windowsHide: true,
    });
    execFileSync(
      cli,
      ["export", "--platform", "vulkan", "--project", "examples/small-scene", "--profiler", "--profiler-port", "9179", "--output", vkProfZip],
      { stdio: "inherit", timeout: 240000, windowsHide: true }
    );
    const vkDefEntries = validateExport(await readFile(vkDefZip), "vulkan");
    assert.equal(vkDefEntries.has("profiler.toml"), false);
    assert.equal(Buffer.from(vkDefEntries.get("FalxGame.exe")).includes(SENTINEL), false, "default Vulkan exe must strip sentinel");

    const vkProfDir = resolve(root, "vulkan-prof");
    const vkProfEntries = await extractAnyZip(vkProfZip, vkProfDir);
    assert.ok(vkProfEntries.has("profiler.toml"));
    assert.ok(Buffer.from(vkProfEntries.get("FalxGame.exe")).includes(SENTINEL), "--profiler Vulkan exe must contain sentinel");
    const gpuOut = execFileSync(resolve(vkProfDir, "FalxGame.exe"), ["--verify-gpu"], {
      encoding: "utf8",
      timeout: 25000,
      windowsHide: true,
    });
    assert.match(gpuOut, /Vulkan:.*verified 2D\/3D texture upload and sampling/);
  }

  // 4. Android ARM64 Vulkan APK: default (stripped, no INTERNET permission) vs --profiler (INTERNET + assets/profiler.toml)
  if (hasAndroidToolchain()) {
    const apkDef = resolve(root, "android-default.apk");
    const apkProf = resolve(root, "android-profiler.apk");
    execFileSync(cli, ["export", "--platform", "android", "--project", "examples/small-scene", "--output", apkDef], {
      stdio: "inherit",
      timeout: 300000,
      windowsHide: true,
    });
    execFileSync(
      cli,
      ["export", "--platform", "android", "--project", "examples/small-scene", "--profiler", "--profiler-port", "9180", "--output", apkProf],
      { stdio: "inherit", timeout: 300000, windowsHide: true }
    );
    const defApkEntries = readZipEntries(await readFile(apkDef));
    const profApkEntries = readZipEntries(await readFile(apkProf));

    assert.equal(defApkEntries.has("assets/profiler.toml"), false, "default APK must not bundle assets/profiler.toml");
    assert.equal(
      Buffer.from(defApkEntries.get("lib/arm64-v8a/libfalx_android.so")).includes(SENTINEL),
      false,
      "default libfalx_android.so must strip sentinel"
    );
    const internetUtf16 = Buffer.from("android.permission.INTERNET", "utf16le");
    const internetUtf8 = Buffer.from("android.permission.INTERNET", "utf8");
    const defManifest = Buffer.from(defApkEntries.get("AndroidManifest.xml"));
    assert.equal(
      defManifest.includes(internetUtf16) || defManifest.includes(internetUtf8),
      false,
      "default APK AndroidManifest.xml must NOT declare INTERNET permission"
    );

    assert.ok(profApkEntries.has("assets/profiler.toml"), "--profiler APK must bundle assets/profiler.toml");
    assert.match(new TextDecoder().decode(profApkEntries.get("assets/profiler.toml")), /port\s*=\s*9180/);
    assert.ok(
      Buffer.from(profApkEntries.get("lib/arm64-v8a/libfalx_android.so")).includes(SENTINEL),
      "--profiler libfalx_android.so must contain sentinel"
    );
    const profManifest = Buffer.from(profApkEntries.get("AndroidManifest.xml"));
    assert.ok(
      profManifest.includes(internetUtf16) || profManifest.includes(internetUtf8),
      "--profiler APK AndroidManifest.xml must declare android.permission.INTERNET"
    );
  }
});

test("editor Viewport HUD, local memory Profiler, local recording/playback, dual-instance Web relay, and Windows Native (DX12 & Vulkan) remote profiling", { timeout: 420000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/profiler-e2e-"));
  const projectDir = resolve(root, "small-scene");
  await copyFreshProject("examples/small-scene", projectDir);
  const cli = buildCli();

  // Export Web (--profiler) and DX12 (--profiler) bundles for live remote profiling tests
  const webProfZip = resolve(root, "web-profiler.zip");
  execFileSync(
    cli,
    ["export", "--platform", "web", "--project", projectDir, "--profiler", "--profiler-port", "9100", "--output", webProfZip],
    { stdio: "inherit", timeout: 240000, windowsHide: true }
  );
  const webProfDir = resolve(root, "web-profiler");
  await extractAnyZip(webProfZip, webProfDir);

  let dxProfDir = null;
  let vkProfDir = null;
  if (process.platform === "win32") {
    const dxProfZip = resolve(root, "dx12-profiler.zip");
    execFileSync(
      cli,
      ["export", "--platform", "dx12", "--project", projectDir, "--profiler", "--profiler-port", "9100", "--output", dxProfZip],
      { stdio: "inherit", timeout: 240000, windowsHide: true }
    );
    dxProfDir = resolve(root, "dx12-profiler");
    await extractAnyZip(dxProfZip, dxProfDir);

    const vkProfZip = resolve(root, "vulkan-profiler.zip");
    execFileSync(
      cli,
      ["export", "--platform", "vulkan", "--project", projectDir, "--profiler", "--profiler-port", "9100", "--output", vkProfZip],
      { stdio: "inherit", timeout: 240000, windowsHide: true }
    );
    vkProfDir = resolve(root, "vulkan-profiler");
    await extractAnyZip(vkProfZip, vkProfDir);
  }

  const editorServer = await startServer(cli, ["serve", "--project", projectDir, "--host", "127.0.0.1", "--port", "0"]);
  let browser, webRelayProc, nativeProc;
  try {
    browser = await chromium.launch({
      channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
      headless: true,
    });
    const context = await browser.newContext({ acceptDownloads: true });
    const page = await context.newPage({ viewport: { width: 1440, height: 900 } });
    const pageErrors = [];
    const profilerWsHits = [];
    page.on("pageerror", (e) => pageErrors.push(e.message));
    page.on("websocket", (ws) => {
      if (ws.url().includes("/api/profiler/ws")) profilerWsHits.push(ws.url());
    });

    await page.goto(editorServer.base);
    await page.waitForFunction(
      () =>
        document.querySelector("#loading")?.hidden &&
        document.querySelector("#viewport")?.dataset.psoWarm === "true" &&
        document.querySelector("#viewport")?.dataset.assetsSettled === "true",
      undefined,
      { timeout: 60000 }
    );

    // 1. Viewport HUD works independently while Profiler panel is CLOSED
    await page.locator("#viewport-perf-hud").waitFor({ state: "visible", timeout: 10000 });
    await page.waitForFunction(
      () => {
        const cpu = document.querySelector("#vp-hud-cpu")?.textContent || "";
        return /\d+\.\d+\s*ms/.test(cpu);
      },
      undefined,
      { timeout: 10000 }
    );
    const compactCpu = await page.locator("#vp-hud-cpu").textContent();
    const compactGpu = await page.locator("#vp-hud-gpu").textContent();
    assert.match(compactCpu, /\d+\.\d+\s*ms/, "HUD CPU must display numeric ms");
    assert.match(compactGpu, /(\d+\.\d+\s*ms|N\/A|…)/, "HUD GPU must display ms, pending, or N/A");

    // Expand HUD details and verify breakdown + draw stats
    await page.locator("#viewport-hud-toggle").click();
    await page.locator("#vp-hud-details").waitFor({ state: "visible" });
    await page.waitForFunction(
      () => {
        const draws = Number((document.querySelector("#vp-hud-draws")?.textContent || "0").replace(/,/g, ""));
        const tris = Number((document.querySelector("#vp-hud-tris")?.textContent || "0").replace(/,/g, ""));
        return draws > 0 && tris > 0;
      },
      undefined,
      { timeout: 10000 }
    );
    await page.screenshot({ path: resolve(root, "hud-expanded.png") });
    await page.locator("#viewport-hud-toggle").click();
    assert.equal(await page.locator("#vp-hud-details").isVisible(), false);

    // Asset preview tab hides scene HUD; returning to scene tab restores HUD
    const stoneCard = page.locator('.asset-card[data-package-path="/assets/textures/stone_albedo"]');
    await stoneCard.dblclick();
    await page.locator("#texture-editor-view").waitFor({ state: "visible" });
    assert.equal(await page.locator("#viewport-perf-hud").isVisible(), false, "HUD must hide on asset preview tabs");
    await page.locator('[data-tab="scene"]').click();
    await page.locator("#viewport-perf-hud").waitFor({ state: "visible" });

    // 2. Export UI Profiler toggle (default OFF) + LAN risk warning
    await page.locator("#menu-export-btn").click();
    assert.equal(await page.locator("#export-profiler-checkbox").isChecked(), false, "Export Profiler must default OFF");
    await page.locator("#export-profiler-checkbox").check();
    await page.locator("#export-profiler-warning").waitFor({ state: "visible" });
    assert.equal(await page.locator("#export-profiler-port").inputValue(), "9100");
    await page.locator("#export-open-dialog").click();
    await page.locator("#export-config-dialog").waitFor({ state: "visible" });
    await page.locator("#export-dialog-warning").waitFor({ state: "visible" });
    await page.locator("#export-dialog-profiler").uncheck();
    await page.keyboard.press("Escape");
    await page.locator("#export-config-dialog").waitFor({ state: "detached" });
    await page.locator("#menu-export-btn").click();
    await page.locator("#export-open-dialog").click();
    await page.locator("#export-config-dialog").waitFor({ state: "visible" });
    await page.locator("#export-config-dialog button", { hasText: "取消" }).click();
    await page.locator("#export-config-dialog").waitFor({ state: "detached" });

    // 3. Open bottom Profiler panel -> right dock auto-switches to Profiler Details sidebar;
    // run pure browser in-memory local profiling (zero /api/profiler/ws, lazy analyzeRange!).
    await page.evaluate(() => {
      const OrigWorker = window.Worker;
      window.__analyzeCalls = 0;
      window.Worker = class extends OrigWorker {
        constructor(url, opts) {
          super(url, opts);
          const origPost = this.postMessage.bind(this);
          this.postMessage = (msg, transfer) => {
            if (msg && msg.type === "analyzeRange") window.__analyzeCalls += 1;
            return origPost(msg, transfer);
          };
        }
      };
    });
    await page.locator(".dock-tab", { hasText: "Profiler" }).click();
    await page.locator("#profiler-panel").waitFor({ state: "visible" });
    await page.locator("#profiler-sidebar-panel").waitFor({ state: "visible" });
    assert.equal(await page.locator("#profiler-panel .prof-analysis").count(), 0, "bottom Profiler panel must dedicate height to timeline");
    await page.locator("#profiler-start-btn").click();
    await page.waitForFunction(
      () => {
        const text = document.querySelector(".prof-status-bar")?.textContent || "";
        const m = text.match(/帧:\s*(\d+)/);
        return m && Number(m[1]) >= 8;
      },
      undefined,
      { timeout: 15000 }
    );
    assert.equal(profilerWsHits.length, 0, "Local Editor profiling must NEVER open /api/profiler/ws");
    assert.equal(
      await page.evaluate(() => window.__analyzeCalls),
      0,
      "Live capture on Details tab must NOT eagerly call analyzeRange"
    );

    // Click frame step -> lazily loads Rendering details (Draw Calls, Triangles, Dispatch, Render Passes) in right sidebar
    await page.locator("#profiler-next-frame").click();
    await page.locator("#prof-rendering-details-card").waitFor({ state: "visible", timeout: 10000 });
    assert.match(await page.locator("#prof-det-draw-calls").textContent(), /\d+/);
    assert.match(await page.locator("#prof-det-triangles").textContent(), /\d+/);
    assert.match(await page.locator("#prof-det-dispatch").textContent(), /\d+/);
    assert.match(await page.locator("#prof-det-render-passes").textContent(), /\d+/);
    await page.screenshot({ path: resolve(root, "profiler-right-sidebar-details.png") });

    // Check analysis tabs populate lazily from Worker in right sidebar
    await page.locator("#prof-tab-callTree").click();
    await page.waitForFunction(() => document.querySelectorAll("#profiler-sidebar-panel .prof-table tbody tr").length > 0, undefined, { timeout: 10000 });
    assert.ok((await page.evaluate(() => window.__analyzeCalls)) >= 1, "Clicking analysis tab must lazily invoke analyzeRange");
    await page.locator("#prof-tab-bottomUp").click();
    await page.waitForFunction(() => document.querySelectorAll("#profiler-sidebar-panel .prof-table tbody tr").length > 0, undefined, { timeout: 10000 });
    await page.locator("#prof-tab-hotspots").click();
    await page.waitForFunction(() => document.querySelectorAll("#profiler-sidebar-panel .prof-table tbody tr").length > 0, undefined, { timeout: 10000 });
    await page.locator("#prof-tab-statistics").click();
    await page.waitForFunction(() => document.querySelectorAll("#profiler-sidebar-panel .prof-table tbody tr").length > 0, undefined, { timeout: 10000 });
    await page.locator("#prof-tab-details").click();

    // Resume following before testing pause + recording
    if ((await page.locator("#profiler-pause-btn").textContent()).includes("继续跟随")) {
      await page.locator("#profiler-pause-btn").click();
    }
    // Pause browsing while background capture & OPFS local recording continue
    await page.locator("#profiler-pause-btn").click();
    assert.match(await page.locator("#profiler-pause-btn").textContent(), /继续跟随/);

    // Start local recording (OPFS fallback in headless Edge) -> wait -> stop capture -> verify .fprof download
    await page.locator("#profiler-record-btn").click();
    await page.waitForFunction(
      () => (document.querySelector("#profiler-record-btn")?.textContent || "").includes("结束录制"),
      undefined,
      { timeout: 10000 }
    );
    await page.waitForTimeout(450);

    const recDownloadPromise = page.waitForEvent("download", { timeout: 15000 });
    await page.locator("#profiler-stop-btn").click();
    const recPath = resolve(root, "local-recording.fprof");
    await (await recDownloadPromise).saveAs(recPath);
    const recBytes = await readFile(recPath);
    assert.equal(recBytes.subarray(0, 8).toString("utf8"), "FLXPF001", "recorded .fprof must start with FLXPF001");
    assert.equal(recBytes.subarray(recBytes.length - 8).toString("utf8"), "FLXPFIDX", "recorded .fprof must end with FLXPFIDX footer");

    // Save circular window standalone .fprof
    const saveDownloadPromise = page.waitForEvent("download", { timeout: 15000 });
    await page.locator("#profiler-save-btn").click();
    const savedPath = resolve(root, "window-save.fprof");
    await (await saveDownloadPromise).saveAs(savedPath);
    const savedBytes = await readFile(savedPath);
    assert.equal(savedBytes.subarray(0, 8).toString("utf8"), "FLXPF001");
    assert.equal(savedBytes.subarray(savedBytes.length - 8).toString("utf8"), "FLXPFIDX");

    await page.screenshot({ path: resolve(root, "profiler-local.png") });

    // Open saved .fprof in playback mode (demand-paged File.slice()) and verify HUD stays live!
    await page.locator("#profiler-file-input").setInputFiles(savedPath);
    await page.locator("#profiler-playback-bar").waitFor({ state: "visible", timeout: 10000 });
    assert.match(await page.locator("#profiler-playback-bar").textContent(), /按需索引/);
    assert.equal(await page.locator("#viewport-perf-hud").isVisible(), true, "HUD stays visible during playback");

    // 4. Dual-Browser-Instance falx-web-server Remote Relay E2E
    const relayPort = await getFreePort();
    const webServerBin = resolve(webProfDir, process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server");
    webRelayProc = await startServer(webServerBin, [
      "--directory",
      webProfDir,
      "--host",
      "127.0.0.1",
      "--port",
      "0",
      "--profiler-port",
      String(relayPort),
    ]);

    const playerA = await context.newPage();
    const playerB = await context.newPage();
    await playerA.goto(`${webRelayProc.base}/?profilerName=WebInstA`);
    await playerB.goto(`${webRelayProc.base}/?profilerName=WebInstB`);
    await playerA.waitForFunction(() => document.querySelector("canvas")?.dataset.assetsSettled === "true", undefined, { timeout: 30000 });
    await playerB.waitForFunction(() => document.querySelector("canvas")?.dataset.assetsSettled === "true", undefined, { timeout: 30000 });

    // Connect Editor Profiler panel to Web relay
    await page.locator("#profiler-source-select").selectOption("remote");
    await page.locator("#profiler-remote-host").fill("127.0.0.1");
    await page.locator("#profiler-remote-port").fill(String(relayPort));
    await page.locator("#profiler-connect-btn").click();
    await page.waitForFunction(
      () => {
        const sel = document.querySelector("#profiler-instance-select");
        return sel && sel.options.length >= 2;
      },
      undefined,
      { timeout: 15000 }
    );
    assert.ok(profilerWsHits.length >= 1, "Remote profiling must connect through /api/profiler/ws");

    // Select 2nd browser instance (WebInstB), start capture, receive remote Web frames
    const optVal = await page.evaluate(() => {
      const sel = document.querySelector("#profiler-instance-select");
      const target = Array.from(sel.options).find((o) => o.textContent.includes("WebInstB")) || sel.options[1];
      return target.value;
    });
    await page.locator("#profiler-instance-select").selectOption(optVal);
    await page.locator("#profiler-start-btn").click();
    await page.waitForFunction(
      () => {
        const text = document.querySelector(".prof-status-bar")?.textContent || "";
        return text.includes("Web Player") && /帧:\s*([1-9]\d*)/.test(text);
      },
      undefined,
      { timeout: 15000 }
    );
    // Stop and restart capture without reconnecting
    await page.locator("#profiler-stop-btn").click();
    await page.locator("#profiler-start-btn").waitFor({ state: "visible", timeout: 10000 });
    await page.locator("#profiler-start-btn").click();
    if (await page.locator("#profiler-confirm-overwrite").isVisible().catch(() => false)) {
      await page.locator("#profiler-confirm-overwrite").click();
    }
    await page.waitForFunction(
      () => {
        const text = document.querySelector(".prof-status-bar")?.textContent || "";
        return text.includes("Web Player") && /帧:\s*([1-9]\d*)/.test(text);
      },
      undefined,
      { timeout: 15000 }
    );
    await page.locator("#profiler-stop-btn").click();
    await page.locator("#profiler-connect-btn").click(); // Disconnect cleanly
    await playerA.close();
    await playerB.close();
    webRelayProc.process.kill();
    webRelayProc = null;

    // 5. Live Windows DX12 & PC Vulkan Native Single-Connection Remote Profiling E2E
    if (process.platform === "win32") {
      for (const [label, dir, expectedPlatform, shotName] of [
        ["DX12", dxProfDir, "Windows DX12", "profiler-native-dx12.png"],
        ["Vulkan", vkProfDir, "Windows Vulkan", "profiler-native-vulkan.png"],
      ]) {
        if (!dir) continue;
        const nativePort = await getFreePort();
        nativeProc = await startServer(
          resolve(dir, "FalxGame.exe"),
          ["--package", dir, "--profiler-port", String(nativePort)],
          /Native profiler listening on/
        );
        await page.locator("#profiler-remote-host").fill("127.0.0.1");
        await page.locator("#profiler-remote-port").fill(String(nativePort));
        await page.locator("#profiler-connect-btn").click();
        await page.waitForFunction(
          () => (document.querySelector("#profiler-connect-btn")?.textContent || "").trim() === "断开",
          undefined,
          { timeout: 15000 }
        );
        await page.locator("#profiler-start-btn").click();
        if (await page.locator("#profiler-confirm-overwrite").isVisible().catch(() => false)) {
          await page.locator("#profiler-confirm-overwrite").click();
        }
        await page.waitForFunction(
          (plat) => {
            const text = document.querySelector(".prof-status-bar")?.textContent || "";
            return text.includes(plat) && /帧:\s*([1-9]\d*)/.test(text);
          },
          expectedPlatform,
          { timeout: 20000 }
        );
        await page.screenshot({ path: resolve(root, shotName) });
        await page.locator("#profiler-stop-btn").click();
        await page.locator("#profiler-connect-btn").click();
        await page.waitForFunction(
          () => (document.querySelector("#profiler-connect-btn")?.textContent || "").trim() === "连接",
          undefined,
          { timeout: 10000 }
        );
        nativeProc.process.kill();
        nativeProc = null;
        assert.ok(label, `Verified live remote profiling on ${label}`);
      }
    }

    // 6. Existing RenderGraph panel regression check + verify right dock restores previous panel
    await page.locator(".dock-tab", { hasText: "RenderGraph" }).click();
    assert.equal(await page.locator("#profiler-sidebar-panel").isVisible(), false, "leaving Profiler must restore previous right panel");
    await page.locator(".rg-panel").waitFor({ state: "visible" });
    await page.locator(".rg-tool-btn", { hasText: "抓单帧定格" }).click();
    await page.waitForFunction(
      () => (document.querySelector(".rg-metrics-strip")?.textContent || "").includes("Pass"),
      undefined,
      { timeout: 10000 }
    );

    assert.deepEqual(pageErrors, [], "No uncaught browser page errors during full E2E run");
  } finally {
    await browser?.close();
    webRelayProc?.process.kill();
    nativeProc?.process.kill();
    editorServer.process.kill();
  }
});
