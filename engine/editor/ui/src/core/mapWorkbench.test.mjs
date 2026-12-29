// Runs only against this worktree's isolated copy and production binaries.
// Build the Web editor first. FALX_CLI and FALX_EDITOR_WIN can point to
// isolated executables. FALX_G_NATIVE=1 runs the same checks on WebView2.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { cp, mkdir, mkdtemp, rm } from "node:fs/promises";
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright";

const native = process.env.FALX_G_NATIVE === "1";
const readOnly = process.env.FALX_G_READONLY === "1";
const root = resolve("build/verification/ecs-v2-g-ui");
const address = "127.0.0.1:19367";
const origin = "http://" + address;
const cli = resolve(process.env.FALX_CLI || "target/release/falx-cli.exe");
const editor = resolve(process.env.FALX_EDITOR_WIN || "dist/editor-win/FalxEditor.exe");

async function start(t) {
  await mkdir(root, {recursive:true});
  const dir = await mkdtemp(root + "/run-");
  const project = resolve(dir, "world");
  await cp("examples/world-streaming-demo", project, { recursive:true, filter: p => !p.endsWith(".falx") });
  const env = {...process.env, TEMP:dir, TMP:dir};
  for (const key of ["CARGO_TARGET_DIR","CARGO_BUILD_TARGET_DIR","CARGO_BUILD_BUILD_DIR","FALX_TEST_TARGET_DIR"]) delete env[key];
  function launch(exe, args, extra = {}) {
    return spawn(exe, args, {cwd:process.cwd(), windowsHide:true, env:{...env,...extra}, stdio:["ignore","pipe","inherit"]});
  }
  const server = launch(cli, ["serve", "--host","127.0.0.1","--port","19367","--project",project,...(readOnly ? ["--read-only"] : [])]);
  let browser, desktop;
  t.after(async () => {
    await browser?.close();
    for (const child of [desktop,server]) {
      if (child && child.pid && child.exitCode === null && !child.signalCode) {
        await new Promise(done => {child.once("exit",done);child.kill();});
      }
    }
    await rm(dir, {recursive:true,force:true,maxRetries:10,retryDelay:300});
  });
  await new Promise((done, fail) => {
    server.stdout.on("data", data => { if (String(data).includes(origin)) done(); });
    server.once("error", fail);
    server.on("exit", () => fail(new Error("server unavailable")));
  });
  if (!native) {
    browser = await chromium.launch({channel:"msedge",headless:true,env});
    return browser.newPage({viewport:{width:1620,height:1020}});
  }
  desktop = launch(editor,[], {
    LOCALAPPDATA:resolve(dir,"local"), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:"--remote-debugging-port=19368",
  });
  for (let i=0; i<60 && !browser; i++) {
    await sleep(300);
    browser = await chromium.connectOverCDP("http://127.0.0.1:19368").catch(()=>null);
  }
  if (!browser) throw new Error("WebView2 debug endpoint did not start");
  const pages = () => browser.contexts().flatMap(c => c.pages());
  for (let i=0; i<100; i++) {
    const login = pages().find(p=>p.url().includes("falx-start.invalid"));
    if (login) {
      await login.fill("#addr",address);
      await login.click("#submit");
      break;
    }
    await sleep(200);
  }
  for (let i=0; i<100; i++) {
    const page = pages().find(p => p.url().startsWith(origin));
    if (page) return page;
    await sleep(300);
  }
  throw new Error("WebView did not attach");
}

test("real Map session, cold focus, Play, pause and edit restoration", {
  skip: process.env.FALX_G_UI !== "1", timeout:240000,
}, async t => {
  const page = await start(t);
  try {
    await exercise(page);
  } catch (failure) {
    const body = await page.locator("body").innerText({timeout:1500}).catch(()=>"");
    t.diagnostic(body.slice(-1300));
    throw failure;
  }
});

