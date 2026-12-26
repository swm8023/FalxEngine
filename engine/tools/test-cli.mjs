import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { buildExtraMs } from "./zip-test-utils.mjs";

let cli;

// All integration suites use the Release CLI that builds and exports real players.
// CI can supply that same binary once for multiple test processes.
export function buildCli() {
  if (cli) return cli;
  if (process.env.FALX_CLI) return resolve(process.env.FALX_CLI);
  const target = process.env.FALX_TEST_TARGET_DIR || "target";
  execFileSync("cargo", ["build", "--locked", "--release", "--quiet", "-p", "falx-cli", "--target-dir", target], {
    stdio: "inherit", windowsHide: true,
  });
  cli = resolve(target, "release/falx-cli" + (process.platform === "win32" ? ".exe" : ""));
  return cli;
}

export async function start(executable, args) {
  const child = spawn(executable, args, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
  let output = "", errors = "";
  child.stderr.on("data", bytes => { errors += bytes; });
  try {
    const base = await new Promise((resolveUrl, reject) => {
      const timer = setTimeout(() => reject(new Error("server startup timed out: " + output + "\n" + errors)), 120000 + (args[0] === "editor" ? buildExtraMs : 0));
      timer.unref();
      child.once("error", error => { clearTimeout(timer); reject(error); });
      child.once("exit", code => { clearTimeout(timer); reject(new Error("server stopped " + code + ": " + output + "\n" + errors)); });
      child.stdout.on("data", bytes => {
        output += bytes;
        const match = output.match(/http:\/\/(?:127\.0\.0\.1|localhost|0\.0\.0\.0):(\d+)/);
        if (match) {
          clearTimeout(timer);
          resolveUrl("http://127.0.0.1:" + match[1]);
        }
      });
    });
    return { base, process: child, errors: () => errors };
  } catch (error) {
    child.kill();
    throw error;
  }
}

export function startTestEditor(project = "examples/small-scene", readOnly = true) {
  const args = ["serve", "--project", project, "--host", "127.0.0.1", "--port", "0"];
  if (readOnly) args.push("--read-only");
  return start(buildCli(), args);
}

// The browser must get the bundled UI even when it opens the default editor command.
export async function checkStaticEditor(base) {
  const response = await fetch(base);
  assert.equal(response.status, 200);
  const html = await response.text();
  assert.doesNotMatch(html, /@vite\/client|@react-refresh|\/src\/main\.tsx/);
  const assets = [...html.matchAll(/(?:href|src)="\.\/(ui-assets\/[\w.-]+\.(?:js|css))"/g)].map(match => match[1]);
  assert.ok(assets.some(name => name.endsWith(".js")), "missing bundled editor script");
  assert.ok(assets.some(name => name.endsWith(".css")), "missing bundled editor stylesheet");
  assert.equal(html, await readFile("dist/editor/index.html", "utf8"));
  for (const path of [...assets, "editor-runtime_bg.wasm", "editor-runtime.js", "engine.js"]) {
    await checkWebTransfer(base, path, await readFile("dist/editor/" + path));
  }
}

// Node fetch decodes the body but preserves the actual response headers.
export async function checkWebTransfer(base, asset, original) {
  for (const [accept, coding] of [["gzip, br", "br"], ["gzip", "gzip"], ["identity", null]]) {
    const response = await fetch(base + "/" + asset, { headers: { "Accept-Encoding": accept } });
    assert.equal(response.status, 200, asset);
    assert.equal(response.headers.get("content-encoding"), coding, asset);
    assert.match(response.headers.get("vary") || "", /Accept-Encoding/i);
    if (asset.endsWith(".wasm")) assert.equal(response.headers.get("content-type"), "application/wasm");
    const length = Number(response.headers.get("content-length"));
    if (coding) assert.ok(length > 0 && length < original.length, asset + " should transfer fewer bytes");
    assert.ok(Buffer.from(await response.arrayBuffer()).equals(original), asset + " decoded incorrectly");
  }
}
