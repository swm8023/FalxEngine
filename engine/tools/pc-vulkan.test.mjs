import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { buildExtraMs, extractExport } from "./zip-test-utils.mjs";

test("Windows Vulkan exports and renders examples/small-scene (multi-fpak) and examples/pbr", { skip: process.platform !== "win32", timeout: 360000 + 2 * buildExtraMs }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/pbr-vulkan-"));
  const target = process.env.FALX_TEST_TARGET_DIR || "target";
  const run = (command, args, timeout) => execFileSync(command, args, { encoding: "utf8", windowsHide: true, timeout });
  run("cargo", ["build", "--locked", "--release", "-p", "falx-cli", "--target-dir", target], 120000 + buildExtraMs);
  const cli = resolve(target, "release/falx-cli.exe");

  // 1. Export & render examples/small-scene (multi-.fpak: shared.fpak + game.fpak, 5-map PBR, shadows, IBL, animation)
  const smallZip = resolve(root, "small-scene-vulkan.zip");
  run(cli, ["export", "--platform", "vulkan", "--project", "examples/small-scene", "--output", smallZip], 240000 + buildExtraMs);
  const smallDir = resolve(root, "small-scene-player");
  const smallEntries = await extractExport(smallZip, smallDir, "vulkan");
  assert.ok(smallEntries.has("shared.fpak"), "small-scene Vulkan bundle must include shared.fpak");
  assert.ok(smallEntries.has("game.fpak"), "small-scene Vulkan bundle must include game.fpak");
  const smallPlayer = resolve(smallDir, "FalxGame.exe");
  const gpu = run(smallPlayer, ["--verify-gpu"], 25000);
  assert.match(gpu, /Vulkan:.*verified 2D\/3D texture upload and sampling/);
  const smallLog = run("powershell.exe", [
    "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr", "-Vulkan",
    "-Executable", smallPlayer, "-Screenshot", resolve(root, "vulkan-small-scene.png"),
  ], 45000);
  assert.match(smallLog, /PBR required PSOs warmed: true/);
  const offscreen = run(smallPlayer, ["--verify-offscreen", smallDir, resolve(root, "vulkan-small-offscreen.ppm")], 25000);
  assert.match(offscreen, /Vulkan offscreen verified unique_colors=\d+ frames_differ=true warmed=true/);

  // 2. Also verify migrated examples/pbr builds and renders on PC Vulkan
  const pbrZip = resolve(root, "pbr-vulkan.zip");
  run(cli, ["export", "--platform", "vulkan", "--project", "examples/pbr", "--output", pbrZip], 240000 + buildExtraMs);
  const pbrDir = resolve(root, "pbr-player");
  await extractExport(pbrZip, pbrDir, "vulkan");
  const pbrLog = run("powershell.exe", [
    "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr", "-Vulkan",
    "-Executable", resolve(pbrDir, "FalxGame.exe"), "-Screenshot", resolve(root, "vulkan-pbr.png"),
  ], 45000);
  assert.match(pbrLog, /PBR required PSOs warmed: true/);
  await writeFile(resolve(root, "results.log"), `${gpu}\n${smallLog}\n${pbrLog}`);
});
