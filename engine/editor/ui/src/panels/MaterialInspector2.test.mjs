import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { build } from "vite";

// Mount the real property sheet and asset controls. The mock bridge round-trips
// sparse JSON without Rust's StandardLit keyword repair, exposing stale writes.
const panel = `
  import React from "react";
  import { createRoot } from "react-dom/client";
  import { MockEngineBridge } from "@/core/mockBridge";
  import { useEditorStore } from "@/core/editorStore";
  import { registerDefaultPropertyWidgets } from "@/components/properties/registerDefaultWidgets";
  import { MaterialInspector2 } from "@/panels/MaterialInspector2";

  registerDefaultPropertyWidgets();
  const bridge = new MockEngineBridge();
  const shaderSchemas = bridge.getShaderSchemas();
  const shader = shaderSchemas.shaders[0];
  const ui = shader.ui_schema;
  const slots = ["coat_map", "coat_roughness_map", "transmission_map", "thickness_map"];
  shader.layout.textures = slots.map((name, i) => ({ ...shader.layout.textures[i], name }));
  ui.textures = slots.map((name, i) => ({
    ...ui.textures[i], name, display_name: name, bind_keyword: "USE_EXTENSION_MAPS",
    visible_if: i < 2 ? "SHADING_MODEL == ClearCoat" : "USE_TRANSMISSION",
  }));
  ui.keywords = [
    { ...ui.keywords[0], name: "SHADING_MODEL", hidden: true, options: [{ name: "ClearCoat", value: 2 }] },
    { ...ui.keywords[1], name: "USE_TRANSMISSION", surface_option: true },
    { ...ui.keywords[2], name: "USE_EXTENSION_MAPS", hidden: true },
  ];
  shader.default_keywords = { SHADING_MODEL: 1, USE_TRANSMISSION: false, USE_EXTENSION_MAPS: false };
  const master = {
    schema_version: 2, uid: "master", shader: shader.uid,
    textures: { coat_map: "parent-coat", thickness_map: "parent-glass" },
    keywords: { SHADING_MODEL: 2, USE_TRANSMISSION: true, USE_EXTENSION_MAPS: true },
  };
  bridge.updateMaterial("master", master);
  bridge.updateMaterial("child", { schema_version: 2, uid: "child", parent: "master" });
  let compiled;
  bridge.ensureMaterialVariant = (uid, keywords) => { compiled = keywords; };
  useEditorStore.setState({ bridge, shaderSchemas, snapshot: bridge.getState() });
  window.readMaterial = () => ({ ...bridge.inspectMaterial("child"), compiled });
  window.lockParent = () => {
    bridge.updateMaterial("master", { ...master, lock_static_switches: true });
    useEditorStore.getState().syncFromBridge();
  };
  createRoot(document.body).render(<MaterialInspector2 uid="child" />);
`;

test("material inspector saves shared bindings through override, clear, reset and layer toggles", async (t) => {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const input = "material-inspector.tsx";
  const { output } = await build({
    configFile: false, root, logLevel: "silent",
    resolve: { alias: { "@": root + "src" } },
    plugins: [{
      name: "material-inspector",
      resolveId: id => id === input ? input : null,
      load: id => id === input ? panel : null,
    }],
    build: { write: false, rollupOptions: { input, output: { format: "iife", inlineDynamicImports: true } } },
  });
  // Playwright derives the temporary profile location from the parent process.
  const verification = join(root, "../../../build/verification");
  await mkdir(verification, { recursive: true });
  const dir = await mkdtemp(join(verification, "render-material-ui-"));
  const previous = ["TMPDIR", "TEMP", "TMP"].map(key => [key, process.env[key]]);
  let browser;
  t.after(async () => {
    for (const [key, value] of previous) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    await browser?.close();
    await rm(dir, { recursive: true, force: true });
  });
  for (const [key] of previous) process.env[key] = dir;
  browser = await chromium.launch({
    channel: process.platform === "win32" ? "msedge" : undefined,
    args: ["--disable-gpu", "--disable-gpu-compositing", "--disable-webgl", "--disable-features=WebGPU,Vulkan"],
  });
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: "<body></body>" }));
  await page.goto("http://localhost/material");
  await page.addScriptTag({ content: output.find(o => o.isEntry).code });
  const row = name => page.locator(`[data-field="${name}"]`);
  const override = name => row(name).locator(".prop-override-check");
  const clear = name => row(name).getByRole("button", { name: "清除引用" }).click();
  const reset = name => row(name).locator(".prop-reset-btn").click();
  const read = async enabled => {
    const { authoring, resolved, compiled } = await page.evaluate(() => window.readMaterial());
    assert.equal(resolved.keywords.USE_EXTENSION_MAPS, enabled);
    assert.deepEqual(compiled, resolved.keywords);
    return authoring;
  };

  await override("coat_map").check();
  assert.deepEqual((await read(true)).textures, { coat_map: "parent-coat" });
  await clear("coat_map");
  assert.deepEqual((await read(true)).textures, { coat_map: null });
  await page.uncheck("#mat2-kw-USE_TRANSMISSION");
  assert.equal((await read(false)).keywords.USE_EXTENSION_MAPS, false);
  await override("USE_TRANSMISSION").uncheck();
  assert.deepEqual((await read(true)).keywords, {});
  await clear("thickness_map");
  assert.equal((await read(false)).textures.thickness_map, null);
  await reset("coat_map");
  assert.deepEqual((await read(true)).textures, { thickness_map: null });
  await override("thickness_map").uncheck();
  assert.deepEqual((await read(true)).textures, {});

  await page.evaluate(() => window.lockParent());
  await page.waitForSelector("#mat2-kw-USE_TRANSMISSION:disabled");
  await clear("coat_map");
  await clear("thickness_map");
  assert.deepEqual((await read(true)).keywords, {});
});
