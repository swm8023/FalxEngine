import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { build } from "vite";

// Keep acknowledgement separate from a request so rejected edits are observable.
const fixture = `
  import React from "react";
  import { flushSync } from "react-dom";
  import { createRoot } from "react-dom/client";
  import "@/styles/tokens.css";
  import "@/styles/components.css";
  import "@/styles/properties.css";
  import { DEFAULT_SUN_CASCADES, SunCascadesSettings } from "@/panels/SunCascadesSettings";

  const root = createRoot(document.getElementById("panel"));
  const commits = [];
  let props = { value: DEFAULT_SUN_CASCADES, activeCount: null, resetKey: 0, disabled: false };
  window.takeCommits = () => commits.splice(0);
  function commit(next) {
    commits.push(next);
    if (window.acknowledge) window.update({ value: next });
  }
  window.update = patch => {
    props = { ...props, ...patch };
    Object.freeze(props.value);
    flushSync(() => root.render(<SunCascadesSettings {...props} onCommit={commit} />));
  };
  window.update({});
`;

async function mount(t, entry = fixture) {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const verification = join(root, "../../../build/verification");
  await mkdir(verification, { recursive: true });
  const dir = await mkdtemp(join(verification, "render-csm-ui-"));
  const previous = ["TMPDIR", "TEMP", "TMP"].map(key => [key, process.env[key]]);
  let context;
  t.after(async () => {
    try {
      await context?.close();
    } finally {
      for (const [key, value] of previous) {
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      }
      await rm(dir, { recursive: true, force: true, maxRetries: 3 });
    }
  });
  for (const [key] of previous) process.env[key] = dir;
  const input = "sun-cascades.tsx";
  const { output } = await build({
    configFile: false, root, logLevel: "silent", publicDir: false, cacheDir: join(dir, "vite"),
    resolve: { alias: { "@": root + "src" } },
    plugins: [{
      name: "sun-cascades",
      resolveId: id => id === input ? input : null,
      load: id => id === input ? entry : null,
    }],
    build: {
      write: false, outDir: dir, cssCodeSplit: false,
      rollupOptions: { input, output: { format: "iife", inlineDynamicImports: true } },
    },
  });
  context = await chromium.launchPersistentContext(join(dir, "profile"), {
    channel: process.platform === "win32" ? "msedge" : undefined,
    headless: true, offline: true, viewport: { width: 300, height: 380 },
    args: ["--disable-gpu", "--disable-gpu-compositing", "--disable-webgl", "--disable-webgl2",
      "--disable-webgpu", "--disable-features=WebGPU,Vulkan"],
  });
  const page = context.pages()[0];
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.stack ?? error.message));
  await page.setContent('<div id="panel"></div>');
  await page.addStyleTag({ content: output.find(o => o.fileName.endsWith(".css")).source });
  await page.addScriptTag({ content: output.find(o => o.isEntry).code });
  assert.deepEqual(errors, []);
  return page;
}

