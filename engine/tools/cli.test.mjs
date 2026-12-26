import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

test("cargo run selects the static editor CLI and inspects small-scene per-platform formats", () => {
  const target = process.env.FALX_TEST_TARGET_DIR || "target";
  const output = execFileSync("cargo", ["run", "--locked", "--release", "--quiet", "--target-dir", target, "--", "--help"], { encoding: "utf8" });
  assert.match(output, /Falx CLI/);
  assert.match(output, /Build and serve the static editor/);
  assert.doesNotMatch(output, /HMR/);
  assert.match(output, /build/);
  assert.match(output, /serve/);
  assert.match(output, /cook/);
  assert.match(output, /pack/);
  assert.match(output, /inspect/);
  assert.match(output, /export --platform <web\|dx12\|vulkan\|android>/);

  const pcInspect = execFileSync("cargo", [
    "run", "--locked", "--release", "--quiet", "--target-dir", target, "--",
    "inspect", "--project", "examples/small-scene", "--platform", "vulkan",
  ], { encoding: "utf8" });
  assert.match(pcInspect, /Bc7RgbaUnormSrgb/);
  assert.match(pcInspect, /Bc5RgUnorm/);
  assert.match(pcInspect, /shadow\.shader\.toml/);
  assert.match(pcInspect, /skybox\.shader\.toml/);

  const androidInspect = execFileSync("cargo", [
    "run", "--locked", "--release", "--quiet", "--target-dir", target, "--",
    "inspect", "--project", "examples/small-scene", "--platform", "android",
  ], { encoding: "utf8" });
  assert.match(androidInspect, /Astc4x4UnormSrgb/);
  assert.match(androidInspect, /Astc4x4Unorm/);
});
