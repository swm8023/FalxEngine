import test from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { chromium } from "playwright";
import { createCharacterProject, graphPath } from "./character-animation/project.mjs";
import { startTestEditor } from "./test-cli.mjs";
import { buildExtraMs } from "./zip-test-utils.mjs";

async function authorPoseGraph(page) {
  await page.getByRole("button", { name: "姿态图", exact: true }).click();
  const editor = page.getByTestId("pose-graph");
  await editor.locator('[data-action="default"]').click();
  await editor.locator('[data-pose-node="machine"][data-active="true"]').waitFor();
  await editor.locator('[data-insert="rest"]').click();
  const blend = editor.locator('[data-pose-node="blend"]');
  await blend.waitFor();
  const alpha = editor.getByLabel("调整混合权重");
  await alpha.fill("0.25");
  await page.locator('.ag-monitor [data-step="blend"]').filter({ hasText: "25.0%" }).waitFor({ state: "attached" });
  await editor.getByLabel("断开输入 B").click();
  await page.locator(".ag-error").waitFor();
  await page.locator("#animation-play:disabled").waitFor();
  await page.locator(".ag-bar").getByRole("button", { name: "撤销", exact: true }).click();
  await page.locator("#animation-play:enabled").waitFor();
  await editor.getByLabel("断开输入 B").click();
  await page.locator(".ag-error").waitFor();
  await editor.locator('[data-action="fit"]').click();
  const drag = async (from, to) => {
    await from.scrollIntoViewIfNeeded();
    const a = await from.boundingBox(), b = await to.boundingBox();
    assert.ok(a && b);
    await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
    await page.mouse.down();
    await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 10 });
    await page.mouse.up();
  };
  await drag(editor.locator('[data-pose-node="rest"] [data-port="out"]'), blend.locator('[data-port="b"]'));
  await page.locator("#animation-play:enabled").waitFor();
  assert.equal(await page.locator(".ag-error").count(), 0);
  await editor.locator('[data-pose-edge="blend"][data-input="b"]').waitFor({ state: "attached" });
  await editor.getByLabel("选中节点").selectOption("output");
  for (const stage of ["inertial", "gait", "ground"]) {
    await editor.locator('[data-insert="' + stage + '"]').click();
    await editor.locator('[data-pose-node="' + stage + '"][data-active="true"]').waitFor();
    if (stage === "gait") {
      await editor.getByLabel("步幅倍率", { exact: true }).fill("0.95");
      await editor.getByLabel("步幅倍率", { exact: true }).blur();
    }
  }
  await page.locator('.ag-diagnostics [aria-label="运动质量"]').waitFor({ state: "attached" });
}