test("SunCascadesSettings", async t => {
  const page = await mount(t);
  const update = patch => page.evaluate(data => window.update(data), patch);
  const take = () => page.evaluate(() => window.takeCommits());
  const count = page.getByRole("combobox", { name: "方向光阴影级数" });
  const distance = page.getByRole("spinbutton", { name: "覆盖距离（米）" });
  const overlap = page.getByRole("spinbutton", { name: "过渡比例" });
  const status = page.getByRole("status");
  const defaults = { count: 1, distance: 100, overlap: 0.1 };
  const multi = { count: 4, distance: 321.125, overlap: 0.25 };
  const values = async () => [await count.inputValue(), await distance.inputValue(), await overlap.inputValue()];

  await t.test("请求受控，单级保留距离和过渡，实际级数不回写", async () => {
    assert.deepEqual(await values(), ["1", "100", "0.1"]);
    assert.ok(await distance.isDisabled() && await overlap.isDisabled());
    assert.match(await status.innerText(), /主场景相机.*暂无/);
    await count.selectOption("4");
    assert.deepEqual(await take(), [{ ...defaults, count: 4 }]);
    assert.equal(await count.inputValue(), "1");
    await update({ value: multi });
    for (const [activeCount, expected] of [[0, /无方向光阴影/], [1, /实际 1 级.*回退/],
      [2, /实际 2 级.*回退/], [4, /实际 4 级$/], [null, /暂无/]]) {
      await update({ activeCount });
      assert.match(await status.innerText(), expected);
      assert.equal(await count.inputValue(), "4");
    }
    assert.deepEqual(await take(), []);
    await count.selectOption("1");
    assert.deepEqual(await take(), [{ ...multi, count: 1 }]);
    await update({ value: { ...multi, count: 1 }, activeCount: 4 });
    assert.doesNotMatch(await status.innerText(), /回退/);
    assert.ok(await distance.isDisabled() && await overlap.isDisabled());
    await count.selectOption("2");
    assert.deepEqual(await take(), [{ ...multi, count: 2 }]);
  });

  await t.test("回车或失焦只提交一次，取消、相同值和非法输入不提交", async () => {
    await update({ value: multi, resetKey: 1 });
    await distance.fill("0.000000123");
    await update({ activeCount: 2 });
    assert.deepEqual(await take(), []);
    await distance.press("Enter");
    await distance.blur();
    assert.deepEqual(await take(), [{ ...multi, distance: 1.23e-7 }]);
    assert.equal(await distance.inputValue(), "321.125");
    await distance.fill("123456789.125");
    await distance.press("Tab");
    assert.deepEqual(await take(), [{ ...multi, distance: 123456789.125 }]);
    for (const n of [0, 1e-60, 0.0000001, 0.5]) {
      await overlap.fill(String(n));
      await overlap.blur();
      assert.deepEqual(await take(), [{ ...multi, overlap: n }]);
    }
    await overlap.fill("0.37");
    await overlap.press("Escape");
    await overlap.blur();
    await distance.fill("321.1250");
    await distance.press("Enter");
    for (const [input, text] of [[distance, "0"], [distance, "-1"], [overlap, ""],
      [overlap, "-0.001"], [overlap, "0.500000001"]]) {
      await input.fill(text);
      assert.equal(await input.getAttribute("aria-invalid"), "true");
      assert.ok(await page.getByRole("alert").isVisible());
      await input.blur();
    }
    assert.deepEqual(await values(), ["4", "321.125", "0.25"]);
    assert.deepEqual(await take(), []);
  });

  await t.test("覆盖距离按 f32 校验上下界，合法数值按输入精度提交", async () => {
    await update({ value: multi, resetKey: "f32" });
    const submit = async text => {
      await distance.fill(text);
      const invalid = await distance.getAttribute("aria-invalid");
      await distance.press("Enter");
      return { invalid, commits: await take() };
    };
    for (const text of ["1e-60", "1e60", "7e-46", "3.4028236e38"]) {
      assert.deepEqual(await submit(text), { invalid: "true", commits: [] }, text);
      assert.equal(await distance.inputValue(), "321.125");
    }
    for (const text of ["7.1e-46", "1e-44", "3.4028235e38", "1.234567891"]) {
      assert.deepEqual(await submit(text), {
        invalid: null, commits: [{ ...multi, distance: Number(text) }],
      }, text);
    }
  });

  await t.test("撤销、重置、同值切工程和禁用会丢弃旧草稿", async () => {
    await update({ value: multi, resetKey: 2 });
    await distance.fill("50");
    await update({ value: { ...multi, distance: 240 } });
    assert.equal(await distance.inputValue(), "240");
    await overlap.fill("0.45");
    await update({ value: defaults });
    assert.deepEqual(await values(), ["1", "100", "0.1"]);
    await update({ value: multi });
    await distance.fill("20");
    await update({ value: multi, resetKey: 3, activeCount: null });
    assert.equal(await distance.inputValue(), "321.125");
    await overlap.fill("0.3");
    await update({ disabled: true });
    for (const control of [count, distance, overlap]) assert.ok(await control.isDisabled());
    await update({ disabled: false });
    assert.deepEqual(await values(), ["4", "321.125", "0.25"]);
    assert.deepEqual(await take(), []);
  });

  await t.test("上层确认后连续编辑沿用最新设置，重复选择不写入", async () => {
    await update({ value: defaults, resetKey: 4, disabled: false });
    await page.evaluate(() => { window.acknowledge = true; });
    await count.selectOption("2");
    await count.selectOption("2");
    await distance.fill("75");
    await overlap.click();
    await overlap.fill("0.4");
    await overlap.press("Enter");
    await count.selectOption("1");
    await count.selectOption("4");
    const edited = { count: 2, distance: 75, overlap: 0.4 };
    assert.deepEqual(await take(), [
      { ...defaults, count: 2 }, { ...defaults, count: 2, distance: 75 }, edited,
      { ...edited, count: 1 }, { ...edited, count: 4 },
    ]);
    assert.deepEqual(await values(), ["4", "75", "0.4"]);
  });
});

