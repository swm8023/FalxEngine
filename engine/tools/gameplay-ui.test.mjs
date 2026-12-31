import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { buildCli, start, checkWebTransfer } from "./test-cli.mjs";
import { mkdir, readFile, writeFile, cp, mkdtemp, rm } from "node:fs/promises";
import { chromium } from "playwright";
import { resolve } from "node:path";
import { extractExport, validateExport } from "./zip-test-utils.mjs";
import { missing } from "../launchers/web/host/gameplay.js";

async function copyFreshProject(src, dst) {
  await cp(src, dst, { recursive: true, force: true });
  await rm(resolve(dst, ".falx"), { recursive: true, force: true });
}

async function waitForConsoleText(page, needle, timeout = 15000) {
  await page.waitForFunction(
    (text) => (document.querySelector("#logs")?.textContent || "").includes(text),
    needle,
    { timeout }
  );
}

test("Web Play keeps Profiler and links gameplay without shipping Rust symbol names", { timeout: 120000 }, async t => {
  const host = new WebAssembly.Module(await readFile("dist/editor/editor-runtime_bg.wasm"));
  const exports = Object.create(null);
  for (const entry of WebAssembly.Module.exports(host)) exports[entry.name] = true;
  assert.ok(exports.engine_profiler_start && exports.engine_profiler_drain);
  assert.ok(exports.falx_gameplay_select && exports.__indirect_function_table);
  const server = await start(buildCli(), [
    "serve", "--project", "examples/gameplay-ui-demo", "--port", "0", "--host", "127.0.0.1", "--read-only",
  ]);
  t.after(() => server.process.kill());
  const res = await fetch(server.base + "/api/gameplay/build?target=web", { method: "POST", headers: { Origin: server.base } });
  if (!res.ok) assert.fail(await res.text());
  const side = new WebAssembly.Module(await res.arrayBuffer());
  assert.deepEqual(missing(exports, side), []);
  for (const module of [host, side]) {
    assert.equal(WebAssembly.Module.customSections(module, "name").length, 0);
    assert.equal(WebAssembly.Module.customSections(module, "producers").length, 0);
    const symbols = [...WebAssembly.Module.exports(module), ...WebAssembly.Module.imports(module)];
    assert.equal(symbols.find(s => s.name.startsWith("_R")), undefined);
  }
  assert.equal(WebAssembly.Module.customSections(side, "dylink.0").length, 1);
  const [version] = WebAssembly.Module.customSections(side, "falx.build");
  const { gameplayBuild } = await import("../../dist/editor/editor-runtime.js");
  assert.match(gameplayBuild, /^[a-f0-9]{64}$/);
  assert.equal(new TextDecoder().decode(version), gameplayBuild);
});

