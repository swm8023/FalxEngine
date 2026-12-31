import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { buildCli } from "./test-cli.mjs";
import { cp, mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { existsSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { zstdDecompressSync } from "node:zlib";
import { chromium } from "playwright";
import { buildExtraMs } from "./zip-test-utils.mjs";

function pakV3Entries(pak) {
  const pathCount = pak.readUInt32LE(16);
  const entryCount = pak.readUInt32LE(20);
  let cursor = 28;
  for (let i = 0; i < pathCount; i++) {
    const len = pak.readUInt32LE(cursor);
    cursor += 4 + len + 16;
  }
  const entries = [];
  for (let i = 0; i < entryCount; i++) {
    const uid = pak.toString("hex", cursor, cursor + 16);
    const offset = Number(pak.readBigUInt64LE(cursor + 20));
    const length = Number(pak.readBigUInt64LE(cursor + 28));
    const depCount = pak.readUInt32LE(cursor + 68);
    const dependencies = Array.from({ length: depCount }, (_, n) =>
      pak.toString("hex", cursor + 72 + n * 16, cursor + 88 + n * 16));
    cursor += 72 + depCount * 16;
    const raw = pak.subarray(offset, offset + length);
    const data = raw.toString("ascii", 0, 8) === "FLXZ0001" ? zstdDecompressSync(raw.subarray(16)) : raw;
    entries.push([uid, { data, dependencies }]);
  }
  return entries;
}

// Follow the boot scene's dependencies. A v8 scene alone cannot start a player
// if its Release map or resident Cell is missing or belongs to another target.
function checkSmallSceneMap(paks, scene) {
  const entries = new Map([...paks.values()].flatMap(pakV3Entries));
  const sceneId = scene.replaceAll("-", "");
  const { data, dependencies } = entries.get(sceneId);
  assert.equal(data.toString("ascii", 0, 8), "FLXSCN03");
  assert.equal(data.readUInt32LE(8), 8);
  assert.equal(dependencies.length, 1);
  const { data: entry, dependencies: cells } = entries.get(dependencies[0]);
  assert.equal(entry.toString("ascii", 0, 8), "FLXWLD01");
  assert.equal(entry.readUInt32LE(8), 8);
  assert.equal(entry.toString("utf8", 52, 52 + entry.readUInt32LE(48)), "android");
  let pos = 52 + entry.readUInt32LE(48);
  pos += 4 + entry.readUInt32LE(pos); // revision
  assert.equal(entry[pos++], 2, "Release map");
  const hierarchy = entry.toString("hex", pos, pos + 16);
  pos += 16;
  assert.equal(entry.readUInt32LE(pos), 2, "hierarchy and one resident Cell");
  pos += 4;
  const hashes = new Map();
  for (let i = 0; i < 2; i++, pos += 80) {
    hashes.set(entry.toString("hex", pos, pos + 16), entry.toString("ascii", pos + 16, pos + 80));
  }
  assert.ok(hashes.delete(hierarchy));
  assert.deepEqual(cells, [...hashes.keys()]);
  const { data: cell } = entries.get(cells[0]);
  assert.equal(cell.toString("ascii", 0, 8), "FLXCEL01");
  assert.equal(cell.readUInt32LE(8), 8);
  assert.equal(cell.toString("hex", 52, 68), sceneId);
  assert.equal(cell.toString("hex", 68, 84), cells[0]);
  assert.equal(createHash("sha256").update(cell).digest("hex"), hashes.get(cells[0]));
  return data;
}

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

function checkApk(apk, expectTaa = false) {
  const entries = apkEntries(apk);
  assert.ok(entries.has("AndroidManifest.xml"));
  const notices = entries.get("assets/THIRD-PARTY-NOTICES.txt");
  assert.ok(notices, "APK must include the runtime license notices");
  assert.equal(notices.method, 0);
  assert.match(notices.bytes.toString("utf8"), /Permission is hereby granted/);
  assert.ok([...entries.keys()].every(name => !name.endsWith(".wgsl")));
  const paksManifest = entries.get("assets/paks.json");
  assert.ok(paksManifest, "APK must include assets/paks.json");
  assert.equal(paksManifest.method, 0);
  const bootManifest = entries.get("assets/boot.json");
  assert.ok(bootManifest, "APK must include assets/boot.json");
  assert.equal(bootManifest.method, 0);
  const bootJson = JSON.parse(bootManifest.bytes.toString("utf8"));
  assert.equal(bootJson.version, 2);
  assert.ok(!("default_game_mode" in bootJson || "default_ui" in bootJson), "bindings belong to entities");
  assert.ok(typeof bootJson.entry_scene === "string" && bootJson.entry_scene.length > 0, "assets/boot.json must declare entry_scene");
  const pakNames = JSON.parse(paksManifest.bytes.toString("utf8"));
  assert.ok(Array.isArray(pakNames) && pakNames.length >= 1);
  const pakBytes = new Map();
  for (const name of pakNames) {
    const entry = entries.get("assets/" + name);
    assert.ok(entry, "missing APK asset " + name);
    assert.equal(entry.method, 0);
    assert.equal(entry.bytes.subarray(0, 8).toString(), "FLXPACK1");
    assert.equal(entry.bytes.readUInt32LE(8), 3, `${name} must be .fpak v3`);
    assert.equal(entry.bytes.readUInt32LE(12), 3, `${name} must target Android`);
    pakBytes.set(name, entry.bytes);
  }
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
  assert.ok(elf.includes(Buffer.from("FLXSHD02")), "embedded FLXSHD02 shader library");
  const spirvMagic = Buffer.from([0x03, 0x02, 0x23, 0x07]);
  const firstStage = elf.indexOf(spirvMagic);
  assert.ok(firstStage >= 0 && elf.indexOf(spirvMagic, firstStage + spirvMagic.length) >= 0, "embedded SPIR-V stages");
  const scene = checkSmallSceneMap(pakBytes, bootJson.entry_scene);
  if (expectTaa) assert.ok(scene.includes(Buffer.from('"taa":true')), "the exported scene must preserve TAA");
  return pakBytes;
}

async function editorServer(executable, projectDir) {
  const process = spawn(executable, ["editor", "--project", projectDir, "--port", "0"], {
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
        const match = stdout.match(/http:\/\/(?:127\.0\.0\.1|localhost):\d+/);
        if (match) { clearTimeout(timer); resolve(match[0]); }
      });
    });
    return { process, url };
  } catch (error) {
    process.kill();
    throw error;
  }
}

