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

async function mount(t) {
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
      load: id => id === input ? fixture : null,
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
  await page.setContent('<div id="panel"></div>');
  await page.addStyleTag({ content: output.find(o => o.fileName.endsWith(".css")).source });
  await page.addScriptTag({ content: output.find(o => o.isEntry).code });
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
