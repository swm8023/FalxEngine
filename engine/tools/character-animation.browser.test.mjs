import test from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { chromium } from "playwright";
import { createCharacterProject, graphPath } from "./character-animation/project.mjs";
import { startTestEditor } from "./test-cli.mjs";
import { buildExtraMs } from "./zip-test-utils.mjs";

async function authorSequence(page) {
  const button = name => page.getByRole("button", { name, exact: true });
  await button("节点").click();
  const node = page.locator('.agn-canvas:visible [data-node="Move"] rect');
  await node.scrollIntoViewIfNeeded();
  const rect = await node.boundingBox();
  assert.ok(rect);
  const x = rect.x + rect.width * 0.45, y = rect.y + rect.height * 0.5;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x - 6, y + 18, { steps: 4 });
  await page.mouse.up();
  await button("IK").click();
  await page.locator(".ag-ik-plot").waitFor();
  await button("添加两骨 IK").click();
  await page.locator(".ag-ik-plot").waitFor();
  await button("动作").click();
  await button("添加蒙太奇片段").click();
  const segment = page.getByLabel("段名", { exact: true });
  await segment.fill("Recover");
  await segment.blur();
  await page.getByLabel("动作片段", { exact: true }).selectOption("Idle");
  await button("＋ 取消窗").click();
  await button("预览动作").click();
  await button("暂停预览").click();
  const seek = page.getByLabel("预览时间", { exact: true });
  assert.equal(Number(await seek.getAttribute("max")), 2.5);
  await seek.fill("0.75");
  await page.locator(".ag-monitor .ag-item").filter({ hasText: "Recover" }).waitFor({ state: "attached" });
  await button("从本段播放").click();
  await button("暂停预览").click();
  assert.equal(Number(await seek.getAttribute("max")), 2);
  assert.equal(await page.locator(".ag-error").count(), 0);
  await button("片段").click();
}

// The scripted drill logs its first pass to the Web gameplay console. Its cue
// numbers can vary by up to seven ticks when the fixed clock catches up.
test("the live range interrupts Reload, blocks early fire at the wall and lets B finish independently", {
  skip: !!process.env.FALX_TEST_CDP_PORT, timeout: 240000 + buildExtraMs,
}, async t => {
  const project = await createCharacterProject({ scenario: true });
  t.after(() => rm(project, { recursive: true, force: true, maxRetries: 5 }));
  const server = await startTestEditor(project, false);
  t.after(async () => {
    if (server.process.exitCode !== null) return;
    const exit = once(server.process, "exit");
    server.process.kill();
    await exit;
  });
  const browser = await chromium.launch({
    channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true, chromiumSandbox: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1680, height: 1000 } });
  const events = [], errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("console", m => {
    if (/Courier [AB] tick/.test(m.text())) events.push(m.text().replace(/\s+/g, " "));
  });
  await page.goto(server.base, { waitUntil: "commit" });
  await page.locator('#viewport[data-assets-settled="true"]').waitFor({ timeout: 90000 });
  await page.locator("#vt-play").click();
  await page.locator("#vt-stop:enabled").waitFor({ timeout: 120000 + buildExtraMs });
  await page.waitForEvent("console", {
    predicate: m => /Courier A tick 3\d\d.*Reload OK/.test(m.text()), timeout: 30000,
  });
  const trace = events.join("\n");
  assert.match(trace, /Courier A tick \d+ Run .*shots 1 reloads 0 Reload OK/);
  assert.match(trace, /Courier A tick \d+ ReloadInsert .*shots 1 reloads 0 Roll OK/);
  assert.match(trace, /Courier A tick \d+ Roll [1-9]\d* \/ 0 mm STOP shots 1 reloads 0 Fire denied/);
  assert.match(trace, /Courier A tick \d+ Roll .*shots 1 reloads 0 Fire OK/);
  assert.match(trace, /Courier B tick \d+ Run .*shots 0 reloads 1 Fire OK/);
  assert.match(trace, /Courier A tick \d+ .*shots 3 reloads 0 Reload OK/);
  await page.locator("#vt-stop").click();
  assert.deepEqual(errors, []);
});

