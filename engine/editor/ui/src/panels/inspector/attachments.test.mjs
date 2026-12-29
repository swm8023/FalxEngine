import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { build } from "vite";

// Mount the real Add Component menu and drawers. Only the asset catalog and
// component metadata come from the fixture, so no project server is needed.
const panel = `
  import React from "react";
  import { createRoot } from "react-dom/client";
  import { MockEngineBridge } from "@/core/mockBridge";
  import { useEditorStore } from "@/core/editorStore";
  import { useConsoleStore } from "@/core/consoleStore";
  import { registerDefaultPropertyWidgets } from "@/components/properties/registerDefaultWidgets";
  import { registerBuiltinCustomizations } from "@/panels/inspector/registerBuiltinCustomizations";
  import { ComponentInspector } from "@/panels/ComponentInspector";

  registerDefaultPropertyWidgets();
  registerBuiltinCustomizations();
  const componentTypes = [
    { key: "falx.lightmap", version: 1, addable: true, fields: [
      ["texture", "asset:Texture"], ["uv_transform", "[f32; 4]"], ["scale", "f32"],
      ["dual_state", "bool"], ["baked_model", "Option<[f32; 16]>"],
    ] },
    { key: "falx.planar_reflection", version: 1, addable: true, fields: [["plane", "[f32; 4]"]] },
  ];
  const bridge = new MockEngineBridge();
  const state = bridge.getState.bind(bridge);
  const queries = [];
  const assets = [];
  bridge.getState = () => ({ ...state(), assets, componentTypes });
  bridge.queryAssets = async (...args) => {
    queries.push(args);
    if (window.texture) assets.push({ uid: window.texture, kind: "Texture", packagePath: "assets/gi.png", sourceFile: "assets/gi.png" });
    return assets;
  };
  const id = state().scene.entities[0].id;
  useEditorStore.setState({ bridge, selectedEntityId: id, snapshot: bridge.getState() });
  const entity = () => useEditorStore.getState().snapshot.scene.entities.find(e => e.id === id);
  window.result = () => ({
    components: entity().components ?? {}, queries, warnings: useConsoleStore.getState().entries,
  });
  function Inspector() {
    useEditorStore(s => s.snapshot);
    return <ComponentInspector entity={entity()} />;
  }
  createRoot(document.body).render(<Inspector />);
`;

test("inspector adds independent attachments and queries a closed texture catalog on demand", async (t) => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const input = "attachment-inspector.tsx";
  const { output } = await build({
    configFile: false, root, logLevel: "silent",
    resolve: { alias: { "@": root + "src" } },
    plugins: [{
      name: "attachment-inspector",
      resolveId: id => id === input ? input : null,
      load: id => id === input ? panel : null,
    }],
    build: { write: false, rollupOptions: { input, output: { format: "iife", inlineDynamicImports: true } } },
  });
  const browser = await chromium.launch({ channel: process.platform === "win32" ? "msedge" : undefined });
  t.after(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  await page.route("http://localhost/**", route => route.fulfill({ contentType: "text/html", body: "<body></body>" }));
  await page.goto("http://localhost/inspector");
  await page.addScriptTag({ content: output.find(o => o.isEntry).code });
  const lightmap = "falx.lightmap", mirror = "falx.planar_reflection";
  const read = () => page.evaluate(() => window.result());
  const add = async key => {
    await page.click("#ins-add-component");
    await page.click(`[data-component-add="${key}"]`);
  };
  await add(mirror);
  assert.deepEqual((await read()).components[mirror], { version: 1, plane: [0, 1, 0, 0] });
  assert.deepEqual((await read()).queries, []);
  await page.getByText("+Z", { exact: true }).click();
  await add(lightmap);
  const missing = await read();
  assert.match(missing.warnings.at(-1).message, /纹理/);
  assert.equal(missing.components[lightmap], undefined);
  assert.deepEqual(missing.queries, [["", "", "Texture"]]);

  const texture = "02e190e2-6e96-54b2-84a4-dbee6f324553";
  await page.evaluate(uid => { window.texture = uid; }, texture);
  await add(lightmap);
  assert.deepEqual((await read()).components[lightmap], {
    version: 1, texture, uv_transform: [1, 1, 0, 0], scale: 1, dual_state: false,
  });
  await page.click("#ins-lightmap-dual-state");
  assert.equal((await read()).components[lightmap].dual_state, true);
  await page.click(`[data-component-key="${lightmap}"] button[aria-label^="移除"]`);
  const after = await read();
  assert.equal(after.components[lightmap], undefined);
  assert.deepEqual(after.components[mirror].plane, [0, 0, 1, 0]);
  await add(lightmap);
  assert.equal((await read()).queries.length, 2, "reuse the known texture");
});