test("CLI and editor export signed 16 KiB-aligned ARM64 Vulkan APKs including multi-fpak small-scene", { timeout: 360000 + 3 * buildExtraMs }, async () => {
  await mkdir("build/verification/android", { recursive: true });
  const root = await mkdtemp("build/verification/android/export-");
  const executable = buildCli();
  const tools = sdkTools();
  const aapt2 = join(tools, process.platform === "win32" ? "aapt2.exe" : "aapt2");
  const zipalign = join(tools, process.platform === "win32" ? "zipalign.exe" : "zipalign");
  const apksigner = join(tools, "lib", "apksigner.jar");
  const tempProject = join(root, "small-scene-edit");
  await cp("examples/small-scene", tempProject, { recursive: true, force: true });
  await rm(join(tempProject, ".falx"), { recursive: true, force: true });
  const server = await editorServer(executable, tempProject);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ acceptDownloads: true });
    await page.goto(server.url);
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log-err"));
    assert.equal(await page.locator("#loading").isHidden(), true, await page.locator("#loading").textContent());
    const rows = page.locator('.tree-row[data-loaded="true"]');
    await rows.first().waitFor();
    const initial = await rows.count();
    await page.locator("#hier-add-btn").click();
    await page.locator("#add-cube").click();
    await rows.nth(initial).waitFor();
    await page.locator("#menu-settings-btn").click();
    await page.locator("#render-settings").click();
    await page.locator("#pp-taa").check();
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#saved-state")?.textContent === "已保存", undefined, { timeout: 15000 });
    const snapshot = join(root, "project.zip");
    const snapshotDownload = page.waitForEvent("download");
    await page.locator("#menu-project-btn").click();
    await page.locator("#download-zip").click();
    await (await snapshotDownload).saveAs(snapshot);

    const downloadEvent = page.waitForEvent("download", { timeout: 180000 + buildExtraMs });
    const responseEvent = page.waitForResponse(response => response.url().endsWith("/api/export/android"), { timeout: 180000 + buildExtraMs });
    await page.locator("#menu-export-btn").click();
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
    run(executable, args, { stdio: "inherit", timeout: 180000 + buildExtraMs });
    const cliBytes = await readFile(cliPath);
    const cliPaks = checkApk(cliBytes, true);
    assert.deepEqual(cliPaks, checkApk(await readFile(browserPath), true));

    // Also export examples/small-scene directly as a multi-.fpak ASTC Android APK
    const smallApkPath = join(root, "small-scene.apk");
    run(executable, ["export", "--platform", "android", "--project", "examples/small-scene", "--output", smallApkPath], { stdio: "inherit", timeout: 180000 + buildExtraMs });
    const smallPaks = checkApk(await readFile(smallApkPath));
    assert.ok(smallPaks.has("shared.fpak") && smallPaks.has("game.fpak"), "small-scene APK must bundle shared.fpak and game.fpak");

    const certificates = [cliPath, browserPath, smallApkPath].map(path => {
      run(zipalign, ["-c", "-P", "16", "4", path]);
      const info = run(aapt2, ["dump", "badging", path]);
      assert.match(info, /launchable-activity: name='android\.app\.NativeActivity'/);
      assert.match(info, /native-code: 'arm64-v8a'/);
      assert.match(info, /minSdkVersion:'24'/);
      const verification = run("java", ["-jar", apksigner, "verify", "--verbose", "--print-certs", path]);
      assert.match(verification, /Verified using v2 scheme.*true/);
      return verification.match(/certificate SHA-256 digest: (\w+)/)?.[1];
    });
    assert.ok(certificates[0]);
    assert.equal(certificates[0], certificates[1]);
    assert.equal(certificates[0], certificates[2]);

    assert.throws(() => run(executable, args, {
      env: { ...process.env, ANDROID_NDK_HOME: resolve(root, "missing-ndk") },
    }), /Android NDK linker missing/);
    assert.deepEqual(await readFile(cliPath), cliBytes);
    assert.equal(await page.locator("#saved-state").textContent(), "已保存");
    console.log("Verified APKs in " + root);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});