// Real panel, store and both synchronous bridges. The only substitute is the
// runtime input/output buffer and its in-memory Map command responses.
const panelFixture = `
  import React from "react";
  import { flushSync } from "react-dom";
  import { createRoot } from "react-dom/client";
  import { RenderSettingsPanel } from "@/panels/RenderSettingsPanel";
  import { useEditorStore } from "@/core/editorStore";
  import { EditorEngineBridge } from "@/core/wasmBridge";
  import { MapClient } from "@/core/mapClient";

  const root = createRoot(document.getElementById("panel"));
  const initial = useEditorStore.getState().snapshot;
  const bridge = new EditorEngineBridge();
  const writes = [];
  const timers = new Map();
  const interval = window.setInterval.bind(window), clear = window.clearInterval.bind(window);
  let serial = 0;
  window.setInterval = (fn, ms) => {
    if (ms !== 500) return interval(fn, ms);
    timers.set(--serial, fn);
    return serial;
  };
  window.clearInterval = id => timers.delete(id) || clear(id);
  let attached = false, input, output, fault, token = 1;
  const sun = { value:{count:4,distance:160,overlap:0.2}, activeCount:null, writable:true };
  const engine = {
    projectId:"p", decoder:new TextDecoder(),
    state: () => initial,
    input(raw) { input = JSON.parse(raw); },
    output() { return new TextEncoder().encode(JSON.stringify(output)); },
    call(name) {
      if (name !== "editor_map_command") throw Error(name);
      if (fault) throw Error(fault);
      if (!attached) throw Error("no Map session");
      if (input.op === "status") {
        output = {map:"main", revision:"1", play:false, sunCascades:{ ...sun, token:String(token) }};
      } else if (input.op === "set_sun_cascades") {
        if (input.token !== String(token)) throw Error("stale");
        writes.push(input.value);
        sun.value = input.value;
        token++;
        sun.activeCount = null;
        output = {};
      } else throw Error(input.op);
    }
  };
  bridge.engine = engine;
  bridge.client = { readOnly:false };
  bridge.maps = new MapClient(engine, {entry_scene:"main",project_id:"p"}, m => { throw Error(m); });
  window.refresh = (patch = {}) => flushSync(() => {
    if ("attached" in patch) attached = patch.attached;
    if ("readonly" in patch) bridge.client.readOnly = patch.readonly;
    if (patch.reload) token++;
    if (patch.value) sun.value = patch.value;
    if ("writable" in patch) sun.writable = patch.writable;
    useEditorStore.setState({bridge,ready:true,playStatus:patch.play ?? "editing",
      activeTabId:patch.tab ?? "scene"});
    useEditorStore.getState().syncFromBridge();
  });
  window.tick = (count, error) => flushSync(() => {
    sun.activeCount = count;
    fault = error;
    for (const fn of Array.from(timers.values())) fn();
  });
  window.inspect = () => ({timers:timers.size, writes});
  window.detachMap = () => { attached = false; };
  window.externalEdit = () => { token++; sun.value = { ...sun.value, distance:122 }; };
  window.closePanel = () => flushSync(() => root.unmount());
  window.lateRescan = async () => {
    window.fetch = async url => {
      if (url.includes("document")) token++;
      return Response.json({ protocol:2, project_id:"p", revision:"2" });
    };
    try { await bridge.rescanProject(); } catch (err) { return err.message; }
  };
  window.refresh();
  flushSync(() => root.render(<RenderSettingsPanel embedded />));
`;