async function exercise(page) {
  const errors = [], requests = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("request", req => {
    const path = new URL(req.url()).pathname;
    if (path.startsWith("/api/project/") || path.endsWith(".fcook")) requests.push(req.method()+" "+path);
  });
  let attempts = 0;
  if (!native) {
    await page.route("**/api/project/map", async route => {
      if (route.request().method() === "POST" && ++attempts === 1)
        await route.fulfill({status:503,body:"temporary failure"});
      else await route.continue();
    });
    await page.goto(origin);
  }
  const row = id => page.locator('.tree-row[data-id="'+id+'"]');
  await page.locator('.tree-row[data-id="11"][data-loaded="true"]').waitFor({timeout:90000});
  await sleep(1300);
  assert.equal(await row(15).getAttribute("data-loaded"), "false");
  requests.length = 0;
  await row(15).click();
  await sleep(700);
  assert.deepEqual(requests.filter(r=>r.includes("/map/")),[]);
  await page.keyboard.press("f");
  await page.locator('.tree-row[data-id="15"][data-loaded="true"]').waitFor();
  await sleep(1500);
  const reads = requests.filter(r=>r.includes("/map/")).length;
  assert.ok(reads>0);
  console.log({native,readOnly,focusReads:reads});
  if (!native) assert.ok(attempts >= 2);
  const revision = async () => (await (await page.request.get(origin+"/api/project/bootstrap")).json()).revision;
  const original = await revision();
  const material = n => "c3000003-0000-4000-8000-"+String(n).padStart(12,"0");
  const binding = page.locator("[data-binding]");
  const committed = n => binding.getByText(material(n),{exact:false}).waitFor({timeout:9000});
  const assertDraw = async (lod, n) => {
    assert.equal(await page.locator('[data-tier="'+lod+'"] [data-material]').getAttribute("data-material"),material(n));
  };
  requests.length = 0;
  await row(12).click();
  await committed(5);
  const mesh = page.locator("[data-mesh]");
  const logical = await mesh.getAttribute("data-mesh");
  const filter = page.getByLabel("查看 LOD");
  for (const lod of [0,1,2]) {
    await filter.selectOption(String(lod));
    assert.equal(await page.locator("[data-tier]").count(),1);
    await assertDraw(lod,5-lod);
  }
  await filter.selectOption("all");
  const tierFlags = lod => page.locator('[data-tier="'+lod+'"] .mesh-flags');
  await tierFlags(0).getByText("当前",{exact:true}).waitFor();
  assert.equal(await revision(),original);
  assert.deepEqual(requests,[]);
  const override = slot => page.locator('[data-override="'+slot+'"][data-slot="main"]');
  async function set(slot,n) {
    const control = override(slot);
    await control.getByText("设置",{exact:true}).click();
    await control.locator("select").selectOption(material(n));
  }
  if (readOnly) {
    assert.equal(await override("shared").getByText("设置").isEnabled(),false);
  } else {
    await set("shared",6);
    await committed(6);
    for (const lod of [0,1,2]) await assertDraw(lod,6);
    await set(1,7);
    await assertDraw(1,7);
    await assertDraw(0,6);
    await override(1).getByText("恢复继承").click();
    await assertDraw(1,6);
    await page.keyboard.press("Control+z");
    await assertDraw(1,7);
    // Saving a model remounts the map. A dirty scene must block that write
    // before PUT so neither the editor state nor the shared source changes.
    const writes = () => requests.filter(r => r.startsWith("PUT "));
    const before = writes();
    await page.getByRole("button", {name:"编辑模型默认值", exact:true}).click();
    await page.getByLabel("槽名称 main",{exact:true}).fill("Unsaved draft");
    await page.getByRole("button",{name:"保存模型并重载地图",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"保存工程与地图修改"}).waitFor();
    assert.deepEqual(writes(), before);
    await page.locator("[data-mesh]").locator("..").getByRole("button",{name:"取消",exact:true}).click();
    await assertDraw(1,7);
  }
  const wheel = deltaY => page.locator("#viewport").dispatchEvent("wheel",{deltaY});
  for(let n=0;n<9 && !(await binding.innerText()).includes("当前 LOD1");n++){
    await wheel(400);
    await sleep(400);
  }
  await committed(readOnly ? 4 : 7);
  await tierFlags(1).getByText("当前",{exact:true}).waitFor();
  await tierFlags(1).getByText("目标",{exact:true}).waitFor();
  assert.equal(await mesh.getAttribute("data-mesh"),logical);
  console.log({logical, revision:original, binding:await binding.innerText()});
  assert.equal(await revision(),original);
  // Send a real transform through the JS bridge, both in the Play snapshot
  // and in the later PUT. This row has no HLOD membership.
  const moved = page.locator("#px");
  const waitForX = x => page.waitForFunction(expected =>
    document.getElementById("px")?.valueAsNumber === expected, x, {timeout:12000});
  if (!readOnly) {
    await row(9).dblclick();
    await waitForX(18);
    await moved.fill("6400");
    await moved.press("Enter");
    await waitForX(6400);
    await row(12).click();
    await assertDraw(1,7);
  }
  await page.click("#vt-play");
  await page.locator('#vt-pause:enabled, #vt-play-status[data-status="faulted"]')
    .or(page.getByText(/启动 Play Mode 失败/)).first().waitFor({timeout:150000});
  assert.ok(await page.locator("#vt-pause:enabled").isVisible(), "Play did not start");
  await page.click("#vt-pause");
  await page.locator('#vt-play-status[data-status="paused"]').waitFor();
  assert.ok(await page.getByText("运行层级 · 只读").count());
  await row(4).click();
  assert.ok(await page.locator("#ins-name").isDisabled());
  await page.click("#vt-stop");
  await page.locator('.tree-row.selected[data-id="12"][data-loaded="true"]').waitFor();
  if (!readOnly) {
    await assertDraw(1,7);
    assert.equal(await revision(),original);
    await row(9).click();
    await waitForX(6400);
    await row(12).click();
    await assertDraw(1,7);
    const saved = page.waitForResponse(r=>r.request().method()==="PUT" && r.url().endsWith("/api/project/map"),{timeout:9000});
    await page.keyboard.press("Control+s");
    const result = await saved;
    assert.ok(result.ok(),(await result.text()).slice(0,350));
    await sleep(700);
    assert.notEqual(await revision(),original);
    const ui = await page.innerText("body");
    assert.ok(ui.includes("已保存"),ui.slice(0,230)+" … "+ui.slice(-550));
    if (!native) {
      await page.reload();
      await page.locator('.tree-row[data-id="11"][data-loaded="true"]').waitFor();
      await row(15).dblclick();
      await page.locator('.tree-row[data-id="12"][data-loaded="true"]').waitFor();
      await row(12).click();
      await committed(6);
      await assertDraw(1,7);
    }
  }
  // Editing the shared source is an explicit action. Validate the frozen
  // base hash and ensure re-cooking the Map keeps instance overrides intact.
  const definitionButton = page.getByRole("button", {name:"编辑模型默认值", exact:true});
  if (readOnly) {
    assert.equal(await definitionButton.count(), 0);
  } else {
    const path = "assets/meshes/" + logical + ".mesh.toml";
    await definitionButton.click();
    const name = page.getByLabel("槽名称 main",{exact:true});
    await name.fill("Tower shared material");
    const [write, reopen] = await Promise.all([
      page.waitForResponse(r=>r.request().method()==="PUT" && r.url().endsWith("/api/project/files")),
      page.waitForResponse(r=>r.request().method()==="POST" && r.url().endsWith("/api/project/map")),
      page.getByRole("button",{name:"保存模型并重载地图",exact:true}).click(),
    ]);
    assert.ok(write.ok(), (await write.text()).slice(0, 256));
    assert.ok(reopen.ok());
    const payload = write.request().postDataJSON();
    assert.deepEqual(Object.keys(payload.writes),[path]);
    assert.match(payload.writes[path],/Tower shared material/);
    assert.match(payload.base_hashes[path],/^[a-f0-9]{64}$/);
    // The original camera starts outside this Cell. Reopening this same Map
    // must keep both the current viewport and the selected tower without a refocus.
    await page.getByText("模型定义已保存并重新挂载地图", {exact:true}).first().waitFor();
    await page.locator('.tree-row.selected[data-id="12"][data-loaded="true"]').waitFor();
    await page.getByText("Tower shared material · main", {exact:true}).waitFor();
    await assertDraw(1,7);
  }
  const afterSave = await revision();
  const tier = page.locator('[data-tier="1"]');
  await tier.getByText("预览几何").click();
  await page.locator('.editor-tab.active[data-tab^="model:"]').waitFor({timeout:8000});
  await page.locator('[data-tab="scene"]').click();
  await row(12).click();
  const editAsset = tier.getByText("编辑材质资产");
  if (readOnly) assert.ok(await editAsset.isDisabled());
  else {
    await editAsset.click();
    await page.locator('.editor-tab.active[data-tab="material:'+material(7)+'"]').waitFor({timeout:8000});
  }
  assert.equal(await revision(),afterSave);
  if (!readOnly) {
    await page.locator('[data-tab="scene"]').click();
    await page.locator('.tree-row[data-id="9"][data-loaded="false"]').waitFor();
    await row(9).dblclick();
    await waitForX(6400);
    console.log({native, restoredX:await moved.inputValue()});
  }
  assert.deepEqual(errors,[]);
}