async function authorSequence(page) {
  const button = name => page.getByRole("button", { name, exact: true });
  await authorPoseGraph(page);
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

async function inspectBranch(page) {
  await page.locator('[data-folder="/assets/animations"]').click();
  await page.locator('[data-package-path="/assets/animations/locomotion"]').dblclick();
  await page.locator("#animation-play:enabled").waitFor();
  await page.getByRole("button", { name: "姿态图", exact: true }).click();
  const field = name => page.getByLabel(name, { exact: true });
  await field("speed").fill("1");
  await field("叠加动作").selectOption({ label: "Fire" });
  await page.getByRole("button", { name: "暂停预览", exact: true }).click();
  await field("预览时间").fill("0.25");
  const frames = [];
  const raw = page.locator(".ag-diagnostics details").filter({ hasText: "完整快照" });
  for (const weight of [1, 0.5, 0]) {
    await field("upperWeight").fill(String(weight));
    for (const node of ["upper", "ik"]) {
      await page.locator(`[data-pose-node="${node}"][data-active="${weight > 0}"]`).waitFor();
    }
    await raw.locator("summary").click();
    const frame = JSON.parse(await raw.locator("pre").innerText());
    await raw.locator("summary").click();
    assert.equal(frame.graph.state, "Move");
    assert.equal(frame.pose_graph.nodes.find(n => n.id === "upperBlend").weight, weight);
    frames.push(frame);
  }
  const [full, half, off] = frames;
  for (const frame of [half, off]) {
    assert.deepEqual(full.samples, frame.samples);
    assert.deepEqual(full.motion, frame.motion);
    assert.equal(full.graph.phase, frame.graph.phase);
  }
  const y = frame => frame.sockets.Muzzle[13];
  assert.ok(y(full) > y(half) && y(half) > y(off), "only the visual branch should lower the gun");
  assert.equal(await page.locator("#animation-save").isDisabled(), true, "preview inputs must not dirty the graph");
}

async function inspectFootwork(page) {
  await page.locator('[data-folder="/assets/animations"]').click();
  await page.locator('[data-package-path="/assets/animations/locomotion"]').dblclick();
  await page.locator("#animation-play:enabled").waitFor();
  await page.getByRole("button", { name: "姿态图", exact: true }).click();
  await page.locator('[data-pose-node="ground"][data-active="true"]').waitFor();
  const field = name => page.getByLabel(name, { exact: true });
  const raw = page.locator(".ag-diagnostics details").filter({ hasText: "完整快照" });
  await raw.locator("summary").click();
  await field("stride").fill("0.92");
  await field("yaw").fill("0.35");
  const sample = async time => {
    await field("预览时间").fill(String(time));
    await page.waitForFunction(t => {
      const text = document.querySelector(".ag-diagnostics details pre")?.textContent;
      if (!text) return false;
      const { graph, quality } = JSON.parse(text);
      return quality && Math.abs(graph.phase - t) < 1e-5 && Math.abs(quality.stride - 0.92) < 1e-5
        && Math.abs(quality.yaw - 0.35) < 1e-5;
    }, time);
    return raw.locator("pre").evaluate(el => JSON.parse(el.textContent));
  };
  const first = await sample(0.125);
  assert.ok(first.quality.locked > 0);
  const other = await sample(0.625);
  assert.notDeepEqual(other.sockets.LeftSole, first.sockets.LeftSole);
  assert.deepEqual(await sample(0.125), first, "a backward seek must reconstruct the same contacts and pose");
  assert.equal(await page.locator("#animation-save").isDisabled(), true);
}

// The scripted drill logs its first pass to the Web gameplay console. Its cue
// numbers can vary by up to seven ticks when the fixed clock catches up.
test("the live range interrupts Reload, blocks early fire at the wall and lets B finish independently", {
  skip: !!process.env.FALX_TEST_CDP_PORT, timeout: 240000 + buildExtraMs,
}, t => runDrill(t, false));

test("scrubbing footwork rebuilds contact history and the live actors execute targeted rolls", {
  skip: !!process.env.FALX_TEST_CDP_PORT, timeout: 240000 + buildExtraMs,
}, t => runDrill(t, true));

async function runDrill(t, locomotion) {
  const project = await createCharacterProject({ scenario: true, locomotion });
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
  if (locomotion) await inspectFootwork(page);
  else await inspectBranch(page);
  await page.getByRole("button", { name: "运行场景", exact: true }).click();
  // Stop is already enabled while the gameplay module compiles. Start the
  // simulation deadline only after the editor has actually entered Play.
  const finished = /Courier A tick 3\d\d.*Reload OK/;
  try {
    await page.locator("#vt-pause:enabled").waitFor({ timeout: 120000 + buildExtraMs });
    if (!events.some(m => finished.test(m))) {
      await page.waitForEvent("console", { predicate: m => finished.test(m.text()), timeout: 30000 });
    }
  } catch (error) {
    console.error(events, errors, server.errors().slice(-1200), (await page.locator("body").innerText()).slice(-1200));
    throw error;
  }
  const trace = events.join("\n");
  assert.match(trace, /Courier A tick \d+ Run .*shots 1 reloads 0 Reload OK/);
  assert.match(trace, /Courier A tick \d+ ReloadInsert .*shots 1 reloads 0 Roll OK/);
  const contact = trace.match(/Courier A tick \d+ Roll (\d+) \/ (\d+) mm STOP shots 1 reloads 0 Fire denied/);
  assert.ok(contact && Number(contact[1]) > Number(contact[2]), trace);
  // The targeted roll turns into the wall. Tangential motion stays legal.
  if (locomotion) assert.match(trace, /Courier B tick \d+ .*shots 1 reloads 1 Roll OK/);
  else assert.equal(Number(contact[2]), 0);
  assert.match(trace, /Courier A tick \d+ Roll .*shots 1 reloads 0 Fire OK/);
  assert.match(trace, /Courier B tick \d+ Run .*shots 0 reloads 1 Fire OK/);
  assert.match(trace, /Courier A tick \d+ .*shots 3 reloads 0 Reload OK/);
  await page.locator("#vt-stop").click();
  assert.deepEqual(errors, []);
}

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
    const blend = graph.pose_graph.nodes.find(n => n.kind === "blend");
    assert.deepEqual([blend.a, blend.b, blend.alpha], ["ik", "rest", 0.25]);
    const nodes = Object.fromEntries(graph.pose_graph.nodes.map(n => [n.kind, n]));
    assert.deepEqual([nodes.inertial.input, nodes.gait.input, nodes.ground.input, nodes.output.input],
      ["blend", "inertial", "gait", "ground"]);
    assert.equal(nodes.gait.stride, 0.95);
    assert.equal(nodes.ground.legs.length, 2);
    assert.equal(graph.ik[0].kind, "limb");
    assert.equal(graph.actions[0].segments[0].name, "Recover");
    assert.equal(graph.actions[0].segments[0].cancel.length, 1);
    await page.locator("#animation-inspect").click({ timeout: 120000 + buildExtraMs });
    await page.getByText("Play · 2 个角色").waitFor();
    await page.locator('.ag-play [data-step="blend"]').filter({ hasText: "25.0%" }).waitFor({ state: "attached" });
    const live = page.locator(".ag-play .ag-weight").filter({ hasText: "Walk" });
    await live.waitFor();
    const actors = page.getByLabel("选择动画实例");
    assert.equal(await actors.locator("option").count(), 2);
    await actors.selectOption({ index: 1 });
    await live.waitFor();
    const panel = page.locator(".ag-play");
    await panel.getByLabel("运动质量", { exact: true }).waitFor();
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