test("RenderSettingsPanel 通过现有地图桥接请求、实际级数和同步", async t => {
  const page = await mount(t, panelFixture);
  const count = page.getByRole("combobox", { name: "方向光阴影级数" });
  const distance = page.getByRole("spinbutton", { name: "覆盖距离（米）" });
  const status = page.locator('[aria-label="方向光级联阴影"] [role=status]');
  const refresh = patch => page.evaluate(data => window.refresh(data), patch);
  const inspect = () => page.evaluate(() => window.inspect());
  assert.ok(await count.isDisabled());
  assert.deepEqual(await inspect(), { timers: 0, writes: [] });
  await refresh({attached:true});
  assert.equal(await count.inputValue(), "4");
  assert.equal((await inspect()).timers, 1);
  // Animation tabs can still show the main World. Only the renderer knows
  // whether this camera has actually submitted for the current request.
  await refresh({tab:"animation"});
  await page.evaluate(() => window.tick(2));
  assert.match(await status.innerText(), /实际 2 级.*回退/);
  await refresh({tab:"material"});
  await page.evaluate(() => window.tick(null));
  assert.match(await status.innerText(), /暂无/);
  await refresh({});
  await distance.fill("213.125");
  for (const [n, text] of [[0,/无方向光阴影/], [1,/实际 1 级.*回退/],
    [2,/实际 2 级.*回退/], [4,/实际 4 级$/], [null,/暂无/]]) {
    await page.evaluate(value => window.tick(value), n);
    assert.match(await status.innerText(), text);
    assert.equal(await distance.inputValue(), "213.125");
    assert.equal((await inspect()).timers, 1);
  }
  assert.deepEqual((await inspect()).writes, []);
  await distance.press("Enter");
  assert.deepEqual((await inspect()).writes, [{ count:4, distance:213.125, overlap:0.2 }]);
  await distance.fill("777");
  await refresh({reload:true});
  assert.equal(await distance.inputValue(), "213.125");
  await refresh({value:{count:2, distance:93, overlap:0.15},reload:true});
  assert.equal(await count.inputValue(), "2");
  assert.equal(await distance.inputValue(), "93");
  await refresh({readonly:true});
  assert.ok(await count.isDisabled());
  await refresh({readonly:false, play:"playing"});
  assert.ok(await count.isDisabled());
  assert.equal((await inspect()).timers, 0);
  await refresh({writable:false});
  assert.ok(await count.isDisabled());
  await refresh({writable:true});
  await distance.fill("114");
  await page.evaluate(() => window.externalEdit());
  await distance.press("Enter");
  assert.ok(await page.getByText("stale", { exact:true }).isVisible());
  assert.equal((await inspect()).writes.length, 1);
  await page.evaluate(() => window.tick(null));
  assert.equal(await distance.inputValue(), "122");
  assert.match(await page.evaluate(() => window.lateRescan()), /重新扫描/);
  await refresh({});
  await page.evaluate(() => window.tick(null, "地图读取失败（no Map session 响应损坏）"));
  assert.ok(await page.getByText(/地图读取失败/).isVisible());
  assert.equal((await inspect()).timers, 0);
  await page.evaluate(() => window.tick(null));
  await refresh({reload:true});
  assert.equal((await inspect()).timers, 1);
  await page.evaluate(() => { window.detachMap(); window.tick(null); });
  assert.ok(await count.isDisabled());
  assert.equal((await inspect()).timers, 0);
  await refresh({attached:true});
  await page.evaluate(() => window.closePanel());
  assert.deepEqual(await inspect(), { timers:0, writes:[{ count:4, distance:213.125, overlap:0.2 }] });
});