test("ECS Monitor follows live worlds, freezes frames and separates Play from edit", { timeout: 180000 }, async (t) => {
  await mkdir("build/verification", { recursive: true });
  const project = resolve(await mkdtemp("build/verification/ecs-monitor-"));
  await copyFreshProject("examples/gameplay-ui-demo", project);
  const server = await start(buildCli(), ["serve", "--project", project, "--port", "0", "--host", "127.0.0.1"]);
  t.after(() => server.process.kill());
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1680, height: 1050 } });
  const errors = [];
  page.on("pageerror", err => errors.push(err.message));
  await page.goto(server.base);
  await page.waitForSelector('#viewport[data-pso-warm="true"]', { timeout: 60000 });
  page.setDefaultTimeout(10000);
  await page.click('[data-dock="ecs-monitor"]');
  const panel = page.locator("#ecs-monitor");
  await panel.getByText("step_animations").waitFor();
  const gameRow = panel.locator("tbody tr").filter({ hasText: "GameUpdateSystem" });
  await gameRow.locator(".ecs-current").filter({ hasText: "跳过" }).waitFor();
  await panel.getByText("commit_cells", { exact: true }).waitFor();
  assert.equal(await panel.getAttribute("data-world"), "1");
  assert.ok(Number(await panel.getAttribute("data-entities")) > 0);
  await panel.getByRole("button", { name: "冻结" }).click();
  const frame = await panel.getAttribute("data-frame");
  assert.match(frame, /^\d+$/);
  await panel.getByRole("button", { name: "Archetype", exact: true }).click();
  const poseName = "Pose";
  const rows = panel.locator("tbody tr");
  const poseRows = rows.filter({ has: page.getByText(poseName, { exact: true }) });
  await panel.getByRole("searchbox").fill(poseName);
  await poseRows.first().waitFor();
  const [popup] = await Promise.all([page.waitForEvent("popup"), page.click("#btn-bottom-popout")]);
  await popup.waitForSelector("#ecs-monitor");
  assert.equal(await popup.getByRole("searchbox").inputValue(), poseName);
  await popup.click("[data-redock]");
  assert.equal(await panel.getAttribute("data-frame"), frame);
  await poseRows.first().getByRole("button").click();
  assert.match(await panel.getByRole("searchbox").inputValue(), /^T\d+$/);
  assert.equal(await rows.count(), 1);
  assert.equal(await poseRows.count(), 1);
  await panel.getByRole("button", { name: "组件", exact: true }).click();
  await poseRows.getByRole("button").click();
  assert.match(await panel.getByRole("searchbox").inputValue(), /^#\d+$/);
  const filteredCount = await rows.count();
  assert.ok(filteredCount > 0);
  assert.equal(await poseRows.count(), filteredCount);
  await panel.getByRole("button", { name: "性能分析" }).click();
  await panel.getByRole("button", { name: "继续" }).click();
  await page.click("#vt-play");
  await gameRow.locator(".ecs-current").filter({ hasText: /[0-9]/ }).waitFor();
  assert.equal(await panel.getAttribute("data-world"), "4");
  await panel.locator(".ecs-history button").click();
  await panel.getByRole("button", { name: "继续" }).waitFor();
  const peak = await panel.locator(".ecs-history button").innerText();
  assert.ok((await panel.locator(".ecs-timebar b").innerText()) === peak.replace("峰值 ", ""));
  await panel.getByRole("button", { name: "继续" }).click();
  await gameRow.locator(".ecs-current").filter({ hasText: /[0-9]/ }).waitFor();
  await page.click("#vt-pause");
  await gameRow.locator(".ecs-current").filter({ hasText: "跳过" }).waitFor();
  await panel.locator("tbody tr").filter({ hasText: "commit_cells" }).locator(".ecs-current").filter({ hasText: /[0-9]/ }).waitFor();
  await panel.getByText("propagate_dirty_transforms", { exact: true }).waitFor();
  assert.equal(await panel.getAttribute("data-world"), "4");
  await page.click("#vt-stop");
  await page.waitForSelector('#ecs-monitor[data-world="1"]');
  await panel.getByText("step_animations").waitFor();
  assert.deepEqual(errors, []);
});

