import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { extractExport } from "./zip-test-utils.mjs";

test("Windows Vulkan exports and renders the PBR sample", { skip: process.platform !== "win32", timeout: 360000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/pbr-vulkan-"));
  const target = process.env.FALX_TEST_TARGET_DIR || "target";
  const run = (command, args, timeout) => execFileSync(command, args, { encoding: "utf8", windowsHide: true, timeout });
  run("cargo", ["build", "--locked", "-p", "falx-cli", "--target-dir", target], 120000);
  const cli = resolve(target, "debug/falx-cli.exe");
  const project = resolve(root, "project.falx");
  const zip = resolve(root, "pbr-vulkan.zip");
  run(cli, ["pack", "--directory", "examples/pbr", "--output", project], 15000);
  run(cli, ["export", "--platform", "vulkan", "--project", project, "--output", zip], 240000);
  const directory = resolve(root, "player");
  await extractExport(zip, directory, "vulkan");
  const player = resolve(directory, "FalxGame.exe");
  const gpu = run(player, ["--verify-gpu"], 25000);
  assert.match(gpu, /Vulkan:.*verified 2D\/3D texture upload and sampling/);
  const log = run("powershell.exe", [
    "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr", "-Vulkan",
    "-Executable", player, "-Screenshot", resolve(root, "vulkan-player.png"),
  ], 45000);
  assert.match(log, /PBR required PSOs warmed: true/);
  await writeFile(resolve(root, "results.log"), `${gpu}\n${log}`);
});
