// Runs only against this worktree's isolated copy and production binaries.
// Build editor and (for --native via FALX_G_NATIVE=1) editor-win first.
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
  const server = launch("target/release/falx-cli.exe", ["serve", "--host","127.0.0.1","--port","19367","--project",project,...(readOnly ? ["--read-only"] : [])]);
  let browser, desktop;
  t.after(async () => {
    await browser?.close();
    for (const child of [desktop,server]) {
      if (child && child.exitCode === null && !child.signalCode) {
        await new Promise(done => {child.once("exit",done);child.kill();});
      }
    }
    await rm(dir, {recursive:true,force:true,maxRetries:10,retryDelay:300});
  });
  await new Promise((done, fail) => {
    server.stdout.on("data", data => { if (String(data).includes(origin)) done(); });
    server.on("exit", () => fail(new Error("server unavailable")));
  });
  if (!native) {
    browser = await chromium.launch({channel:"msedge",headless:true,env});
    return browser.newPage({viewport:{width:1620,height:1020}});
  }
  desktop = launch("dist/editor-win/FalxEditor.exe",[], {
    LOCALAPPDATA:resolve(dir,"local"), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:"--remote-debugging-port=19368",
  });
  for (let i=0; i<60 && !browser; i++) {
    await sleep(300);
    browser = await chromium.connectOverCDP("http://127.0.0.1:19368").catch(()=>null);
  }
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
  const errors = [], requests = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("request", req => {
    const path = new URL(req.url()).pathname;
    if (path.startsWith("/api/project/") || path.endsWith(".fcook")) requests.push(req.method()+" "+path);
  });
  if (!native) await page.goto(origin);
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
  await row(12).click();
  await page.click("#vt-play");
  await page.locator("#vt-pause:enabled").waitFor({timeout:150000});
  await page.click("#vt-pause");
  await page.locator('#vt-play-status[data-status="paused"]').waitFor();
  assert.ok(await page.getByText("运行层级 · 只读").count());
  await row(4).click();
  await page.click("#vt-stop");
  await page.locator('.tree-row.selected[data-id="12"][data-loaded="true"]').waitFor();
  assert.deepEqual(errors,[]);
});