test("Editor PIE: Play/Pause/Stop/Esc, all mainstream ECS-UI widgets, multi-map GameInstance, lossless restore, Rust behavior reload and compile error recovery", { timeout: 240000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/gameplay-ui-pie-");
  const projectDir = resolve(root, "gameplay-ui-demo");
  await copyFreshProject("examples/gameplay-ui-demo", projectDir);
  // Only the explicit Hard binding may read a texture when Arena becomes active.
  const art = "923034cc-b7ae-5d89-856b-d0e809f878ee";
  for (const suffix of ["", ".meta"]) {
    await cp("examples/small-scene/assets/textures/stone_albedo.png" + suffix,
      resolve(projectDir, "assets/textures/arena.png" + suffix));
  }
  const optionalArt = "23ac9e66-f57e-4ecb-a7d1-14ae0fb129f1";
  const textures = resolve(projectDir, "assets/textures");
  await cp(resolve(textures, "arena.png"), resolve(textures, "optional.png"));
  const meta = await readFile(resolve(textures, "arena.png.meta"), "utf8");
  await writeFile(resolve(textures, "optional.png.meta"), meta.replace(art, optionalArt));
  const arenaScript = resolve(projectDir, "gameplay/arena_mode.rs");
  const arenaScene = resolve(projectDir, "assets/scenes/arena.scene.toml");
  await writeFile(arenaScript, "// @property art hard_asset:Texture\n// @property optional_art asset\n" + await readFile(arenaScript, "utf8"));
  await writeFile(arenaScene, (await readFile(arenaScene, "utf8"))
    .replace("overrides = {", `overrides = { art = { asset = "${art}" }, optional_art = { asset = "${optionalArt}" },`));
  const titleBehaviorPath = resolve(projectDir, "gameplay/title_mode.rs");
  const titleBehaviorOrig = await readFile(titleBehaviorPath, "utf8");
  await writeFile(
    titleBehaviorPath,
    '// @ui { "label": "旋转速度", "widget": "slider", "min": 0, "max": 10, "unit": "rad/s", "tooltip": "每秒绕 Y 轴旋转速度" }\n' +
      "// @property spin_speed float = 1.25\n" +
      titleBehaviorOrig
  );
  const cli = buildCli();
  const server = await start(cli, ["serve", "--project", projectDir, "--port", "0", "--host", "127.0.0.1"]);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1680, height: 1050 } });
    const pageErrors = [];
    page.on("pageerror", err => pageErrors.push(err.message));
    let arenaReads = 0;
    let optionalReads = 0;
    page.on("request", req => {
      if (req.url().includes(art + ".fcook")) arenaReads++;
      if (req.url().includes(optionalArt + ".fcook")) optionalReads++;
    });

    await page.goto(server.base);
    await page.locator("#loading").waitFor({ state: "hidden", timeout: 60000 });
    await page.waitForFunction(
      () => document.querySelector("#viewport")?.dataset.psoWarm === "true",
      undefined,
      { timeout: 60000 }
    );

    // Inspect the two independently editable component bindings and open a read-only layout.
    await page.locator('[data-folder="/gameplay"]').waitFor({ timeout: 10000 });
    await page.locator("#objects .tree-row").filter({ hasText: "Controller" }).first().click();
    await page.locator('[data-binding="1"]').waitFor();
    assert.equal(await page.locator('[aria-label="ui"]').getAttribute("data-entity-id"), "6");
    // Verify behavior // @ui {...} rich JSON metadata renders slider, label, unit, and inline tooltip.
    const spinField = page.locator('[data-binding="1"] [data-field="spin_speed"]');
    await spinField.waitFor({ state: "visible" });
    assert.match(await spinField.locator(".prop-label-text").innerText(), /旋转速度/);
    assert.equal(await spinField.locator('input[type="range"]').inputValue(), "1.25");
    assert.match(await spinField.locator(".drag-num-unit").innerText(), /rad\/s/);
    await page.locator("#inspector-toggle-descriptions").click();
    assert.match(await spinField.locator(".prop-inline-desc").innerText(), /每秒绕 Y 轴旋转速度/);
    await page.locator("#inspector-toggle-descriptions").click();
    assert.equal(await spinField.locator(".prop-inline-desc").count(), 0);
    await page.locator('#ins-add-component[aria-label="添加组件"]').click();
    await page.locator('.add-comp-popover input[type="search"]').fill("仅编辑器");
    await page.locator('[data-component-add="falx.editor_only"]').click();
    await page.locator('[aria-label="移除 仅编辑器"]').waitFor();
    await page.keyboard.press("Control+z");
    await page.locator('[aria-label="移除 仅编辑器"]').waitFor({state:"detached"});
    await page.locator("#objects .tree-row").filter({hasText:"HUD"}).first().click();
    for (const button of ["#delete-object", '[aria-label="移除 UiDocument"]']) {
      await page.locator(button).click();
      const dialog = page.locator('#falx-confirm-dialog[role="dialog"]');
      await dialog.waitFor({ state: "visible" });
      const warning = await dialog.innerText();
      await dialog.locator("#falx-confirm-cancel").click();
      await dialog.waitFor({ state: "detached" });
      assert.match(warning, /Controller .*overrides\.ui.*#6/);
      assert.equal(await page.locator("#saved-state").textContent(), "已保存");
    }
    await page.getByText("只读预览", {exact:true}).click();
    await page.locator('[aria-label="UI 只读预览"]').waitFor();
    await page.waitForFunction(() => document.querySelector("#viewport").dataset.assetsSettled === "true");
    await page.evaluate(async () => {
      for (let i=0; i<5; i++) await new Promise(resolve => requestAnimationFrame(resolve));
    });
    await page.screenshot({path:resolve(root,"ui-readonly.png")});
    await page.locator('[data-folder="/assets/ui"]').click();
    await page.locator('[data-kind="UiLayout"][data-package-path="/assets/ui/arena_hud"]').first().click();
    await page.locator('.tab.active[data-tab^="ui:"]').getByText(/arena_hud/).waitFor();
    await page.locator('.tab[data-tab="scene"]').click();
    await page.locator('[data-field="asset"]').waitFor();
    assert.equal(await page.locator("#saved-state").textContent(),"已保存");

    // 2. Make an unsaved edit in Edit mode (add a Cube) so we can prove PIE preserves edit state + undo stack.
    const countBefore = await page.locator("#objects .tree-row").count();
    await page.locator("#hier-add-btn").click();
    await page.locator("#add-cube").click();
    assert.equal(await page.locator("#objects .tree-row").count(), countBefore + 1);
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");

    // Open console panel so we can inspect gameplay logs.
    await page.locator('[data-dock="console"]').click();
    await page.locator("#logs").waitFor({ timeout: 5000 });

    // 3. Enter Play Mode (PIE).
    await page.locator("#vt-play").click();
    await page.locator('#vt-play-status[data-status="playing"]').waitFor({ timeout: 15000 });
    await page.locator("#hierarchy-play-lock").waitFor({ timeout: 10000 });
    await page.locator("#inspector-play-lock").waitFor({ timeout: 10000 });
    assert.equal(await page.locator(".scene-overlay").count(), 0, "gizmos/grid overlay must be hidden during Play");
    await waitForConsoleText(page, "TITLE_STARTED");

    const vp = page.locator("#viewport");
    const box = await vp.boundingBox();
    assert.ok(box && box.width > 500 && box.height > 460, `unexpected viewport box ${JSON.stringify(box)}`);
    const clickVp = async (x, y) => {
      await page.mouse.move(box.x + x, box.y + y);
      await page.mouse.down();
      await page.waitForTimeout(40);
      await page.mouse.up();
      await page.waitForTimeout(60);
    };

    // 4. Exercise EVERY mainstream ECS-UI widget + UI-before-Gameplay input capture!
    // TextInput (x=200, y=105): click, backspace + type "Z", press Space while focused -> UI_CAPTURED_SPACE.
    await clickVp(200, 105);
    await page.keyboard.press("Backspace");
    await page.keyboard.type("Z");
    await waitForConsoleText(page, "EVENT:text_changed:ExploreZ");
    await page.keyboard.press("Space");
    await waitForConsoleText(page, "UI_CAPTURED_SPACE");
    // Space also inserts a space into focused TextInput; backspace trims it back to "ExploreZ".
    await page.keyboard.press("Backspace");
    await waitForConsoleText(page, "EVENT:text_changed:ExploreZ");

    // RadioButton "Hard" (x=273, y=145)
    await clickVp(273, 145);
    await waitForConsoleText(page, "EVENT:radio:hard");

    // Dropdown (x=200, y=184), then option 2 "Ultra" (x=200, y=280)
    await clickVp(200, 184);
    await clickVp(200, 280);
    await waitForConsoleText(page, "EVENT:dropdown:Ultra");

    // Slider drag (x=100 -> 300, y=221)
    await page.mouse.move(box.x + 100, box.y + 221);
    await page.mouse.down();
    await page.mouse.move(box.x + 300, box.y + 221, { steps: 5 });
    await page.mouse.up();
    await waitForConsoleText(page, "EVENT:slider:");

    // Checkbox (x=50, y=256) and Toggle (x=106, y=256)
    await clickVp(50, 256);
    await waitForConsoleText(page, "EVENT:checkbox:true");
    await clickVp(106, 256);
    await waitForConsoleText(page, "EVENT:toggle:false");

    // ScrollView wheel scroll (x=200, y=340)
    await page.mouse.move(box.x + 200, box.y + 340);
    await page.mouse.wheel(0, 60);
    await page.waitForTimeout(60);

    // Modal open (btn_open_help at x=300, y=403) + Escape closes modal WITHOUT exiting PIE!
    await clickVp(300, 403);
    await waitForConsoleText(page, "EVENT:modal_opened");
    await page.waitForTimeout(160);
    await page.keyboard.press("Escape");
    await waitForConsoleText(page, "EVENT:modal_closed");
    assert.equal(await vp.getAttribute("data-play-status"), "playing", "Escape captured by open Modal must not exit PIE");

    // 5. Multi-map transition: Enter Arena (btn_enter_arena at x=131, y=403) & verify GameInstance persistence!
    assert.equal(arenaReads, 0, "entering Play must not load Arena assets");
    const arenaResponse = page.waitForResponse(res => res.url().includes(art + ".fcook"));
    await clickVp(131, 403);
    await waitForConsoleText(page, "TITLE_STOPPED");
    await waitForConsoleText(page, "ARENA_STARTED:ExploreZ:hard");
    assert.ok((await arenaResponse).ok());
    assert.equal(arenaReads, 1, "entering Arena must request its own texture once");

    // Arena HUD button Pulse +1 (x=395, y=45)
    await clickVp(395, 45);
    await waitForConsoleText(page, "ARENA_PULSE:1");

    // 6. Pause / Resume / Shift+Esc Exit + Lossless Edit World Restore
    await page.locator("#vt-pause").click();
    await page.locator('#vt-play-status[data-status="paused"]').waitFor({ timeout: 5000 });
    await page.locator("#vt-pause").click();
    await page.locator('#vt-play-status[data-status="playing"]').waitFor({ timeout: 5000 });

    await page.keyboard.press("Shift+Escape");
    await page.locator("#vt-play").waitFor({ timeout: 10000 });
    assert.equal(await vp.getAttribute("data-play-status"), "editing");
    assert.equal(await page.locator(".scene-overlay").count(), 1, "scene overlay must return after Stop");
    assert.equal(await page.locator("#objects .tree-row").count(), countBefore + 1, "unsaved edit entity must survive PIE");
    assert.equal(await page.locator("#saved-state").textContent(), "未保存");

    assert.equal(arenaReads, 1, "the active Hard binding must share one request");
    assert.equal(optionalReads, 0, "holding a Soft UID must never trigger a request");
    // Undo still works after PIE!
    await page.locator("#undo").click();
    await page.waitForFunction(
      (expected) => document.querySelectorAll("#objects .tree-row").length === expected,
      countBefore,
      { timeout: 5000 }
    );

    // A broken edit must leave the editor idle, without executing stale code.
    const behaviorPath = resolve(projectDir, "gameplay/title_mode.rs");
    const source = await readFile(behaviorPath, "utf8");
    await writeFile(behaviorPath, source + "\ncompile_error!(\"BROKEN_BEHAVIOR\");\n");
    await page.locator("#vt-play").click();
    await waitForConsoleText(page, "BROKEN_BEHAVIOR");
    assert.equal(await page.locator("#vt-play").count(), 1);
    // A project may register its own components and systems on the engine schedule.
    const changed = source.replace('ctx.log("TITLE_STARTED");', `
      #[derive(falx_runtime::ecs::Component)]
      struct Counter(u32);
      ctx.world.ecs.spawn(Counter(0));
      ctx.world.systems.add_systems(|mut counters: falx_runtime::ecs::Query<&mut Counter>| {
          for mut value in &mut counters { value.0 += 1; }
      });
      ctx.world.systems.run(&mut ctx.world.ecs);
      let value = ctx.world.ecs.query::<&Counter>().iter(&ctx.world.ecs).next().unwrap().0;
      ctx.log(format!("HOT_RELOAD_OK:{value}"));`);
    await writeFile(behaviorPath, changed);
    await page.locator("#vt-play").click();
    await waitForConsoleText(page, "HOT_RELOAD_OK:1");
    // Uncaptured Esc exits Play Mode cleanly when no Modal/TextInput has focus.
    await page.waitForTimeout(160);
    await page.keyboard.press("Escape");
    await page.locator("#vt-play").waitFor({ timeout: 10000 });

    assert.deepEqual(pageErrors, [], `unexpected page errors: ${pageErrors.join("\n")}`);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});

