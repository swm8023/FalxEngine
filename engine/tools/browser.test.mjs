import test from "node:test";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { mkdir, readFile, writeFile, copyFile, cp, mkdtemp } from "node:fs/promises";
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

test("local editor exports standalone WebGPU and native DX12 games", { timeout: 360000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/gfx-browser-");
  const targetDir = process.env.FALX_TEST_TARGET_DIR || "target/gfx-cli";
  execFileSync("cargo", ["build", "--locked", "--quiet", "-p", "falx-cli", "--target-dir", targetDir], { stdio: "inherit" });
  const executable = resolve(targetDir, "debug/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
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
    // Exercise real browser file handles through OPFS. OS directory authorization remains a manual check.
    await page.addInitScript(() => {
      window.showDirectoryPicker = async () => {
        const root = await navigator.storage.getDirectory();
        window.verificationDirectory = await root.getDirectoryHandle("falx-browser-verification", { create: true });
        return window.verificationDirectory;
      };
    });
    await page.goto(base);
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log.error"));
    assert.equal(await page.locator("#loading").isHidden(), true, await page.locator("#loading").textContent());
    assert.match(await page.locator("canvas").getAttribute("data-backend"), /BrowserWebGpu/);
    await page.locator("#add-cube").click();
    assert.equal(await page.locator(".object").count(), 3);
    await page.locator('.object[data-id="3"]').click();
    await page.locator("#px").fill("2");
    await page.locator("#px").press("Tab");
    assert.equal(await page.locator("#px").inputValue(), "2");
    await page.locator("#material-color").evaluate(input => {
      input.value = "#ee9855";
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
    assert.equal(await page.locator("#material-color").inputValue(), "#ee9855");
    await page.locator("#undo").click();
    assert.equal(await page.locator("#material-color").inputValue(), "#cc7a40");
    await page.locator("#redo").click();
    assert.equal(await page.locator("#material-color").inputValue(), "#ee9855");
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#saved-state").textContent === "已保存");
    const sourceDownload = page.waitForEvent("download");
    await page.locator("#download-project").click();
    const sourcePath = "build/verification/browser-project.falx";
    await (await sourceDownload).saveAs(sourcePath);
    assert.equal((await readFile(sourcePath)).subarray(0, 8).toString(), "FLXPRJ01");
    await page.locator("#px").fill("3");
    await page.locator("#px").press("Tab");
    await page.evaluate(async () => {
      const file = await window.verificationDirectory.getFileHandle("project.falx");
      const writer = await file.createWritable();
      await writer.write(new Uint8Array([1, 2, 3]));
      await writer.close();
    });
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("保存冲突"));
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    assert.equal(await page.evaluate(async () => (await (await window.verificationDirectory.getFileHandle("project.falx")).getFile()).size), 3);
    const chooser = page.waitForEvent("filechooser");
    await page.locator("#open-file").click();
    await (await chooser).setFiles(sourcePath);
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("已打开工程"));
    assert.equal(await page.locator(".object").count(), 3);
    await page.locator('.object[data-id="3"]').click();
    assert.equal(await page.locator("#px").inputValue(), "2");
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");
    await mkdir("dist/editor/verification-project", { recursive: true });
    await copyFile(sourcePath, "dist/editor/verification-project/project.falx");
    await page.locator("#http-open").click();
    await page.locator("#http-url").fill(base + "/verification-project/");
    await page.locator('#http-dialog button[value="open"]').click();
    await page.waitForFunction(() => document.querySelector("#storage-name").textContent.includes("verification-project"));
    await page.locator("#add-cube").click();
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("只读"));
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    await page.locator("#undo").click();
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");
    await page.locator("#clear-log").click();

    const invalid = await fetch(base + "/api/export/web", { method: "POST", body: "bad project" });
    assert.equal(invalid.status, 400);
    assert.match(await invalid.text(), /invalid web project/);
    const crossOrigin = await fetch(base + "/api/export/web", { method: "POST", headers: { Origin: "http://other.example" }, body: "bad project" });
    assert.equal(crossOrigin.status, 403);
    await page.locator("#add-plane").click();
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    const snapshotPath = root + "/export-snapshot.falx";
    const snapshotDownload = page.waitForEvent("download");
    await page.locator("#download-project").click();
    await (await snapshotDownload).saveAs(snapshotPath);

    const webZip = root + "/editor-web.zip";
    const webDownload = page.waitForEvent("download", { timeout: 180000 });
    await page.locator("#export-web").click();
    await (await webDownload).saveAs(webZip);
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("Web 包已导出"));
    await page.screenshot({ path: root + "/editor.png" });
    const webDirectory = resolve(root, "web");
    const web = await extractExport(webZip, webDirectory, "web");

    playerServer = await start(executable, ["serve", "--directory", webDirectory, "--port", "0"]);
    const player = await context.newPage();
    player.on("pageerror", error => errors.push(error.message));
    await player.goto(playerServer.base + "/?verifyGpu=1");
    try {
      await player.waitForFunction(() => document.querySelector("#status").textContent === "");
    } catch (error) {
      throw new Error("WebGPU player: " + await player.locator("#status").textContent(), { cause: error });
    }
    assert.equal(await player.locator("canvas").getAttribute("data-gpu-verification"), "passed");
    assert.match(await player.locator("canvas").getAttribute("data-backend"), /BrowserWebGpu/);
    await player.setViewportSize({ width: 1024, height: 768 });
    await player.waitForFunction(() => document.querySelector("canvas").width === 1024);
    await player.screenshot({ path: root + "/web-player.png" });
    const requests = await player.evaluate(() => performance.getEntriesByType("resource").map(entry => entry.name));
    assert.ok(requests.some(url => url.endsWith("/game.fpak")));
    assert.ok(requests.every(url => !url.includes("editor-runtime")));
    const range = await fetch(playerServer.base + "/game.fpak", { headers: { Range: "bytes=0-7" } });
    assert.equal(range.status, 206);
    assert.equal(await range.text(), "FLXPACK1");
    const cliWeb = root + "/cli-web.zip";
    cliExport(executable, "web", snapshotPath, cliWeb);
    const cliWebBytes = await readFile(cliWeb);
    assert.deepEqual(validateExport(cliWebBytes, "web").get("game.fpak"), web.get("game.fpak"));
    const brokenProject = root + "/broken.falx";
    await writeFile(brokenProject, "broken");
    assert.throws(() => execFileSync(executable, [
      "export", "--platform", "web", "--project", brokenProject, "--output", cliWeb,
    ], { stdio: "pipe", windowsHide: true }), /project/i);
    assert.deepEqual(await readFile(cliWeb), cliWebBytes);

    const unsupported = await context.newPage();
    await unsupported.addInitScript(() => {
      Object.defineProperty(navigator, "gpu", { value: undefined });
    });
    await unsupported.goto(playerServer.base);
    await unsupported.waitForFunction(() => document.querySelector("#status").textContent !== "加载场景…");
    assert.match(await unsupported.locator("#status").textContent(), /WebGPU|adapter/i);
    await unsupported.close();

    let native;
    if (process.platform === "win32") {
      const dx12Zip = root + "/editor-dx12.zip";
      const dx12Download = page.waitForEvent("download", { timeout: 180000 });
      await page.locator("#export-dx12").click();
      await (await dx12Download).saveAs(dx12Zip);
      await page.waitForFunction(() => document.querySelector("#status").textContent.includes("DX12 包已导出"));
      const nativeDirectory = resolve(root, "独立 DX12 游戏");
      const dx12 = await extractExport(dx12Zip, nativeDirectory, "dx12");
      const playerPath = resolve(nativeDirectory, "FalxGame.exe");
      const gpu = execFileSync(playerPath, ["--verify-gpu"], { encoding: "utf8", timeout: 15000, windowsHide: true });
      assert.match(gpu, /Dx12: .*verified 2D\/3D texture upload and sampling/);
      native = execFileSync("powershell.exe", [
        "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"),
        "-Executable", playerPath, "-Screenshot", resolve(root, "dx12-player.png"),
      ], { encoding: "utf8", timeout: 45000, windowsHide: true });
      assert.match(native, /DX12 presented/);
      const cliDx12 = root + "/cli-dx12.zip";
      cliExport(executable, "dx12", snapshotPath, cliDx12);
      const cliDx12Bytes = await readFile(cliDx12);
      assert.deepEqual(validateExport(cliDx12Bytes, "dx12").get("game.fpak"), dx12.get("game.fpak"));
      assert.deepEqual(dx12.get("game.fpak").subarray(16), web.get("game.fpak").subarray(16));
      assert.throws(() => execFileSync(executable, [
        "export", "--platform", "dx12", "--project", snapshotPath, "--output", cliDx12,
      ], { env: { ...process.env, FALX_DXC: resolve(root, "missing-dxc.exe") }, stdio: "pipe", windowsHide: true }), /cannot run DXC/);
      assert.deepEqual(await readFile(cliDx12), cliDx12Bytes);
    }
    assert.deepEqual(errors, []);
    assert.equal(await page.locator(".log.error").count(), 0);
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    await writeFile(root + "/results.json", JSON.stringify({
      webgpu: "passed", webTextures: "passed", webArchive: [...web.keys()],
      dx12: native ?? "requires a Windows test host", pageErrors: errors,
    }, null, 2));
  } finally {
    await browser?.close();
    playerServer?.process.kill();
    server.process.kill();
  }
});

