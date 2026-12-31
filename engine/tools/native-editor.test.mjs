// Run against a dedicated WebView2 test profile and a local sample server.
// Example: FALX_TEST_CDP_PORT=19864 FALX_TEST_PROJECT_PORT=18857
//          node --test engine/tools/native-editor.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { stat } from "node:fs/promises";

const port = Number(process.env.FALX_TEST_CDP_PORT);
const projectPort = Number(process.env.FALX_TEST_PROJECT_PORT);
test("Windows editor opens a single native viewport and shares analysis windows", {
  skip: !port || !projectPort || process.platform !== "win32",
  timeout: 100000,
}, async (t) => {
  const browser = await chromium.connectOverCDP("http://127.0.0.1:" + port);
  t.after(() => browser.close());
  const context = browser.contexts()[0];
  const start = context.pages().find(p => p.url() === "https://falx-start.invalid/index.html");
  const main = context.pages().find(p => p.url() === "about:blank");
  assert.ok(start && main, "launch a dedicated FalxEditor at the connection screen");
  const target = process.env.FALX_TEST_BACKEND || "dx12";
  const server = "127.0.0.1:" + projectPort;
  const api = await fetch("http://" + server + "/api/editor/capabilities").then(r => r.json());
  const builder = Buffer.from(api.builder).toString("hex");
  const prompts = [];
  start.on("dialog", async d => { prompts.push(d.message()); await d.dismiss(); });
  const assertWorkArea = page => page.waitForFunction(() => Math.abs(innerWidth - screen.availWidth) <= 1
    && Math.abs(innerHeight - screen.availHeight) <= 1, null, { timeout: 3000 });
  const assertControls = async page => {
    const group = page.locator(".window-controls");
    await group.waitFor();
    assert.equal(await group.locator("button").count(), 3);
    assert.deepEqual(await group.evaluate(el => [
      getComputedStyle(el.parentElement).appRegion, getComputedStyle(el).appRegion,
    ]), ["drag", "no-drag"]);
    const toggle = group.locator('[data-window="maximize"]');
    await toggle.click();
    await group.locator('[aria-label="还原"]').waitFor();
    // WebView2 rounds physical pixels to whole CSS pixels at fractional DPI.
    await assertWorkArea(page);
    await toggle.click();
    await group.locator('[aria-label="最大化"]').waitFor();
  };
  // Exercise the very first navigation before the corrupt-history reload below.
  await assertControls(start);
  assert.deepEqual(await start.evaluate(() => [
    getComputedStyle(document.body).appRegion, getComputedStyle(document.querySelector("main")).appRegion,
  ]), ["drag", "no-drag"]);
  // A damaged history entry must not strand the connection form. This test
  // only operates on the dedicated WebView2 profile, before any project opens.
  await start.evaluate(() => localStorage.setItem("recent", "{bad"));
  await start.reload();
  await start.waitForSelector("#submit:enabled");
  assert.equal(await start.inputValue("#addr"), "127.0.0.1:8810");
  assert.equal(await start.inputValue("#backend"), "dx12");
  await start.fill("#addr", server);
  await start.selectOption("#backend", target);
  const pin = "builder:http://" + server;
  await start.evaluate(k => localStorage.setItem(k, "00".repeat(32)), pin);
  await start.click("#submit");
  await start.getByText(/构建密钥已更改/).waitFor();
  assert.equal(await start.evaluate(k => localStorage.getItem(k), pin), "00".repeat(32));
  assert.equal(main.url(), "about:blank");
  await start.evaluate(k => localStorage.removeItem(k), pin);
  // Switching WebViews must preserve a maximized client's bounds.
  await start.locator('[aria-label="最大化"]').click();
  await assertWorkArea(start);
  await main.addInitScript(() => {
    const send = window.fetch;
    window.assetCalls = [];
    window.pauseFrameQueries = false;
    window.fetch = async function(url, options) {
      if (typeof url === "string" && url.startsWith("/__falx/") && options?.body instanceof Uint8Array) {
        const header = new TextDecoder().decode(options.body.subarray(0, 256)).split("\n")[0];
        if (/^\["(asset|editor_apply_cooked_asset|editor_cache_texture_variant)"/.test(header)) window.assetCalls.push(header);
        if (header.startsWith('["frame"')) {
          while (window.pauseFrameQueries) await new Promise(resolve => setTimeout(resolve, 15));
        }
      }
      return send.apply(this, arguments);
    };
  });
  await start.click("#submit");
  await start.waitForFunction(k => localStorage.getItem(k) !== null, pin, { timeout: 5000 });
  assert.deepEqual(prompts, []);
  assert.equal(await start.evaluate(k => localStorage.getItem(k), pin), builder);
  await main.waitForSelector("#vt-capture", { timeout: 45000 });
  await main.locator('[aria-label="还原"]').waitFor();
  await assertWorkArea(main);
  await main.locator('[aria-label="还原"]').click();
  await main.locator('[aria-label="最大化"]').waitFor();
  await assertControls(main);
  await main.waitForFunction(() => {
    const v = document.querySelector("#viewport");
    return Number(v.dataset.frames) > 2 && v.dataset.assetsSettled === "true";
  });
  const data = await main.locator("#viewport").evaluate(el => ({ ...el.dataset }));
  assert.ok(data.backend.toLowerCase().includes(target));
  assert.equal(await main.locator("#viewport").count(), 1);
  assert.equal(await main.evaluate(() => performance.getEntriesByType("resource")
    .some(r => r.name.includes("editor-runtime"))), false);
  assert.doesNotMatch(await main.innerText("#stream-progress"), /失败/);
  assert.deepEqual(await main.evaluate(() => window.assetCalls), []);
  // Pause only overlay queries. A single subsequent reply must include frames
  // produced by the native clock while the page wasn't asking for any.
  const advanced = await main.evaluate(async () => {
    const view = document.querySelector("#viewport");
    window.pauseFrameQueries = true;
    await new Promise(resolve => setTimeout(resolve, 150));
    const before = Number(view.dataset.frames);
    await new Promise(resolve => setTimeout(resolve, 800));
    window.pauseFrameQueries = false;
    return new Promise(resolve => {
      const observer = new MutationObserver(() => {
        observer.disconnect();
        resolve(Number(view.dataset.frames) - before);
      });
      observer.observe(view, { attributes: true, attributeFilter: ["data-frames"] });
    });
  });
  assert.ok(advanced > 1, "native rendering must advance without frame IPC");
  await main.click('[data-dock="profiler"]');
  await main.click("#profiler-start-btn");
  await main.waitForSelector("#profiler-stop-btn");
  await main.click("#btn-bottom-popout");
  await main.click('[data-dock="render-graph"]');
  await main.waitForSelector(".rg-metrics-strip");
  await main.click("#btn-bottom-popout");
  await main.waitForFunction(() => ["profiler", "render-graph"].every(
    id => document.querySelector('[data-dock="' + id + '"]')?.classList.contains("is-popped")));
  await main.waitForFunction(n => Number(document.querySelector("#viewport").dataset.frames) > n + 2, Number(data.frames));
  if (process.env.FALX_TEST_CAPTURE === "1") {
    assert.match(await main.getAttribute("#vt-capture", "data-tip"), /抓取/);
    await main.click("#vt-capture");
    await main.waitForFunction(() => document.querySelector("#status").textContent.includes(".rdc"));
    const file = (await main.innerText("#status")).replace(/^RenderDoc 已保存 /, "");
    assert.ok((await stat(file)).size > 0);
    t.diagnostic(file);
  }
  // WebView2 creates a separate devtools target for each child. Reconnect to
  // enumerate those targets even on runtimes that omit Target.targetCreated.
  const other = await chromium.connectOverCDP("http://127.0.0.1:" + port);
  t.after(() => other.close());
  const children = other.contexts()[0].pages().filter(c => c.url() === "about:blank");
  assert.equal(children.length, 2);
  for (const child of children) {
    assert.equal(await child.locator("#viewport").count(), 0);
    await assertControls(child);
    if (child === children[0]) await child.click('[data-window="close"]');
    else await child.click("[data-redock]");
  }
  await main.click('[data-dock="profiler"]');
  await main.click("#profiler-stop-btn");
  await main.waitForSelector("#profiler-save-btn:enabled");
  await main.click('[data-dock="console"]');
  await main.click("#vt-projection");
  await main.locator("#vt-projection-menu button").nth(1).click();
  // Exercise the unavailable state without moving the system installation.
  // Only change the reported capabilities on this test document.
  const noInstall = process.env.FALX_TEST_NO_INSTALL === "1";
  if (noInstall) await main.addInitScript(() => {
    window.chrome.webview.addEventListener("message", ({ data }) => {
      if (data.op === "hello") {
        data.installed = false;
        data.renderdoc = false;
      }
    });
  });
  await main.reload();
  await main.waitForSelector("#vt-capture");
  if (noInstall) {
    assert.equal(await main.isDisabled("#vt-capture"), true);
    assert.match(await main.getAttribute("#vt-capture", "data-tip"), /安装 RenderDoc/);
    await main.click("#vt-renderdoc-options");
    assert.equal(await main.getByText("打开抓帧目录", { exact: true }).isEnabled(), true);
  }
  await main.waitForFunction(n => Number(document.querySelector("#viewport").dataset.frames) > n, Number(data.frames));
});