// Switching between embedded and remote Gameplay can trigger a full release link.
const exportTimeout = 20 * 60_000;
test("Web Export of gameplay-ui-demo emits unified boot.json, launches entry_scene in Play mode, renders UI, and transitions to Arena", { timeout: exportTimeout + 120_000 }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/gameplay-ui-export-");
  const cli = buildCli();
  const zipPath = resolve(root, "gameplay-ui-web.zip");
  execFileSync(cli, ["export", "--platform", "web", "--project", "examples/gameplay-ui-demo", "--output", zipPath], {
    stdio: "inherit",
    timeout: exportTimeout,
    windowsHide: true,
  });

  const zipBytes = await readFile(zipPath);
  const entries = validateExport(zipBytes, "web");
  const boot = JSON.parse(new TextDecoder().decode(entries.get("boot.json")));
  assert.equal(boot.entry_scene, "a1000001-0000-4000-8000-000000000001");
  assert.equal(boot.scenes["/assets/scenes/title"], "a1000001-0000-4000-8000-000000000001");
  assert.equal(boot.scenes["/assets/scenes/arena"], "a1000001-0000-4000-8000-000000000002");
  assert.equal(boot.ui_layouts["/assets/ui/title"], "a1000002-0000-4000-8000-000000000001");
  assert.equal(boot.ui_layouts["/assets/ui/arena_hud"], "a1000002-0000-4000-8000-000000000002");

  const webDir = resolve(root, "web-player");
  await extractExport(zipPath, webDir, "web");
  const webServerExe = resolve(webDir, process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server");
  const server = await start(webServerExe, ["--directory", webDir, "--port", "0", "--host", "127.0.0.1"]);
  let browser;
  try {
    await checkWebTransfer(server.base, "runtime_bg.wasm", entries.get("runtime_bg.wasm"));
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
    const pageErrors = [];
    page.on("pageerror", err => pageErrors.push(err.message));

    await page.goto(server.base);
    await page.waitForFunction(
      () =>
        window.__falxEngine?.exports.engine_status() === 2 &&
        document.querySelector("canvas")?.dataset.assetsSettled === "true" &&
        document.querySelector("canvas")?.dataset.psoWarm === "true",
      undefined,
      { timeout: 60000 }
    );
    await page.waitForFunction(
      () => (window.__falxEngine?.playState()?.logs || []).includes("TITLE_STARTED"),
      undefined,
      { timeout: 15000 }
    );

    // Click Enter Arena (x=131, y=403) inside standalone Web Player and confirm async map switch!
    const box = await page.locator("canvas").boundingBox();
    await page.mouse.move(box.x + 131, box.y + 403);
    await page.mouse.down();
    await page.waitForTimeout(40);
    await page.mouse.up();

    await page.waitForFunction(
      () => (window.__falxEngine?.playState()?.logs || []).some((l) => l.includes("ARENA_STARTED:Explorer:normal")),
      undefined,
      { timeout: 20000 }
    );
    const finalState = await page.evaluate(() => window.__falxEngine.playState());
    assert.equal(finalState.active_scene, "a1000001-0000-4000-8000-000000000002");
    assert.deepEqual(finalState.errors, []);
    assert.deepEqual(pageErrors, []);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});