test("text materials render in the editor and exported PBR players", { timeout: 480000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/pbr-browser-"));
  const targetDir = process.env.FALX_TEST_TARGET_DIR || "target/gfx-cli";
  execFileSync("cargo", ["build", "--locked", "--quiet", "-p", "falx-cli", "--target-dir", targetDir], { stdio: "inherit" });
  const executable = resolve(targetDir, "debug/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
  const authoring = resolve(root, "source");
  await cp("examples/pbr", authoring, { recursive: true });
  const project = resolve(root, "pbr.falx");
  const pack = () => execFileSync(executable, ["pack", "--directory", authoring, "--output", project], { stdio: "pipe", windowsHide: true });
  pack();
  const inspection = execFileSync(executable, ["inspect", "--project", project], { encoding: "utf8", windowsHide: true });
  assert.match(inspection, /USE_BASE_COLOR_TEXTURE.*Bool\(false\)/);
  assert.match(inspection, /USE_BASE_COLOR_TEXTURE.*Bool\(true\)/);
  const server = await start(executable, ["editor", "--port", "0"]);
  let browser, playerServer;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const context = await browser.newContext({ acceptDownloads: true, viewport: { width: 1440, height: 900 } });
    const editor = await context.newPage();
    await editor.goto(server.base);
    await editor.locator("#loading").waitFor({ state: "hidden", timeout: 30000 });
    const canvas = editor.locator("#viewport");
    const open = async () => {
      await editor.locator("#project-file").setInputFiles(project);
      try {
        await editor.waitForFunction(() => document.querySelector("#viewport").dataset.psoWarm === "true", undefined, { timeout: 10000 });
      } catch (error) {
        throw new Error("PBR preview: " + await editor.locator("#status").textContent(), { cause: error });
      }
    };
    await open();
    const before = await canvas.screenshot({ path: resolve(root, "editor-polished.png") });
    const material = resolve(authoring, "materials/polished-copper.material.toml");
    await writeFile(material, (await readFile(material, "utf8")).replace("roughness = 0.15", "roughness = 0.7"));
    pack();
    await editor.reload();
    await editor.locator("#loading").waitFor({ state: "hidden", timeout: 30000 });
    await open();
    const after = await canvas.screenshot({ path: resolve(root, "editor-rough.png") });
    assert.notDeepEqual(after, before, "changing only roughness must change the rendered image");

    const webZip = resolve(root, "pbr-web.zip");
    const download = editor.waitForEvent("download", { timeout: 180000 });
    await editor.locator("#export-web").click();
    await (await download).saveAs(webZip);
    const webDirectory = resolve(root, "web");
    await extractExport(webZip, webDirectory, "web");
    playerServer = await start(executable, ["serve", "--directory", webDirectory, "--port", "0"]);
    const player = await context.newPage();
    await player.goto(playerServer.base + "/?verifyGpu=1");
    try {
      await player.waitForFunction(() => document.querySelector("canvas").dataset.psoWarm === "true", undefined, { timeout: 15000 });
    } catch (error) {
      throw new Error("PBR Web player: " + await player.locator("#status").textContent(), { cause: error });
    }
    assert.equal(await player.locator("canvas").getAttribute("data-gpu-verification"), "passed");
    await player.locator("canvas").screenshot({ path: resolve(root, "web-player.png") });

    if (process.platform === "win32") {
      const dx12Zip = resolve(root, "pbr-dx12.zip");
      cliExport(executable, "dx12", project, dx12Zip);
      const nativeDirectory = resolve(root, "dx12");
      await extractExport(dx12Zip, nativeDirectory, "dx12");
      const playerPath = resolve(nativeDirectory, "FalxGame.exe");
      const log = execFileSync("powershell.exe", [
        "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr",
        "-Executable", playerPath, "-Screenshot", resolve(root, "dx12-player.png"),
      ], { encoding: "utf8", timeout: 45000, windowsHide: true });
      assert.match(log, /PBR required PSOs warmed: true/);
      await writeFile(resolve(root, "dx12.log"), log);
    }
  } finally {
    await browser?.close();
    playerServer?.process.kill();
    server.process.kill();
  }
});
