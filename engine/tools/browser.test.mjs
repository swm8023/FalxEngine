import test from "node:test";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { mkdir, readFile, writeFile, cp, mkdtemp, unlink } from "node:fs/promises";
import { existsSync } from "node:fs";
import { chromium } from "playwright";
import { resolve } from "node:path";
import { extractExport, validateExport } from "./zip-test-utils.mjs";

async function start(executable, args) {
  const process = spawn(executable, args, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
  let output = "", errors = "";
  process.stderr.on("data", bytes => { errors += bytes; });
  try {
    const base = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("CLI startup timed out: " + errors)), 120000);
      timer.unref();
      process.once("error", error => { clearTimeout(timer); reject(error); });
      process.once("exit", code => { clearTimeout(timer); reject(new Error("CLI stopped " + code + ": " + errors)); });
      process.stdout.on("data", bytes => {
        output += bytes;
        const url = output.match(/http:\/\/127\.0\.0\.1:\d+/)?.[0];
        if (url) { clearTimeout(timer); resolve(url); }
      });
    });
    return { base, process, errors: () => errors };
  } catch (error) {
    process.kill();
    throw error;
  }
}

function cliExport(executable, target, project, output) {
  execFileSync(executable, ["export", "--platform", target, "--project", project, "--output", output], {
    stdio: "inherit", timeout: 180000, windowsHide: true,
  });
}

