import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:net";
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright";
import { start } from "../test-cli.mjs";

export const windows = process.platform === "win32";
export const cli = resolve("target/release/falx-cli" + (windows ? ".exe" : ""));
const desktop = resolve("dist/editor-win/FalxEditor.exe");

export function command(bin, args, options = {}) {
  try {
    return execFileSync(bin, args, { windowsHide: true, encoding: "utf8", timeout: 1800000,
      maxBuffer: 16 * 1024 * 1024, ...options });
  } catch (e) {
    throw Error([bin, ...args].join(" ") + "\n" + String(e.stdout).slice(-1200) + "\n" +
      String(e.stderr || e.message).slice(-3000));
  }
}

export async function stop(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  const done = once(child, "close");
  child.kill();
  await done;
}

export async function waitFor(label, read, timeout = 25000) {
  const end = Date.now() + timeout;
  let last;
  do {
    try {
      const value = await read();
      if (value) return value;
    } catch (error) { last = error; }
    await sleep(175);
  } while (Date.now() < end);
  throw Error("Timed out waiting for " + label + (last ? " · " + last : ""));
}

export function webBrowser() {
  return chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
}

export async function launchDesktop(root, executable = desktop) {
  const socket = createServer();
  socket.listen(0, "127.0.0.1");
  await once(socket, "listening");
  const port = socket.address().port;
  socket.close();
  await once(socket, "close");
  const child = spawn(executable, [], { windowsHide: true, stdio: "ignore", env: {
    ...process.env, LOCALAPPDATA: root,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=" + port,
  } });
  await once(child, "spawn");
  try {
    const endpoint = "http://127.0.0.1:" + port;
    await waitFor("dedicated WebView2", async () => {
      const pages = await fetch(endpoint + "/json/list").then(r => r.json());
      return pages.some(page => page.url === "https://falx-start.invalid/index.html");
    });
    return { child, browser: await chromium.connectOverCDP(endpoint) };
  } catch (error) {
    await stop(child);
    throw error;
  }
}

// The production bundle doesn't export a global editor. Find its actual
// ViewportStage selector once. Use only public bridge methods thereafter.
function connectViewport() {
  const canvas = document.querySelector("#viewport");
  const key = Object.keys(canvas).find(k => k.startsWith("__reactFiber$"));
  for (let node = canvas[key]; node; node = node.return) {
    for (let hook = node.memoizedState; hook; hook = hook.next) {
      const state = hook.memoizedState;
      const bridge = state?.current?.bridge ?? state?.bridge;
      if (bridge?.volume && bridge?.previewCamera) {
        window.t13 = bridge;
        return;
      }
    }
  }
  throw Error("No editor bridge on the viewport");
}

export async function editor({ project, root }, native, run) {
  const server = await start(cli, ["serve", "--project", project, "--host", "127.0.0.1", "--port", "0"]);
  let browser, child, page;
  const errors = [];
  try {
    if (native) {
      ({ child, browser } = await launchDesktop(root));
      const pages = browser.contexts()[0].pages();
      const start = pages.find(p => p.url().includes("falx-start.invalid"));
      page = pages.find(p => p.url() === "about:blank");
      await start.fill("#addr", new URL(server.base).host);
      await start.selectOption("#backend", "dx12");
      await start.click("#submit:enabled");
    } else {
      browser = await webBrowser();
      page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
      await page.goto(server.base);
    }
    page.on("pageerror", e => errors.push(e.message));
    page.setDefaultTimeout(12000);
    await page.waitForFunction(native => {
      const d = document.querySelector("#viewport")?.dataset;
      return d?.assetsSettled === "true" && (native ? Number(d.frames) > 2 : d.psoWarm === "true");
    }, native, { timeout: 180000 });
    const backend = await page.getAttribute("#viewport", "data-backend");
    assert.match(backend, native ? /dx12/i : /BrowserWebGpu/);
    await page.evaluate(connectViewport);
    await run(page, backend);
    assert.deepEqual(errors, []);
  } catch (error) {
    const body = await page?.locator("body").innerText({ timeout: 1000 }).catch(() => "");
    throw Error([error.stack, ...errors, body?.slice(-1300), server.errors().slice(-1200)].join("\n"));
  } finally {
    try { await browser?.close(); }
    finally { await Promise.all([stop(child), stop(server.process)]); }
  }
}

export function buildDesktop() {
  command(cli, ["build-editor-win", "--directory", resolve("dist/editor-win")]);
}
