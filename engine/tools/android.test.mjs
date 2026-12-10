import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdir, mkdtemp, readFile } from "node:fs/promises";
import { existsSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { chromium } from "playwright";

function run(executable, args, options = {}) {
  return execFileSync(executable, args, { encoding: "utf8", windowsHide: true, timeout: 180000, ...options });
}

function sdkTools() {
  const sdk = [process.env.ANDROID_HOME, process.env.ANDROID_SDK_ROOT,
    process.env.LOCALAPPDATA && join(process.env.LOCALAPPDATA, "Android", "Sdk")]
    .find(path => path && existsSync(path));
  assert.ok(sdk, "Android SDK is required for APK verification");
  const versions = readdirSync(join(sdk, "build-tools"), { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .map(entry => join(sdk, "build-tools", entry.name))
    .filter(path => existsSync(join(path, "lib", "apksigner.jar")))
    .sort((a, b) => a.localeCompare(b, "en", { numeric: true }));
  assert.ok(versions.length, "Android SDK Build-Tools are required");
  return versions.at(-1);
}

function apkEntries(apk) {
  const end = apk.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
  assert.ok(end >= 0, "APK central directory");
  const entries = new Map();
  let cursor = apk.readUInt32LE(end + 16);
  const count = apk.readUInt16LE(end + 10);
  for (let i = 0; i < count; i++) {
    assert.equal(apk.readUInt32LE(cursor), 0x02014b50);
    const nameLength = apk.readUInt16LE(cursor + 28);
    const name = apk.subarray(cursor + 46, cursor + 46 + nameLength).toString("utf8");
    const local = apk.readUInt32LE(cursor + 42);
    assert.equal(apk.readUInt32LE(local), 0x04034b50);
    const start = local + 30 + apk.readUInt16LE(local + 26) + apk.readUInt16LE(local + 28);
    const size = apk.readUInt32LE(cursor + 20);
    entries.set(name, {
      method: apk.readUInt16LE(cursor + 10),
      start,
      bytes: apk.subarray(start, start + size),
    });
    cursor += 46 + nameLength + apk.readUInt16LE(cursor + 30) + apk.readUInt16LE(cursor + 32);
  }
  assert.equal(cursor, end);
  return entries;
}

function checkApk(apk) {
  const entries = apkEntries(apk);
  assert.ok(entries.has("AndroidManifest.xml"));
  assert.ok([...entries.keys()].every(name => !name.endsWith(".wgsl")));
  const scene = entries.get("assets/game.fpak");
  assert.equal(scene.method, 0);
  assert.equal(scene.bytes.subarray(0, 8).toString(), "FLXPACK1");
  assert.equal(scene.bytes.readUInt32LE(12), 3);
  const library = entries.get("lib/arm64-v8a/libfalx_android.so");
  assert.equal(library.method, 0);
  assert.equal(library.start % 16384, 0);
  const elf = library.bytes;
  assert.equal(elf.readUInt32LE(0), 0x464c457f);
  assert.equal(elf[4], 2);
  assert.equal(elf.readUInt16LE(16), 3);
  assert.equal(elf.readUInt16LE(18), 183);
  assert.ok(elf.includes(Buffer.from("ANativeActivity_onCreate\0")));
  const offset = Number(elf.readBigUInt64LE(32));
  const size = elf.readUInt16LE(54);
  const count = elf.readUInt16LE(56);
  const alignment = [];
  for (let index = 0; index < count; index++) {
    const header = offset + index * size;
    if (elf.readUInt32LE(header) === 1) alignment.push(Number(elf.readBigUInt64LE(header + 48)));
  }
  assert.ok(alignment.length && alignment.every(value => value >= 16384));
  const spirvHeader = Buffer.from([3, 2, 35, 7, 0, 0, 1, 0]);
  const vertex = elf.indexOf(spirvHeader);
  assert.ok(vertex >= 0 && elf.indexOf(spirvHeader, vertex + 8) >= 0, "two embedded SPIR-V stages");
  return scene.bytes;
}

async function editorServer(executable) {
  const process = spawn(executable, ["editor", "--port", "0"], {
    windowsHide: true, stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "", stderr = "";
  process.stderr.on("data", chunk => { stderr += chunk; });
  try {
    const url = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("Editor startup timed out: " + stderr)), 120000);
      timer.unref();
      process.once("error", error => { clearTimeout(timer); reject(error); });
      process.once("exit", code => { clearTimeout(timer); reject(new Error("Editor exited " + code + ": " + stderr)); });
      process.stdout.on("data", chunk => {
        stdout += chunk;
        const match = stdout.match(/http:\/\/127\.0\.0\.1:\d+/);
        if (match) { clearTimeout(timer); resolve(match[0]); }
      });
    });
    return { process, url };
  } catch (error) {
    process.kill();
    throw error;
  }
}

test("CLI and editor export the same signed ARM64 Vulkan APK", { timeout: 360000 }, async () => {
  await mkdir("build/verification/android", { recursive: true });
  const root = await mkdtemp("build/verification/android/export-");
  const target = process.env.FALX_TEST_TARGET_DIR || "target/gfx-cli";
  run("cargo", ["build", "--locked", "--quiet", "-p", "falx-cli", "--target-dir", target], { stdio: "inherit" });
  const executable = resolve(target, "debug/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
  const tools = sdkTools();
  const aapt2 = join(tools, process.platform === "win32" ? "aapt2.exe" : "aapt2");
  const zipalign = join(tools, process.platform === "win32" ? "zipalign.exe" : "zipalign");
  const apksigner = join(tools, "lib", "apksigner.jar");
  const server = await editorServer(executable);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ acceptDownloads: true });
    await page.goto(server.url);
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log.error"));
    assert.equal(await page.locator("#loading").isHidden(), true, await page.locator("#loading").textContent());
    await page.locator("#add-cube").click();
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    const snapshot = join(root, "project.falx");
    const snapshotDownload = page.waitForEvent("download");
    await page.locator("#download-project").click();
    await (await snapshotDownload).saveAs(snapshot);

    const downloadEvent = page.waitForEvent("download", { timeout: 180000 });
    const responseEvent = page.waitForResponse(response => response.url().endsWith("/api/export/android"), { timeout: 180000 });
    await page.locator("#export-android").click();
    const response = await responseEvent;
    assert.equal(response.status(), 200, response.ok() ? undefined : await response.text());
    assert.equal(response.headers()["content-type"], "application/vnd.android.package-archive");
    const download = await downloadEvent;
    assert.match(download.suggestedFilename(), /\.apk$/);
    const browserPath = join(root, "editor.apk");
    await download.saveAs(browserPath);

    const cliPath = join(root, "cli.apk");
    const args = ["export", "--platform", "android", "--project", snapshot, "--output", cliPath];
    run(executable, args, { stdio: "inherit" });
    const cliBytes = await readFile(cliPath);
    assert.deepEqual(checkApk(cliBytes), checkApk(await readFile(browserPath)));
    const certificates = [cliPath, browserPath].map(path => {
      run(zipalign, ["-c", "-P", "16", "4", path]);
      const info = run(aapt2, ["dump", "badging", path]);
      assert.match(info, /launchable-activity: name='android\.app\.NativeActivity'/);
      assert.match(info, /native-code: 'arm64-v8a'/);
      assert.match(info, /minSdkVersion:'24'/);
      assert.match(info, /application-label:'MyGame'/);
      const verification = run("java", ["-jar", apksigner, "verify", "--verbose", "--print-certs", path]);
      assert.match(verification, /Verified using v2 scheme.*true/);
      return verification.match(/certificate SHA-256 digest: (\w+)/)?.[1];
    });
    assert.ok(certificates[0]);
    assert.equal(certificates[0], certificates[1]);

    assert.throws(() => run(executable, args, {
      env: { ...process.env, ANDROID_NDK_HOME: resolve(root, "missing-ndk") },
    }), /Android NDK linker missing/);
    assert.deepEqual(await readFile(cliPath), cliBytes);
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    console.log("Verified APKs in " + root);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});
