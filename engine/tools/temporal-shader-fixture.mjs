import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm, rmdir } from "node:fs/promises";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { loadFlxShd02 } from "./shader-test-utils.mjs";

// Share the decoded library when the tests run with --test-isolation=none.
// Separate processes each own their output, even if Cargo serializes the builds.
let library;
export function loadTemporalShaders() {
  return library ??= compile();
}

async function compile() {
  const cwd = fileURLToPath(new URL("../../", import.meta.url));
  const root = join(cwd, "build/verification");
  await mkdir(root, { recursive: true });
  const dir = await mkdtemp(join(root, "temporal-pixels-"));
  const file = join(dir, "temporal.fshader");
  try {
    execFileSync("cargo", ["test", "--release", "--locked", "-j", "1",
      "-p", "falx-shader-build", "--test", "velocity_pixels"], {
      cwd, stdio: "inherit", windowsHide: true,
      env: { ...process.env, FALX_TEMPORAL_PIXEL_FIXTURE: basename(dir) },
    });
    const result = await loadFlxShd02(file);
    assert.equal(result.version, 7, "expected fresh FLXSHD02 v7 shaders");
    return result;
  } finally {
    await rm(file, { force: true });
    await rmdir(dir);
  }
}