test("edit, sample and save a graph, then inspect two live actors and stop Play", {
  timeout: 240000 + buildExtraMs,
}, async () => {
  const project = await createCharacterProject();
  let server, browser, page;
  const errors = [];
  try {
    server = await startTestEditor(project, false);
    // The Windows run uses a dedicated WebView2 profile at the connection screen.
    const port = process.env.FALX_TEST_CDP_PORT;
    let graphRequests = 0;
    if (port) {
      browser = await chromium.connectOverCDP("http://127.0.0.1:" + Number(port));
      const pages = browser.contexts()[0].pages();
      const start = pages.find(p => p.url() === "https://falx-start.invalid/index.html");
      page = pages.find(p => p.url() === "about:blank");
      assert.ok(page && start, "expected a dedicated Windows editor at the connection screen");
      page.on("pageerror", e => errors.push(e.message));
      await start.fill("#addr", new URL(server.base).host);
      await start.selectOption("#backend", process.env.FALX_TEST_BACKEND || "dx12");
      await start.click("#submit");
    } else {
      browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true, chromiumSandbox: true });
      page = await browser.newPage({ viewport: { width: 1680, height: 1000 } });
      page.on("pageerror", e => errors.push(e.message));
      const source = JSON.parse(await readFile(join(project, graphPath), "utf8"));
      await page.route(url => url.pathname.endsWith("/" + source.uid + ".fcook"), async route => {
        if (++graphRequests === 1) {
          await new Promise(resolve => setTimeout(resolve, 160));
          return route.fulfill({ status: 503, body: "temporary graph interruption" });
        }
        return route.continue();
      });
      await page.goto(server.base, { waitUntil: "commit" });
    }
    await page.waitForSelector('#viewport[data-assets-settled="true"]', { timeout: 90000 });
    await page.locator('[data-folder="/assets/animations"]').click();
    await page.locator('[data-package-path="/assets/animations/locomotion"]').dblclick();
    await page.locator("#animation-play:enabled").waitFor();
    const showMonitor = page.getByRole("button", { name: "诊断", exact: true });
    if (await showMonitor.isVisible()) await showMonitor.click();
    const weights = page.locator(".ag-monitor .ag-weight");
    await page.getByLabel("叠加动作").selectOption({ label: "Fire" });
    await page.getByRole("button", { name: "暂停预览" }).click();
    const seek = page.getByLabel("预览时间", { exact: true });
    await seek.fill("0.25");
    await weights.filter({ hasText: "Fire" }).waitFor();
    await weights.filter({ hasText: "Walk" }).waitFor();
    await page.locator('#viewport[data-assets-settled="true"][data-pso-warm="true"]').waitFor();
    await page.getByLabel("叠加动作").selectOption({ label: "仅状态机" });
    await page.getByRole("button", { name: "暂停预览" }).click();
    await authorSequence(page);
    await page.locator(".ag-clip-list button").filter({ hasText: "Walk" }).click();
    const rate = page.getByLabel("速率", { exact: true });
    await rate.fill("1.2");
    await rate.blur();
    await page.locator("#animation-save").click();
    await page.locator("#animation-save:disabled").waitFor();
    await page.getByRole("button", { name: "运行场景", exact: true, disabled: false }).click();
    const graph = JSON.parse(await readFile(join(project, graphPath), "utf8"));
    assert.equal(graph.clips.find(c => c.name === "Walk").speed, 1.2);
    assert.equal(graph.layout.Move.length, 2);
    assert.equal(graph.ik[0].kind, "limb");
    assert.equal(graph.actions[0].segments[0].name, "Recover");
    assert.equal(graph.actions[0].segments[0].cancel.length, 1);
    await page.locator("#animation-inspect").click({ timeout: 120000 + buildExtraMs });
    await page.getByText("Play · 2 个角色").waitFor();
    const live = page.locator(".ag-play .ag-weight").filter({ hasText: "Walk" });
    await live.waitFor();
    const actors = page.getByLabel("选择动画实例");
    assert.equal(await actors.locator("option").count(), 2);
    await actors.selectOption({ index: 1 });
    await live.waitFor();
    const panel = page.locator(".ag-play");
    await panel.getByLabel("骨架姿态回看").waitFor();
    await page.waitForTimeout(450);
    // The tab bar must never clip the controls of a short native viewport.
    if (!port) await page.setViewportSize({ width: 1280, height: 740 });
    await page.waitForFunction(() => {
      const p = document.querySelector(".ag-play");
      return p && p.getBoundingClientRect().top >= p.parentElement.getBoundingClientRect().top;
    });
    await panel.getByRole("button", { name: "暂停回看", exact: true }).click();
    await page.getByLabel("诊断历史").waitFor();
    const slider = page.getByLabel("诊断历史");
    const newest = Number(await slider.inputValue());
    assert.ok(newest > 0, "Play inspection should deliver more than one recorded tick");
    await panel.getByRole("button", { name: "上一帧" }).click();
    assert.equal(Number(await slider.inputValue()), newest - 1);
    await panel.getByRole("button", { name: "下一帧" }).click();
    assert.equal(Number(await slider.inputValue()), newest);
    await page.locator("#vt-stop").click();
    await page.locator("#animation-inspect").waitFor({ state: "detached" });
    if (!port) assert.ok(graphRequests >= 2, "a transient graph download must be retried");
    assert.deepEqual(errors, []);
  } catch (e) {
    console.error(errors, server?.errors().slice(-1500), (await page?.locator("body").innerText())?.slice(-1800));
    throw e;
  } finally {
    await browser?.close();
    if (server && server.process.exitCode === null) {
      const stopped = once(server.process, "exit");
      server.process.kill();
      await stopped;
    }
    await rm(project, { recursive: true, force: true, maxRetries: 5 });
  }
});