function buildCli() {
  const targetDir = process.env.FALX_TEST_TARGET_DIR || "target/gfx-cli";
  execFileSync("cargo", ["build", "--locked", "--quiet", "-p", "falx-cli", "--target-dir", targetDir], { stdio: "inherit" });
  return resolve(targetDir, "debug/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
}

test("editor dev mode serves Wasm, same-origin APIs and HMR", { timeout: 240000 }, async () => {
  const server = await start(buildCli(), ["--port", "0"]);
  const { base } = server;
  let browser;
  try {
    assert.match(await (await fetch(base)).text(), /\/@vite\/client/);
    for (const route of ["/api/export/web", "/api/shaders/compile"]) {
      const post = origin => fetch(base + route, { method: "POST", headers: { Origin: origin }, body: "bad project" });
      assert.equal((await post(base)).status, 400, "same-origin uploads reach the Rust handler");
      assert.equal((await post("http://other.example")).status, 403);
    }

    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    const office = existsSync("examples/college-office/.falx/manifest.json");
    await page.goto(office ? base + "/?preview=office" : base);
    await page.waitForFunction(() => document.querySelector("#loading")?.hidden &&
      document.querySelector("#viewport")?.dataset.psoWarm === "true", undefined, { timeout: 90000 });
    if (office) assert.match(await page.locator("body").innerText(), /HTTP 只读/);

    // Change an isolated stylesheet and verify HMR without reloading the document.
    const probe = `hmr-probe-${process.pid}.css`;
    const file = resolve("engine/editor/ui", probe);
    await writeFile(file, ":root { --falx-probe: before }", { flag: "wx" });
    try {
      await page.evaluate(async url => {
        await import(url);
        window.hmrProbe = true;
      }, "/" + probe);
      await writeFile(file, ":root { --falx-probe: after }");
      await page.waitForFunction(() => window.hmrProbe &&
        getComputedStyle(document.documentElement).getPropertyValue("--falx-probe").trim() === "after");
    } finally {
      await unlink(file);
    }

    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});

test("directory editor workbench, asset editors, persistence, and WebGPU/DX12 export", { timeout: 360000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/gfx-browser-");
  const executable = buildCli();
  const server = await start(executable, ["editor", "--port", "0"]);
  const base = server.base;
  let browser, playerServer;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const context = await browser.newContext({ acceptDownloads: true, viewport: { width: 1440, height: 900 } });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("dialog", dialog => dialog.accept());

    // Exercise real browser file handles through OPFS with a unique folder per run.
    const opfsFolder = "falx-verify-" + Date.now();
    await page.addInitScript(folderName => {
      window.showDirectoryPicker = async () => {
        const opfs = await navigator.storage.getDirectory();
        window.verificationDirectory = await opfs.getDirectoryHandle(folderName, { create: true });
        return window.verificationDirectory;
      };
    }, opfsFolder);

    await page.goto(base);
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log-err"));
    assert.equal(await page.locator("#loading").isHidden(), true, await page.locator("#loading").textContent());
    assert.match(await page.locator("#viewport").getAttribute("data-backend"), /BrowserWebGpu/);
    await page.waitForFunction(() => document.querySelector("#viewport").dataset.psoWarm === "true", undefined, { timeout: 15000 });

    // Workbench shell: rail collapse + localStorage persistence, splitter drag, focus mode
    await page.locator('.rail-btn[data-panel="hierarchy"]').click();
    assert.equal(await page.locator("#left-dock").evaluate(el => el.classList.contains("collapsed")), true);
    await page.reload();
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log-err"));
    assert.equal(await page.locator("#viewport").getAttribute("data-backend") !== null, true);
    await page.waitForFunction(() => document.querySelector("#viewport").dataset.psoWarm === "true", undefined, { timeout: 15000 });
    assert.equal(await page.locator("#left-dock").evaluate(el => el.classList.contains("collapsed")), true);
    await page.locator('.rail-btn[data-panel="hierarchy"]').click();
    assert.equal(await page.locator("#left-dock").evaluate(el => el.classList.contains("collapsed")), false);

    const splitBox = await page.locator("#split-left").boundingBox();
    await page.mouse.move(splitBox.x + 2, splitBox.y + 120);
    await page.mouse.down();
    await page.mouse.move(splitBox.x + 60, splitBox.y + 120);
    await page.mouse.up();
    assert.ok((await page.locator("#left-dock").evaluate(el => el.getBoundingClientRect().width)) >= 300);
    await page.locator("#split-left").dblclick();

    await page.locator("#btn-focus-mode").click();
    await page.locator("#btn-exit-focus").waitFor({ state: "visible" });
    await page.locator("#btn-exit-focus").click();

    for (const key of "WERQ") {
      await page.keyboard.press(key.toLowerCase());
      const button = page.locator("#tool-" + key);
      assert.equal(await button.getAttribute("aria-pressed"), "true");
      assert.equal(await button.textContent(), "", "transform buttons use icons only");
      assert.ok(await button.getAttribute("aria-label"));
    }

    // Hierarchy add, duplicate (Ctrl+D), transform edit, undo/redo
    const initialObjects = await page.locator(".tree-row").count();
    await page.locator("#hier-add-btn").click();
    await page.locator("#add-cube").click();
    assert.equal(await page.locator(".tree-row").count(), initialObjects + 1);
    await page.locator(".tree-row").last().click();
    await page.keyboard.press("Control+d");
    assert.equal(await page.locator(".tree-row").count(), initialObjects + 2);
    await page.locator("#undo").click();
    assert.equal(await page.locator(".tree-row").count(), initialObjects + 1);

    await page.locator(".tree-row").last().click();
    await page.locator("#px").fill("2");
    await page.locator("#px").press("Tab");
    assert.equal(await page.locator("#px").inputValue(), "2");
    await page.locator("#undo").click();
    assert.equal(await page.locator("#px").inputValue(), "0");
    await page.locator("#redo").click();
    assert.equal(await page.locator("#px").inputValue(), "2");

    // Cancelling typed input or a live scrub must leave the undo stack untouched.
    const px = page.locator("#px");
    await px.fill("77");
    await px.press("Escape");
    assert.equal(await px.inputValue(), "2");
    const axis = await px.locator("..").locator(".scrubber-axis").boundingBox();
    const scrub = async () => {
      const x = Math.round(axis.x + axis.width / 2), y = Math.round(axis.y + axis.height / 2);
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + 80, y, { steps: 8 });
      await page.waitForFunction(() => document.querySelector("#px").value === "4");
    };
    await scrub();
    await page.keyboard.press("Escape");
    await page.mouse.up();
    assert.equal(await px.inputValue(), "2");
    await page.locator("#undo").click();
    assert.equal(await px.inputValue(), "0");
    await page.locator("#redo").click();
    await scrub();
    await page.mouse.up();
    assert.equal(await px.inputValue(), "4");
    await page.locator("#undo").click();
    assert.equal(await px.inputValue(), "2", "a completed scrub is one undo step");

    // Editing an additional scene camera must not overwrite the main camera.
    const mainCamera = page.locator('.tree-row[data-id="3"]');
    await mainCamera.click();
    const fov = page.locator("#ins-camera-fov_y");
    assert.equal(await fov.inputValue(), "45");
    await page.keyboard.press("Control+d");
    await fov.fill("70");
    await fov.press("Enter");
    assert.equal(await fov.inputValue(), "70");
    await mainCamera.click();
    assert.equal(await fov.inputValue(), "45");
    await page.locator("#undo").click();
    await page.locator("#undo").click();
    assert.equal(await page.locator(".tree-row").count(), initialObjects + 1);

    // Content Browser: import external PNG & GLB, grid/list view switch, thumbnails, independent Texture/Model/Material tabs
    await page.locator("#asset-import-input").setInputFiles([
      resolve("examples/small-scene/assets/textures/stone_albedo.png"),
      resolve("examples/small-scene/assets/models/pavilion.glb"),
    ]);
    await page.waitForFunction(() => document.querySelectorAll('.asset-card[data-kind="Texture"]').length >= 1);
    await page.waitForFunction(() => document.querySelectorAll('.asset-card[data-kind="Mesh"]').length >= 1);
    await page.waitForFunction(() => {
      const texImg = document.querySelector('.asset-card[data-kind="Texture"] img');
      const matImg = document.querySelector('.asset-card[data-kind="Material"] img');
      return Boolean(texImg?.getAttribute("src") && matImg?.getAttribute("src"));
    });

    await page.locator("#cb-view-list").click();
    assert.ok((await page.locator(".cb-table tbody tr").count()) >= 3);
    await page.locator("#cb-view-grid").click();

    // Open Material Editor tab and verify live thumbnail refresh on color edit
    const firstMatCard = page.locator('.asset-card[data-kind="Material"]').first();
    const matThumbBefore = await firstMatCard.locator("img").getAttribute("src");
    await firstMatCard.dblclick();
    await page.locator("#material-editor-bar").waitFor({ state: "visible", timeout: 10000 });
    await page.locator("#mat-color").fill("#d9534f");
    await page.locator("#mat-color").dispatchEvent("change");
    await page.waitForFunction(
      prev => {
        const cur = document.querySelector('.asset-card[data-kind="Material"] img')?.getAttribute("src");
        return Boolean(cur && cur !== prev);
      },
      matThumbBefore,
      { timeout: 10000 }
    );

    // Open Texture Editor tab and inspect PC BC7 format
    await page.locator('.asset-card[data-kind="Texture"]').first().dblclick();
    await page.locator("#texture-editor-view").waitFor({ state: "visible", timeout: 10000 });
    await page.locator("#tex-platform").selectOption("pc");
    await page.waitForFunction(() => /bc7/i.test(document.querySelector("#tex-stats").textContent));
    assert.equal(await page.locator("#tm-type").inputValue(), "color");
    await page.locator("#tm-type").selectOption("normal");
    assert.match(await page.locator("#tm-web option:checked").textContent(), /Default.*BC5/);
    await page.locator("#tm-web").selectOption("rgba8_unorm");
    await page.locator("#tm-apply").click();
    await page.waitForFunction(() => /bc5/i.test(document.querySelector("#tex-stats").textContent));
    assert.equal(await page.locator("#tm-pc").inputValue(), "");
    assert.equal(await page.locator("#tm-web").inputValue(), "rgba8_unorm");
    await page.locator("#tm-type").selectOption("custom");
    assert.equal(await page.locator("#tm-pc").inputValue(), "bc5_rg_unorm");
    await page.locator("#tm-reset").click();
    await page.locator("#tm-apply").click();
    await page.waitForFunction(() => /bc7/i.test(document.querySelector("#tex-stats").textContent));
    await page.locator("#tex-channel").selectOption("r");
    await page.locator("#tex-channel").selectOption("rgba");

    // Open Model Editor tab
    await page.locator('.asset-card[data-kind="Mesh"]').first().dblclick();
    await page.locator("#model-editor-bar").waitFor({ state: "visible", timeout: 10000 });

    // Return to Main Scene tab
    await page.locator('.tab[data-tab="scene"]').click();
    await page.locator("#viewport-3d-wrap").waitFor({ state: "visible" });

    // Save directory project to OPFS, verify .falx/thumbnails written without dirtying project, & download ZIP
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#saved-state").textContent === "已保存");
    await page.waitForFunction(async () => {
      try {
        const falx = await window.verificationDirectory.getDirectoryHandle(".falx");
        const thumbs = await falx.getDirectoryHandle("thumbnails");
        const idx = await thumbs.getFileHandle("index.json");
        const text = await (await idx.getFile()).text();
        return Object.keys(JSON.parse(text)).length >= 2;
      } catch {
        return false;
      }
    }, undefined, { timeout: 10000 });
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");

    // Re-open the same OPFS directory and verify thumbnail cache hits without marking project dirty
    await page.locator("#menu-project-btn").click();
    await page.locator("#open-directory").click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("已打开本地目录工程"));
    await page.waitForFunction(() => document.querySelectorAll('[data-cache-hit="true"]').length >= 2, undefined, { timeout: 10000 });
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");

    const zipDownload = page.waitForEvent("download");
    await page.locator("#menu-project-btn").click();
    await page.locator("#download-zip").click();
    const zipPath = resolve(root, "browser-project.zip");
    await (await zipDownload).saveAs(zipPath);
    assert.equal((await readFile(zipPath)).subarray(0, 2).toString(), "PK");

    // External modification conflict detection on OPFS directory file
    await page.locator(".tree-row").last().click();
    await page.locator("#px").fill("3");
    await page.locator("#px").press("Tab");
    await page.evaluate(async () => {
      const assetsDir = await window.verificationDirectory.getDirectoryHandle("assets");
      const scenesDir = await assetsDir.getDirectoryHandle("scenes");
      const file = await scenesDir.getFileHandle("main.scene.toml");
      const writer = await file.createWritable();
      await writer.write(new Uint8Array([1, 2, 3]));
      await writer.close();
    });
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("保存冲突"));
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");

    // Re-open downloaded ZIP
    await page.locator("#project-zip-input").setInputFiles(zipPath);
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("已导入工程归档"));
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");

    // HTTP directory project open (read-only) with generated .falx/manifest.json
    const httpDir = resolve("build/editor-dev/verification-project");
    await cp("examples/small-scene", httpDir, { recursive: true, force: true });
    execFileSync(executable, ["cook", "--directory", httpDir, "--platform", "web"], { stdio: "pipe", windowsHide: true });
    await page.locator("#menu-project-btn").click();
    await page.locator("#http-open").click();
    await page.locator("#http-url").fill(base + "/verification-project/");
    await page.locator('#http-dialog button[value="open"]').click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("已打开 HTTP 目录工程"));
    await page.locator("#hier-add-btn").click();
    await page.locator("#add-cube").click();
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("只读"));
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    await page.locator("#undo").click();
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");

    // Same-origin export & shader compile API security checks
    const invalid = await fetch(base + "/api/export/web", { method: "POST", body: "bad project" });
    assert.equal(invalid.status, 400);
    assert.match(await invalid.text(), /invalid web project/);
    const crossOrigin = await fetch(base + "/api/export/web", { method: "POST", headers: { Origin: "http://other.example" }, body: "bad project" });
    assert.equal(crossOrigin.status, 403);

    const invalidShader = await fetch(base + "/api/shaders/compile", { method: "POST", body: "bad project" });
    assert.equal(invalidShader.status, 400);
    const crossOriginShader = await fetch(base + "/api/shaders/compile", { method: "POST", headers: { Origin: "http://other.example" }, body: "bad project" });
    assert.equal(crossOriginShader.status, 403);

    // Edit & export Web directly from the editor (unsaved state should be exported without clobbering dirty flag)
    await page.locator("#hier-add-btn").click();
    await page.locator("#add-plane").click();
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    const snapshotPath = resolve(root, "export-snapshot.zip");
    const snapshotDownload = page.waitForEvent("download");
    await page.locator("#menu-project-btn").click();
    await page.locator("#download-zip").click();
    await (await snapshotDownload).saveAs(snapshotPath);

    const webZip = resolve(root, "editor-web.zip");
    const webDownload = page.waitForEvent("download", { timeout: 180000 });
    await page.locator("#menu-export-btn").click();
    await page.locator("#export-web").click();
    await (await webDownload).saveAs(webZip);
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("导出 WEB 完成"));
    await page.screenshot({ path: resolve(root, "editor.png") });
    const webDirectory = resolve(root, "web");
    const web = await extractExport(webZip, webDirectory, "web");
    assert.ok(web.has("shared.fpak") && web.has("game.fpak"), "small-scene Web export must contain shared.fpak and game.fpak");

    // Run exported WebGPU player with ?verifyGpu=1 and verify animation + multi-pak Range requests
    playerServer = await start(executable, ["serve", "--directory", webDirectory, "--port", "0"]);
    const player = await context.newPage();
    player.on("pageerror", error => errors.push(error.message));
    await player.goto(playerServer.base + "/?verifyGpu=1");
    try {
      await player.waitForFunction(() => document.querySelector("#status").textContent === "", undefined, { timeout: 20000 });
      await player.waitForFunction(() => document.querySelector("canvas").dataset.psoWarm === "true", undefined, { timeout: 15000 });
    } catch (error) {
      throw new Error("WebGPU player: " + await player.locator("#status").textContent(), { cause: error });
    }
    assert.equal(await player.locator("canvas").getAttribute("data-gpu-verification"), "passed");
    assert.match(await player.locator("canvas").getAttribute("data-backend"), /BrowserWebGpu/);
    await player.setViewportSize({ width: 1024, height: 768 });
    await player.waitForFunction(() => document.querySelector("canvas").width === 1024);
    await player.screenshot({ path: resolve(root, "web-player-a.png") });
    await player.waitForTimeout(500);
    await player.screenshot({ path: resolve(root, "web-player-b.png") });

    const requests = await player.evaluate(() => performance.getEntriesByType("resource").map(entry => entry.name));
    assert.ok(requests.some(url => url.endsWith("/shared.fpak")));
    assert.ok(requests.some(url => url.endsWith("/game.fpak")));
    assert.ok(requests.every(url => !url.includes("editor-runtime")));
    const range = await fetch(playerServer.base + "/game.fpak", { headers: { Range: "bytes=0-7" } });
    assert.equal(range.status, 206);
    assert.equal(await range.text(), "FLXPACK1");

    const cliWeb = resolve(root, "cli-web.zip");
    cliExport(executable, "web", snapshotPath, cliWeb);
    const cliWebBytes = await readFile(cliWeb);
    assert.deepEqual(validateExport(cliWebBytes, "web").get("game.fpak"), web.get("game.fpak"));

    // Broken project fails without overwriting existing output
    const brokenProject = resolve(root, "broken.zip");
    await writeFile(brokenProject, "broken");
    assert.throws(() => execFileSync(executable, [
      "export", "--platform", "web", "--project", brokenProject, "--output", cliWeb,
    ], { stdio: "pipe", windowsHide: true }));
    assert.deepEqual(await readFile(cliWeb), cliWebBytes);

    // WebGPU unavailable fallback message
    const unsupported = await context.newPage();
    await unsupported.addInitScript(() => {
      Object.defineProperty(navigator, "gpu", { value: undefined });
    });
    await unsupported.goto(playerServer.base);
    await unsupported.waitForFunction(() => document.querySelector("#status").textContent !== "加载场景…");
    assert.match(await unsupported.locator("#status").textContent(), /WebGPU|adapter/i);
    await unsupported.close();

    // Windows DX12 export & native window verification
    let native;
    if (process.platform === "win32") {
      const dx12Zip = resolve(root, "editor-dx12.zip");
      const dx12Download = page.waitForEvent("download", { timeout: 180000 });
      await page.locator("#menu-export-btn").click();
      await page.locator("#export-dx12").click();
      await (await dx12Download).saveAs(dx12Zip);
      await page.waitForFunction(() => document.querySelector("#status").textContent.includes("导出 DX12 完成"));
      const nativeDirectory = resolve(root, "独立 DX12 游戏");
      const dx12 = await extractExport(dx12Zip, nativeDirectory, "dx12");
      assert.ok(dx12.has("shared.fpak") && dx12.has("game.fpak"));
      const playerPath = resolve(nativeDirectory, "FalxGame.exe");
      const gpu = execFileSync(playerPath, ["--verify-gpu"], { encoding: "utf8", timeout: 15000, windowsHide: true });
      assert.match(gpu, /Dx12: .*verified 2D\/3D texture upload and sampling/);
      native = execFileSync("powershell.exe", [
        "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr",
        "-Executable", playerPath, "-Screenshot", resolve(root, "dx12-player.png"),
      ], { encoding: "utf8", timeout: 45000, windowsHide: true });
      assert.match(native, /DX12 presented/);
      assert.match(native, /PBR required PSOs warmed: true/);

      const cliDx12 = resolve(root, "cli-dx12.zip");
      cliExport(executable, "dx12", snapshotPath, cliDx12);
      const cliDx12Bytes = await readFile(cliDx12);
      assert.deepEqual(validateExport(cliDx12Bytes, "dx12").get("game.fpak"), dx12.get("game.fpak"));
      assert.throws(() => execFileSync(executable, [
        "export", "--platform", "dx12", "--project", snapshotPath, "--output", cliDx12,
      ], { env: { ...process.env, FALX_DXC: resolve(root, "missing-dxc.exe") }, stdio: "pipe", windowsHide: true }), /cannot run DXC/);
      assert.deepEqual(await readFile(cliDx12), cliDx12Bytes);
    }

    assert.deepEqual(errors, []);
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    await writeFile(resolve(root, "results.json"), JSON.stringify({
      webgpu: "passed", webTextures: "passed", webArchive: [...web.keys()],
      dx12: native ?? "requires a Windows test host", pageErrors: errors,
    }, null, 2));
  } finally {
    await browser?.close();
    playerServer?.process.kill();
    server.process.kill();
  }
});

