// node --test engine/tools/driven-web.test.mjs
// Use the extracted, unmodified Web export. Serve files only to this page.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const player = fileURLToPath(new URL("../../build/verification/gpu-driven-render-v1/player/", import.meta.url));

test("Web player submits a complete scene through the compatible path", { timeout: 160000 }, async t => {
  if (!existsSync(join(player, "index.html"))) {
    assert.ok(!process.env.FALX_VERIFY_WEB, "extract the Web export to " + player);
    return t.skip("needs the exported player");
  }
  const exe = resolve(player, "../../../../target/release", process.platform === "win32"
    ? "falx-web-server.exe" : "falx-web-server");
  // The server mounts .fpak and resolves requests for individual cooked assets.
  const server = spawn(exe, ["--directory", player, "--host", "127.0.0.1", "--port", "0"], {
    windowsHide: true, stdio: ["ignore", "pipe", "inherit"],
  });
  t.after(() => { server.kill(); });
  const origin = await new Promise((accept, reject) => {
    server.once("error", reject);
    server.once("exit", code => reject(new Error("Web server exited " + code)));
    let output = "";
    server.stdout.on("data", line => {
      output += line;
      const match = output.match(/at (http:\/\/127\.0\.0\.1:\d+) \(bound /);
      if (match) accept(match[1]);
    });
  });
  const browser = await chromium.launch({
    channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
    headless: true,
    chromiumSandbox: true,
  });
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 720 }, serviceWorkers: "block" });
    const errors = [];
    page.on("pageerror", e => errors.push(String(e)));
    page.on("console", m => {
      if (m.type() === "error") errors.push(m.text());
    });
    const served = new Set();
    await page.route("**/*", route => new URL(route.request().url()).origin === origin
      ? route.continue() : route.abort());
    page.on("response", response => {
      const path = new URL(response.url()).pathname;
      if (response.ok()) served.add(path);
      else errors.push(response.status() + " " + path);
    });
    await page.addInitScript(() => {
      const counts = window.draws = { indexed: 0, triangles: 0, indirect: 0, submit: 0, errors: [] };
      function hook(proto, name, observe) {
        const original = proto[name];
        proto[name] = function (...args) {
          const result = original.apply(this, args);
          observe(...args);
          return result;
        };
      }
      hook(GPURenderPassEncoder.prototype, "drawIndexed", (n, c = 1) => {
        counts.indexed++;
        counts.triangles += Math.floor(n / 3) * c;
      });
      hook(GPURenderPassEncoder.prototype, "drawIndexedIndirect", () => counts.indirect++);
      hook(GPUQueue.prototype, "submit", () => counts.submit++);
      const create = GPUAdapter.prototype.requestDevice;
      GPUAdapter.prototype.requestDevice = async function (...args) {
        const device = await create.apply(this, args);
        counts.adapter = [this.info.vendor, this.info.architecture, this.info.description];
        device.addEventListener("uncapturederror", e => counts.errors.push(e.error.message));
        return device;
      };
    });
    await page.goto(origin);
    await page.waitForFunction(() => document.querySelector("#retry")?.hidden === false ||
      (window.__falxEngine?.exports.engine_status() === 2 && document.querySelector("#status")?.textContent === ""
        && window.draws.indexed > 0), null, { timeout: 90000 }).catch(async e => {
      t.diagnostic(JSON.stringify(await page.evaluate(() => [
        window.draws, document.querySelector("#status")?.textContent, window.__falxEngine?.exports.engine_status(),
      ])));
      t.diagnostic(JSON.stringify({ served: [...served], errors }));
      throw e;
    });
    assert.equal(await page.locator("#status").textContent(), "", JSON.stringify({ served: [...served], errors }));
    const start = await page.evaluate(() => window.draws);
    await page.waitForFunction(n => window.draws.submit >= n + 12, start.submit);
    const image = await page.locator("canvas").first().screenshot();
    const report = await page.evaluate(async b64 => {
      const blob = new Blob([Uint8Array.from(atob(b64), v => v.charCodeAt(0))], { type: "image/png" });
      const bmp = await createImageBitmap(blob);
      const ctx = new OffscreenCanvas(bmp.width, bmp.height).getContext("2d");
      ctx.drawImage(bmp, 0, 0);
      const rgba = new Uint32Array(ctx.getImageData(0, 0, bmp.width, bmp.height).data.buffer);
      return {
        ...window.draws, colors: new Set(rgba).size, status: window.__falxEngine.exports.engine_status(),
        canvas: [bmp.width, bmp.height],
      };
    }, image.toString("base64"));
    t.diagnostic(JSON.stringify({ browser: browser.version(), files: served.size, start, report, errors }));
    assert.ok([...served].some(path => path.endsWith(".fcook")));
    assert.equal(report.status, 2);
    assert.ok(report.indexed > start.indexed && report.triangles > start.triangles);
    assert.equal(report.indirect, 0);
    assert.ok(report.colors > 1);
    assert.deepEqual([...errors, ...report.errors], []);
  } finally {
    await browser.close();
  }
});