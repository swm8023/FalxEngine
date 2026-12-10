import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

test("cargo run selects the editor development CLI", () => {
  const target = process.env.FALX_TEST_TARGET_DIR || "target/gfx-cli";
  const output = execFileSync("cargo", ["run", "--locked", "--quiet", "--target-dir", target, "--", "--help"], { encoding: "utf8" });
  assert.match(output, /Falx CLI/);
  assert.match(output, /editor/);
  assert.match(output, /build/);
  assert.match(output, /serve/);
  assert.match(output, /export --platform <web\|dx12\|vulkan\|android>/);
});