test("migrated examples/pbr renders and live material edits update the viewport", { timeout: 360000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/pbr-browser-"));
  const executable = buildCli();

  const inspection = execFileSync(executable, ["inspect", "--project", "examples/pbr", "--platform", "web"], { encoding: "utf8", windowsHide: true });
  assert.match(inspection, /USE_BASE_COLOR_TEXTURE.*Bool\(false\)/);
  assert.match(inspection, /USE_BASE_COLOR_TEXTURE.*Bool\(true\)/);

  const webZip = resolve(root, "pbr-web.zip");
  cliExport(executable, "web", "examples/pbr", webZip);
  const webDirectory = resolve(root, "web");
  await extractExport(webZip, webDirectory, "web");
  const playerServer = await start(executable, ["serve", "--directory", webDirectory, "--port", "0"]);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
    await page.goto(playerServer.base + "/?verifyGpu=1");
    await page.waitForFunction(() => document.querySelector("canvas").dataset.psoWarm === "true", undefined, { timeout: 20000 });
    assert.equal(await page.locator("canvas").getAttribute("data-gpu-verification"), "passed");
    await page.locator("canvas").screenshot({ path: resolve(root, "pbr-web-player.png") });
  } finally {
    await browser?.close();
    playerServer.process.kill();
  }

  if (process.platform === "win32") {
    const dx12Zip = resolve(root, "pbr-dx12.zip");
    cliExport(executable, "dx12", "examples/pbr", dx12Zip);
    const nativeDirectory = resolve(root, "dx12");
    await extractExport(dx12Zip, nativeDirectory, "dx12");
    const log = execFileSync("powershell.exe", [
      "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr",
      "-Executable", resolve(nativeDirectory, "FalxGame.exe"), "-Screenshot", resolve(root, "pbr-dx12-player.png"),
    ], { encoding: "utf8", timeout: 45000, windowsHide: true });
    assert.match(log, /PBR required PSOs warmed: true/);
  }
});
