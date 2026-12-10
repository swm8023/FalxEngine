import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../../", import.meta.url));
const workloads = ["matrix_pipeline", "render_preparation"];
const inputs = [[257, 17], [257, 991], [1024, 17]];
const rounds = 9;

function buildFixture(variant) {
  const env = { ...process.env };
  delete env.RUSTFLAGS;
  delete env.CARGO_ENCODED_RUSTFLAGS;
  delete env.CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS;
  if (variant === "scalar") {
    env.CARGO_ENCODED_RUSTFLAGS = ["-C", "target-feature=-simd128"].join("\x1f");
  }
  const output = execFileSync("cargo", [
    "build", "--locked", "--release", "--target", "wasm32-unknown-unknown",
    "-p", "falx-runtime", "--example", "web_simd",
    "--target-dir", `target/web-simd/${variant}`, "--message-format=json-render-diagnostics",
  ], { cwd: root, env, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], timeout: 150000, windowsHide: true });
  const artifact = output.trim().split("\n").map(line => JSON.parse(line)).find(message =>
    message.reason === "compiler-artifact" && message.target.name === "web_simd" &&
    message.target.kind.includes("example"));
  const wasm = artifact?.filenames.find(path => path.endsWith(".wasm"));
  assert.ok(wasm, `Cargo should report the ${variant} Wasm fixture`);
  return readFileSync(wasm);
}

function assertMatchingChecksums(name, scalar, simd) {
  assert.ok(Number.isFinite(scalar) && Number.isFinite(simd), `${name} must produce finite checksums`);
  const tolerance = Math.max(1e-6, 1e-5 * Math.abs(scalar));
  assert.ok(Math.abs(scalar - simd) <= tolerance, `${name} differs: scalar ${scalar}, SIMD ${simd}`);
}

function median(samples) {
  return samples.sort((a, b) => a - b)[Math.floor(samples.length / 2)];
}

test("Web SIMD matches scalar math and reports A/B timings", { timeout: 360000 }, async t => {
  const fixtures = ["scalar", "simd"].map(buildFixture);
  const channel = process.env.FALX_BROWSER_CHANNEL || "msedge";
  const browser = await chromium.launch({ channel, headless: true });
  try {
    const page = await browser.newPage();
    const implementations = await page.evaluateHandle(async modules => Promise.all(modules.map(async data => {
      const bytes = Uint8Array.from(atob(data), char => char.charCodeAt(0));
      const compiled = await WebAssembly.compile(bytes);
      const imports = {};
      const bindgenNamespaces = ["__wbindgen_placeholder__", "__wbindgen_externref_xform__"];
      // The raw fixture retains bindgen metadata from Runtime. Math must never call these imports.
      for (const { module, name, kind } of WebAssembly.Module.imports(compiled)) {
        if (kind !== "function" || !bindgenNamespaces.includes(module)) {
          throw new Error(`Unexpected fixture import ${module}.${name}`);
        }
        (imports[module] ??= {})[name] = () => {
          throw new Error(`Math fixture called ${module}.${name}`);
        };
      }
      const instance = await WebAssembly.instantiate(compiled, imports);
      return instance.exports;
    })), fixtures.map(bytes => bytes.toString("base64")));
    const actual = await implementations.evaluate((variants, { workloads, inputs }) => variants.map(exports => ({
      simd: exports.simd_enabled(),
      checksums: workloads.map(name => inputs.map(input => exports[name](...input))),
    })), { workloads, inputs });
    assert.deepEqual(actual.map(result => result.simd), [0, 1], "scalar override and default Web SIMD build");
    for (const [index, name] of workloads.entries()) {
      const [scalar, simd] = actual.map(result => result.checksums[index]);
      assert.notEqual(scalar[0], scalar[1], `${name} must exercise different seeds`);
      for (const [caseIndex, input] of inputs.entries()) {
        assert.notEqual(scalar[caseIndex], 0, `${name} must produce a nonzero checksum`);
        assertMatchingChecksums(`${name}(${input.join(", ")})`, scalar[caseIndex], simd[caseIndex]);
      }
    }

    t.diagnostic(`${channel} ${browser.version()} · Wasm fixture ${fixtures[0].length} B scalar, ${fixtures[1].length} B SIMD`);
    const results = await implementations.evaluate((variants, { workloads, rounds }) => workloads.map(name => {
      const runs = variants.map(exports => exports[name]);
      const measure = (run, iterations, seed) => {
        const start = performance.now();
        const checksum = run(iterations, seed);
        return { milliseconds: performance.now() - start, checksum };
      };

      // Calibrate one batch size for both variants using the slower duration.
      let iterations = 65536;
      while (iterations < 4194304) {
        const durations = runs.map(run => measure(run, iterations, 17).milliseconds);
        if (Math.max(...durations) >= 40) break;
        iterations *= 2;
      }
      for (const run of runs) {
        run(iterations, 17);
        run(iterations, 991);
      }
      const samples = [[], []];
      for (let round = 0; round < rounds; round++) {
        const first = round % 2;
        for (const variant of [first, 1 - first]) {
          samples[variant].push(measure(runs[variant], iterations, 17 + round));
        }
      }
      return { name, iterations, samples };
    }), { workloads, rounds });

    for (const { name, iterations, samples: [scalar, simd] } of results) {
      for (let round = 0; round < rounds; round++) {
        assertMatchingChecksums(name, scalar[round].checksum, simd[round].checksum);
      }
      const scalarMs = median(scalar.map(sample => sample.milliseconds));
      const simdMs = median(simd.map(sample => sample.milliseconds));
      t.diagnostic(`${name} (${iterations} iterations, median of ${rounds}) · ` +
        `${scalarMs.toFixed(2)} ms scalar, ${simdMs.toFixed(2)} ms SIMD, ${(scalarMs / simdMs).toFixed(2)}x relative speed`);
    }
  } finally {
    await browser.close();
  }
});
