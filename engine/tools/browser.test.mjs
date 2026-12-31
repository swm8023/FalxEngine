import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { buildCli, start, startTestEditor, checkStaticEditor } from "./test-cli.mjs";
import { mkdir, readFile, writeFile, cp, mkdtemp, rm } from "node:fs/promises";
import { chromium } from "playwright";
import { resolve } from "node:path";
import { zstdDecompressSync } from "node:zlib";
import { buildExtraMs, extractExport, validateExport } from "./zip-test-utils.mjs";

function cliExport(executable, target, project, output) {
  execFileSync(executable, ["export", "--platform", target, "--project", project, "--output", output], {
    stdio: "inherit", timeout: 180000 + buildExtraMs, windowsHide: true,
  });
}

async function copyFreshProject(src, dst) {
  const cache = resolve(src, ".falx");
  await cp(src, dst, { recursive: true, force: true, filter: path => resolve(path) !== cache });
}

async function gltfMaterialFixture() {
  const file = await readFile("examples/small-scene/assets/models/pavilion.glb");
  const length = file.readUInt32LE(12);
  const doc = JSON.parse(file.subarray(20, 20 + length));
  const data = file.subarray(28 + length);
  // Clearcoat and transmission both use R. Select an image with a nonzero mask.
  const png = await readFile("examples/small-scene/assets/textures/stone_albedo.png");
  const primitive = doc.meshes[0].primitives[0];
  primitive.attributes.TEXCOORD_1 = primitive.attributes.TEXCOORD_0;
  const vertices = doc.accessors[primitive.attributes.POSITION].count;
  const colors = Buffer.alloc(vertices * 4);
  for (let i = 0; i < vertices; ++i) colors.set([255, 128, 64, 255], 4 * i);
  const view = doc.bufferViews.push({buffer: 0, byteOffset: data.length, byteLength: colors.length}) - 1;
  primitive.attributes.COLOR_0 = doc.accessors.push({
    bufferView: view, type: "VEC4", count: vertices, componentType: 5121, normalized: true
  }) - 1;
  const imageView = doc.bufferViews.push({ buffer: 0, byteOffset: data.length + colors.length, byteLength: png.length }) - 1;
  const blob = Buffer.concat([data, colors, png, Buffer.alloc((4 - png.length % 4) % 4)]);
  doc.buffers = [{ byteLength: blob.length }];
  doc.images = [{ bufferView: imageView, mimeType: "image/png", name: "layer_mask" }];
  doc.textures = [{ source: 0 }];
  doc.extensions = { KHR_materials_variants: { variants: [{ name: "Unlit" }, { name: "Glass" }, { name: "Mixed" }] } };
  primitive.extensions = { KHR_materials_variants: { mappings: [
    { material: 1, variants: [0] }, { material: 2, variants: [1] }, { material: 3, variants: [2] },
  ] } };
  const transform = { offset: [0.1, 0.2], scale: [2, 3], rotation: 0.6, texCoord: 1 };
  const map = { index: 0, extensions: { KHR_texture_transform: transform } };
  doc.materials = [
    { name: "coat", pbrMetallicRoughness: { baseColorFactor: [0.2, 0.5, 0.8, 1], metallicFactor: 0.3, roughnessFactor: 0.42 },
      extensions: {
        KHR_materials_clearcoat: { clearcoatFactor: 0.7, clearcoatTexture: map, clearcoatRoughnessFactor: 0.12 },
        KHR_materials_specular: { specularFactor: 0.63, specularColorFactor: [1, 0.35, 0.12] },
        KHR_materials_sheen: { sheenColorFactor: [0.3, 0.2, 0.1], sheenRoughnessFactor: 0.4 },
        KHR_materials_iridescence: { iridescenceFactor: 0.35 },
        KHR_materials_anisotropy: { anisotropyStrength: 0.5, anisotropyRotation: 0.7 },
        KHR_materials_retroreflection: { retroreflectionFactor: 0.25 },
      } },
    { name: "flat", extensions: { KHR_materials_unlit: {} } },
    { name: "glass", pbrMetallicRoughness: { metallicFactor: 0, roughnessFactor: 0.1 },
      extensions: {
        KHR_materials_ior: { ior: 1.6 },
        KHR_materials_transmission: { transmissionFactor: 0.8, transmissionTexture: map },
        KHR_materials_dispersion: { dispersion: 0.4 },
        KHR_materials_volume: { thicknessFactor: 0.18, attenuationDistance: 0.4, attenuationColor: [0.8, 1, 0.6] },
        KHR_materials_emissive_strength: { emissiveStrength: 3.2 },
      } },
  ];
  // Anisotropy and sheen take precedence over clearcoat in the single-select
  // shading model. Exercise that combination on its own variant so that the
  // default surface also exercises the editable ClearCoat parameters.
  doc.materials.push({ ...structuredClone(doc.materials[0]), name: "mixed" });
  delete doc.materials[0].extensions.KHR_materials_anisotropy;
  delete doc.materials[0].extensions.KHR_materials_sheen;
  doc.extensionsUsed = [...new Set(["KHR_materials_variants", "KHR_texture_transform", ...doc.materials.flatMap(m => Object.keys(m.extensions))])];
  return encodeGlb(doc,blob);
}

function encodeGlb(doc,blob){
  const json = Buffer.from(JSON.stringify(doc));
  const padded = Buffer.concat([json, Buffer.alloc((4 - json.length % 4) % 4, 32)]);
  const header = Buffer.alloc(20);
  header.write("glTF");
  header.writeUInt32LE(2, 4);
  header.writeUInt32LE(28 + padded.length + blob.length, 8);
  header.writeUInt32LE(padded.length, 12);
  header.write("JSON", 16);
  const bin = Buffer.alloc(8);
  bin.writeUInt32LE(blob.length, 0);
  bin.write("BIN", 4);
  return Buffer.concat([header, padded, bin, blob]);
}

test("GLB layered material variants render and survive extraction, editing and reload", { timeout: 240000 }, async t => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/gltf-layers-");
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
  const projectDir = resolve(root, "small-scene");
  await copyFreshProject("examples/small-scene", projectDir);
  await writeFile(resolve(projectDir, "assets/models/layers.glb"), await gltfMaterialFixture());
  const server = await start(buildCli(), ["serve", "--project", projectDir, "--port", "0", "--host", "127.0.0.1"]);
  const { base } = server;
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1740, height: 1160 } });
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", m => {
      if (m.type() === "error" || /validation error/i.test(m.text())) errors.push(m.text());
    });
    const el = selector => page.locator(selector);
    await page.goto(base);
    await el("#loading").waitFor({ state: "hidden" });
    await el('[data-folder="/assets/models"]').click();
    const model = el('[data-package-path="/assets/models/layers"]');
    await model.dblclick();
    // Isolate the tested surface. The other two sample meshes overlap the glass at the origin.
    await el("#motion-controls[data-ready=true]").waitFor();
    await model.locator(".cb-disclosure").click();
    await el('[data-package-path="/assets/models/layers.pedestal"]').dblclick();
    await el("#motion-controls").getByText("完整模型").waitFor();
    await el(".ins-hero-main strong").filter({hasText:"pedestal"}).waitFor();
    const choice = el("#me-variant");
    await choice.waitFor();
    const snapshot = async (id, material) => {
      if (await choice.inputValue() !== String(id)) await choice.selectOption(String(id));
      await page.waitForFunction(([id, name]) => document.querySelector("#me-variant")?.value === String(id) &&
        document.querySelector("#me-slot-mat .asset-ref-name")?.textContent?.includes(name) &&
        document.querySelector("#viewport")?.dataset.assetsSettled === "true", [id, material]);
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      // A progressive frame may have all assets and still omit the material's
      // Forward draws. Sample pixels only after the newly selected PSOs are ready.
      await page.waitForFunction(() => document.querySelector("#viewport").dataset.psoWarm === "true");
      const png = await el("#viewport").screenshot({ path: resolve(root, material + ".png") });
      return await page.evaluate(async data => {
        const img = new Image();
        img.src = "data:image/png;base64," + data;
        await img.decode();
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = 32;
        const ctx = canvas.getContext("2d");
        ctx.drawImage(img, 0, 0, 32, 32);
        return Array.from(ctx.getImageData(16, 16, 1, 1).data);
      }, png.toString("base64"));
    };
    const original = await snapshot(-1, "coat");
    const flat = await snapshot(0, "flat");
    const mixed = await snapshot(2, "mixed");
    const glass = await snapshot(1, "glass");
    // Unlit must show the warm vertex color on the model, even after backend sync.
    assert.ok(flat[0] > flat[1] + 10 && flat[1] > flat[2] + 15 && flat[0] > 180, String(flat));
    const distance = (a, b) => Math.hypot(...a.map((v, i) => v - b[i]));
    assert.ok(distance(original, flat) > 25);
    assert.ok(distance(mixed, flat) > 25);
    assert.ok(distance(glass, flat) > 45);
    const meta = await readFile(resolve(projectDir, "assets/models/layers.glb.meta"), "utf8");
    assert.match(meta, /active_variant = 1/);
    assert.ok(distance(await snapshot(-1, "coat"), original) < 6);
    const extract = page.waitForResponse(r => r.url().endsWith("/extract"));
    await el("#inspector-body").getByText("coat (Material)", { exact: true }).locator("..").getByRole("button").click();
    const response = await extract;
    if (!response.ok()) throw Error(await response.text());
    await el('[data-folder="/assets/extracted"]').click();
    await el('[data-package-path="/assets/extracted/coat"]').dblclick();
    const LIT_SHADER_UID = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568";
    const UNLIT_SHADER_UID = "78fbf650-dd88-59dc-954b-915907bd95ad";
    await el("#mat-shader").waitFor();
    assert.equal(await el("#mat-shader").getAttribute("data-value"), LIT_SHADER_UID);
    await el("#mat-shader").click();
    const shaderOptions = await el('.prop-popover [role="option"]').evaluateAll(opts =>
      opts.map(o => ({ value: o.dataset.optionValue || "", label: (o.textContent || "").toLowerCase() }))
    );
    await page.keyboard.press("Escape");
    assert.ok(shaderOptions.some(o => o.value === LIT_SHADER_UID), "#mat-shader must list StandardLit");
    assert.ok(shaderOptions.some(o => o.value === UNLIT_SHADER_UID), "#mat-shader must list Unlit");
    for (const forbidden of ["shadow", "skybox", "tone-map", "tonemap", "ui_2d", "/shaders/ui"]) {
      assert.ok(
        !shaderOptions.some(o => o.label.includes(forbidden)),
        `#mat-shader must exclude non-Surface shader '${forbidden}', got: ${JSON.stringify(shaderOptions)}`
      );
    }
    assert.ok(Math.abs(Number(await el("#mat2-param-specular").inputValue()) - 0.63) < 0.02);
    assert.ok(Math.abs(Number(await el("#mat2-param-coat_weight").inputValue()) - 0.7) < 0.02);
    assert.ok(Math.abs(Number(await el("#mat2-param-coat_roughness").inputValue()) - 0.12) < 0.02);
    await page.waitForFunction(() => document.querySelector("#viewport").dataset.assetsSettled === "true");
    await page.screenshot({ path: resolve(root, "controls.png") });
    const preview = () => el("#viewport").screenshot();
    const coated = await preview();
    await el("#mat2-param-coat_weight").fill("0");
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await el("#mat2-param-coat_weight").fill("0.7");
    await el("#mat-shader").click();
    await el(`.prop-popover [role="option"][data-option-value="${UNLIT_SHADER_UID}"]`).click();
    const saved = page.waitForResponse(r => r.request().method() === "PUT" && r.url().endsWith("/api/project/files"));
    await el("#save-project").click();
    assert.ok((await saved).ok());
    const material = await readFile(resolve(projectDir, "assets/extracted/coat.material.toml"), "utf8");
    assert.match(material, /schema_version = 2/);
    assert.match(material, new RegExp(`shader = "${UNLIT_SHADER_UID}"`));
    assert.match(material, /^specular = \{ type = "f32", value = 0\.63 \}$/m);
    await page.reload();
    await el("#loading").waitFor({ state: "hidden" });
    await el('[data-folder="/assets/extracted"]').click();
    await el('[data-package-path="/assets/extracted/coat"]').dblclick();
    await el("#mat-shader").waitFor();
    assert.equal(await el("#mat-shader").getAttribute("data-value"), UNLIT_SHADER_UID);
    assert.ok(coated.length > 0);
    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});

test("narrow editor keeps the scene, performance HUD and tool rails inside the viewport", async (t) => {
  const server = await startTestEditor();
  t.after(() => server.process.kill());
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 760, height: 730 }, isMobile: true, hasTouch: true });
  await page.goto(server.base);
  await page.waitForSelector('#viewport[data-assets-settled="true"]', { timeout: 90000 });
  await page.locator('#viewport-hud-toggle[aria-expanded="false"]').click();
  for (const width of [760, 390, 360, 320]) {
    await page.setViewportSize({ width, height: 730 });
    const overflow = await page.evaluate(() => {
      document.querySelector("#project-name").textContent = "很长的项目名称".repeat(20);
      document.querySelector("#status").textContent = "状态信息".repeat(80);
      return ["#root", ".app-shell", ".header-bar", ".workbench", ".status-bar", ".vt-bar",
        "#right-rail", "#btn-focus-mode", "#viewport-perf-hud", "#vt-play", "#stream-progress"]
        .filter(selector => {
          const el = document.querySelector(selector);
          const rect = el?.getBoundingClientRect();
          return !rect?.width || rect.left < 0 || rect.right > innerWidth + 1 || el.scrollWidth > el.clientWidth + 1;
        });
    });
    assert.deepEqual(overflow, [], `overflow at ${width}px`);
  }
  await page.locator("#menu-export-btn").tap();
  const menu = await page.locator(".export-popup-menu").boundingBox();
  assert.ok(menu && menu.x >= 0 && menu.x + menu.width <= 320, "export menu must fit the phone screen");
  await page.keyboard.press("Escape");
  const sceneWidth = () => page.locator("#viewport").evaluate(el => el.clientWidth);
  const before = await sceneWidth();
  await page.locator("#left-rail button").first().tap();
  assert.ok(await page.locator("#left-dock").isVisible());
  await page.locator("#right-rail button").first().tap();
  assert.ok(await page.locator("#right-dock").isVisible());
  assert.ok(await page.locator("#left-dock").isHidden());
  assert.equal(await sceneWidth(), before);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.waitForSelector("#left-dock");
  await page.waitForSelector("#right-dock");
  await page.setViewportSize({ width: 760, height: 730 });
  await page.locator("#left-dock").waitFor({ state: "hidden" });
  assert.ok(await page.locator("#right-dock").isVisible());
});

test("editor serves the compressed static UI, project backend, protected assets and Profiler", { timeout: 240000 + buildExtraMs }, async (t) => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/static-editor-");
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
  const projectDir = resolve(root, "small-scene");
  await copyFreshProject("examples/small-scene", projectDir);
  const server = await start(buildCli(), ["editor", "--project", projectDir, "--host", "127.0.0.1", "--port", "0"]);
  const { base } = server;
  let browser;
  try {
    await checkStaticEditor(base);
    for (const path of ["/@vite/client", "/src/main.tsx"]) {
      assert.equal((await fetch(base + path)).status, 404, path);
    }

    // Raw source files and legacy manifest.json must never be served.
    assert.equal((await fetch(base + "/assets/textures/stone_albedo.png")).status, 403);
    assert.equal((await fetch(base + "/.falx/manifest.json")).status, 404);

    // Cross-origin mutations must be rejected with 403.
    for (const route of ["/api/export/web", "/api/shaders/compile"]) {
      const cross = await fetch(base + route, { method: "POST", headers: { Origin: "http://other.example" } });
      assert.equal(cross.status, 403);
    }

    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage();
    const errors = [];
    const requestedUrls = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("request", req => requestedUrls.push(req.url()));

    // Open a scene texture while its Web request is still outstanding.
    const stone = page.locator('.asset-card[data-package-path="/assets/textures/stone_albedo"]');
    const uid = (await readFile(resolve(projectDir, "assets/textures/stone_albedo.png.meta"), "utf8")).match(/uid = "([^"]+)"/)[1];
    const path = `/.falx/cache/web/${uid}.fcook`;
    let release;
    const gate = new Promise(resolveGate => { release = resolveGate; });
    await page.route("**" + path, async route => { await gate; await route.continue(); });
    const loading = page.waitForRequest(req => req.url().endsWith(path));
    // Settings can arrive before WebGPU. The scene is mounted by the Map
    // client after the host starts, including maps with only a persistent Cell.
    let startEngine;
    const deviceGate = new Promise(resolve => { startEngine = resolve; });
    await page.route("**/editor-runtime_bg.wasm", async route => { await deviceGate; await route.continue(); });
    const infoRead = page.waitForResponse(r => r.url().endsWith("/api/project/bootstrap"));
    const settingsRead = page.waitForResponse(r => r.url().includes("/api/project/document?"));
    const mapRead = page.waitForResponse(r => r.request().method() === "POST" &&
      new URL(r.url()).pathname === "/api/project/map" && r.ok());
    await page.goto(base, { waitUntil: "commit" });
    try {
      const info = await (await infoRead).json();
      assert.ok(!info.files && !info.registry && !info.file_hashes);
      const settings = await settingsRead;
      const query = new URL(settings.url()).searchParams;
      assert.equal(query.get("root"), "1");
      assert.equal(query.get("uid"), null);
      const { files } = await settings.json();
      assert.ok(Object.hasOwn(files, "project.toml"));
      assert.ok(!Object.keys(files).some(p => p.endsWith(".scene.toml") || p.endsWith(".mesh.toml")));
      assert.ok(!Object.keys(files).some(p => p.endsWith(".rs") || p.endsWith(".ui.toml")));
      assert.ok(!requestedUrls.some(url => url.includes("/api/gameplay/build")));
    } finally {
      startEngine();
    }
    const cooked = await mapRead;
    assert.equal(cooked.request().postDataJSON().map, (await (await infoRead).json()).editor_startup_scene);
    assert.ok((await cooked.json()).version);
    await loading;
    try {
      await page.locator('[data-folder="/assets/textures"]').click();
      await stone.dblclick();
      await page.locator("#texture-editor-view").waitFor();
    } finally {
      release();
    }
    await page.locator("#tex-canvas").waitFor();
    await page.waitForFunction(() => document.querySelector("#loading")?.hidden &&
      document.querySelector("#viewport")?.dataset.psoWarm === "true" &&
      document.querySelector("#viewport")?.dataset.assetsSettled === "true", undefined, { timeout: 90000 });

    assert.ok(
      requestedUrls.some(u => u.includes("/.falx/cache/web/") && u.endsWith(".fcook")),
      "editor must stream cooked .fcook assets from /.falx/cache/web/"
    );
    assert.ok(
      requestedUrls.every(u => !/\/assets\/.*\.(png|jpg|jpeg|hdr|glb|gltf)(\?|$)/i.test(u)),
      "editor must never request raw source images or models"
    );
    assert.ok(
      requestedUrls.every(u => !u.includes("/.falx/manifest.json")),
      "editor must never request /.falx/manifest.json"
    );

    await page.locator('[data-tab="scene"]').click();
    await stone.dblclick();
    await page.locator("#tex-canvas").waitFor();
    assert.equal(requestedUrls.filter(u => u.endsWith(path)).length, 1, "scene and both previews share the same request");
    await page.locator('[data-folder="/assets"]').click();
    await verifyTexturePreview(page, requestedUrls);

    // Stop must be available while the Play module is still in flight. A late
    // response must not re-enter Play or replace the editor's scene.
    await page.locator('[data-tab="scene"]').click();
    const pendingModule = page.waitForRequest(req => req.url().includes("/api/gameplay/build?"));
    const releaseModule = Promise.withResolvers();
    const finishedModule = Promise.withResolvers();
    await page.route("**/api/gameplay/build?*", async route => {
      await releaseModule.promise;
      // Stopping may have aborted the fetch before this reply.
      await route.fulfill({ status: 200, body: Buffer.alloc(0) }).catch(() => {});
      finishedModule.resolve();
    }, { times: 1 });
    await page.locator("#vt-play").click();
    try {
      await pendingModule;
      assert.equal(await page.locator("#vt-play-status").getAttribute("data-status"), "starting");
      assert.ok(await page.locator("#vt-pause").isDisabled());
      await page.locator("#vt-stop").click();
      await page.locator("#vt-play").waitFor();
    } finally {
      releaseModule.resolve();
    }
    await finishedModule.promise;
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.equal(await page.locator("#vt-stop").count(), 0);

    // Verify the bundled UI connects to the local Profiler,
    // auto-switches right dock to Profiler Details, lazy-loads frame Rendering counts & stats,
    // and restores the previous right dock panel when leaving Profiler.
    await page.locator(".dock-tab", { hasText: "Profiler" }).click();
    await page.locator("#profiler-panel").waitFor({ state: "visible" });
    await page.locator("#profiler-sidebar-panel").waitFor({ state: "visible" });
    assert.equal(await page.locator("#profiler-panel .prof-analysis").count(), 0, "analysis panel must live in right dock, not bottom dock");
    await page.locator("#profiler-start-btn").click();
    await page.waitForFunction(() => {
      const text = document.querySelector(".prof-status-bar")?.textContent || "";
      const m = text.match(/帧:\s*(\d+)/);
      return m && Number(m[1]) >= 5;
    }, undefined, { timeout: 15000 });
    assert.equal(await page.locator("#profiler-save-btn").isDisabled(), false, "Save .fprof must enable once frames arrive");
    await page.locator("#profiler-next-frame").click();
    await page.locator("#prof-rendering-details-card").waitFor({ state: "visible", timeout: 10000 });
    assert.match(await page.locator("#prof-det-draw-calls").textContent(), /\d+/);
    assert.match(await page.locator("#prof-det-triangles").textContent(), /\d+/);
    assert.match(await page.locator("#prof-det-dispatch").textContent(), /\d+/);
    assert.match(await page.locator("#prof-det-render-passes").textContent(), /\d+/);
    await page.locator("#prof-tab-statistics").click();
    await page.waitForFunction(() => document.querySelectorAll("#profiler-sidebar-panel .prof-table tbody tr").length > 0, undefined, { timeout: 10000 });
    await page.locator("#profiler-stop-btn").click();
    await page.locator(".dock-tab", { hasText: "资源浏览器" }).click();
    assert.equal(await page.locator("#profiler-sidebar-panel").isVisible(), false, "leaving Profiler must restore previous right dock panel");

    assert.ok(requestedUrls.every(url => !/\/@vite\/|\/@react-refresh|\/src\/.+\.tsx?(\?|$)/.test(url)));
    assert.deepEqual(errors, []);
  } finally {
    await browser?.close();
    server.process.kill();
  }
});

async function verifyTexturePreview(page, urls) {
  // Unreferenced, non-square texture with nontrivial alpha. Import into the test copy only.
  const png = await page.evaluate(() => {
    const canvas = document.createElement("canvas");
    canvas.width = 128;
    canvas.height = 64;
    const ctx = canvas.getContext("2d");
    ctx.fillStyle = "rgba(200, 110, 45, 0.5)";
    ctx.fillRect(0, 0, 128, 64);
    // Force the full resolution on every platform under Auto sizing. The
    // left half stays uniform for the RGBA and channel-readback assertions.
    ctx.fillStyle = "white";
    for (let x = 64; x < 128; x += 2) ctx.fillRect(x, 0, 1, 64);
    return canvas.toDataURL().split(",")[1];
  });
  await page.locator("#asset-import-input").setInputFiles({
    name: "preview_probe.png", mimeType: "image/png", buffer: Buffer.from(png, "base64"),
  });
  const card = page.locator('.asset-card[data-package-path="/assets/preview_probe"]');
  await card.dblclick();
  const uid = await card.getAttribute("data-uid");
  const count = platform => urls.filter(u => u.endsWith(`/.falx/cache/${platform}/${uid}.fcook`)).length;
  const canvas = page.locator("#tex-canvas");
  const waitWidth = width => page.waitForFunction(w => document.querySelector("#tex-canvas")?.width === w, width);
  const pixel = () => canvas.evaluate(el => [...el.getContext("2d").getImageData(0, 0, 1, 1).data]);
  await waitWidth(128);
  await card.locator("img").evaluate(img => img.decode());
  assert.deepEqual(await card.locator("img").evaluate(img => [img.naturalWidth, img.naturalHeight]), [128, 64]);
  const bounds = await canvas.boundingBox();
  const workspace = await page.locator(".tex-workspace").boundingBox();
  assert.ok(Math.abs(bounds.width - bounds.height * 2) < 1 && bounds.width <= workspace.width && bounds.height <= workspace.height);
  const rgba = await pixel();
  assert.ok(rgba[0] > rgba[1] && rgba[1] > rgba[2] && Math.abs(rgba[3] - 128) <= 1);
  for (const [index, channel] of [..."rgba"].entries()) {
    await page.selectOption("#tex-channel", channel);
    const [r, g, b, a] = await pixel();
    assert.ok(r === g && g === b && a === 255 && Math.abs(r - rgba[index]) <= 1);
  }
  await page.selectOption("#tex-channel", "rgb");
  assert.equal((await pixel())[3], 255);
  await page.selectOption("#tex-channel", "rgba");
  assert.deepEqual(await pixel(), rgba);
  await page.selectOption("#tex-zoom", "1");
  assert.equal((await canvas.boundingBox()).width, 128);
  await page.selectOption("#tex-zoom", "0");
  for (const platform of ["web", "pc", "android", "pc", "web"]) {
    await page.selectOption("#tex-platform", platform);
    await canvas.waitFor();
    await page.selectOption("#tex-mip", "3");
    await waitWidth(16);
    await page.selectOption("#tex-mip", "0");
    await waitWidth(128);
    assert.equal(count(platform), 1, `${platform} should fetch once per texture revision`);
  }
  await page.selectOption("#tex-mip", "3");
  await waitWidth(16);
  await page.selectOption("#tm-mips", "false");
  await page.click("#tm-apply");
  await waitWidth(128);
  assert.equal(await page.locator("#tex-mip option").count(), 1);
  assert.equal(count("web"), 2, "the hot swap and preview share a single new cook");
  await page.selectOption("#tex-platform", "pc");
  await waitWidth(128);
  assert.equal(await page.locator("#tex-mip option").count(), 1);
  assert.equal(count("pc"), 2, "old PC preview must be invalidated too");
  await page.route(`**/.falx/cache/android/${uid}.fcook`,
    route => route.fulfill({ status: 503, body: "test retry" }), { times: 4 });
  await page.selectOption("#tex-platform", "android");
  const failure = page.locator(".tex-workspace [role=alert]");
  await failure.waitFor();
  assert.equal(await canvas.count(), 0, "a failed preview must not show stale pixels");
  await failure.locator("button").click();
  await waitWidth(128);
  assert.equal(count("android"), 6, "initial load, four failed attempts, then a fresh manual retry");
  assert.deepEqual(urls.filter(u => /^\/(api\/textures|assets)\//.test(new URL(u).pathname)), []);
}

test("single-project editor workbench, .meta default/override, read-only mode, standalone Web server & DX12 export", { timeout: 360000 + 2 * buildExtraMs }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/gfx-browser-");
  const projectDir = resolve(root, "project");
  await copyFreshProject("examples/small-scene", projectDir);
  const executable = buildCli();
  const server = await start(executable, ["serve", "--project", projectDir, "--host", "127.0.0.1", "--port", "0"]);
  const base = server.base;
  let browser, playerServer, roServer;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const context = await browser.newContext({ acceptDownloads: true, viewport: { width: 1440, height: 900 } });
    const page = await context.newPage();
    const errors = [];
    const editorRequests = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("dialog", dialog => dialog.accept());
    page.on("request", req => editorRequests.push(req.url()));

    await page.goto(base);
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log-err"));
    assert.equal(await page.locator("#loading").isHidden(), true, await page.locator("#loading").textContent());
    assert.match(await page.locator("#viewport").getAttribute("data-backend"), /BrowserWebGpu/);
    await page.waitForFunction(() => document.querySelector("#viewport").dataset.psoWarm === "true" &&
      document.querySelector("#viewport").dataset.assetsSettled === "true", undefined, { timeout: 30000 });

    assert.ok(editorRequests.some(u => u.includes("/.falx/cache/web/") && u.endsWith(".fcook")));
    assert.ok(
      editorRequests.some(u => u.endsWith("/zstd-worker.js") || u.endsWith("/zstd-decoder_bg.wasm")),
      "editor must load shared zstd-decoder Wasm worker"
    );
    assert.ok(editorRequests.every(u => !/\/assets\/.*\.(png|jpg|jpeg|hdr|glb|gltf)(\?|$)/i.test(u)));
    assert.ok(editorRequests.every(u => !u.includes("/.falx/manifest.json")));

    // Verify wire .fcook uses Falx FLXZ0001 zstd envelope with Keep-Alive and no-store.
    const sampleFcookUrl = editorRequests.find(u => u.includes("/.falx/cache/web/") && u.endsWith(".fcook"));
    const sampleResp = await fetch(sampleFcookUrl, { cache: "no-store" });
    assert.equal(sampleResp.status, 200);
    assert.match(sampleResp.headers.get("cache-control") || "", /no-store/i);
    assert.match(sampleResp.headers.get("connection") || "", /keep-alive/i);
    const sampleBuf = new Uint8Array(await sampleResp.arrayBuffer());
    assert.equal(new TextDecoder().decode(sampleBuf.subarray(0, 8)), "FLXZ0001", ".fcook must start with FLXZ0001 envelope");
    assert.deepEqual([...sampleBuf.subarray(16, 20)], [0x28, 0xb5, 0x2f, 0xfd], "FLXZ0001 payload must contain RFC 8878 zstd frame");

    // Workbench shell: rail collapse + localStorage persistence, splitter drag, focus mode
    await page.locator('.rail-btn[data-panel="hierarchy"]').click();
    assert.equal(await page.locator("#left-dock").evaluate(el => el.classList.contains("collapsed")), true);
    await page.reload();
    await page.waitForFunction(() => document.querySelector("#loading").hidden || document.querySelector(".log-err"));
    await page.waitForFunction(() => document.querySelector("#viewport").dataset.psoWarm === "true" &&
      document.querySelector("#viewport").dataset.assetsSettled === "true", undefined, { timeout: 30000 });
    assert.equal(await page.locator("#left-dock").evaluate(el => el.classList.contains("collapsed")), true);
    await page.locator('.rail-btn[data-panel="hierarchy"]').click();
    assert.equal(await page.locator("#left-dock").evaluate(el => el.classList.contains("collapsed")), false);

    const splitBox = await page.locator("#split-left").boundingBox();
    await page.mouse.move(splitBox.x + 2, splitBox.y + 120);
    await page.mouse.down();
    await page.mouse.move(splitBox.x + 60, splitBox.y + 120);
    await page.mouse.up();
    assert.ok((await page.locator("#left-dock").evaluate(el => el.getBoundingClientRect().width)) >= 300);
    await page.locator("#split-left").dblclick();

    await page.locator("#btn-focus-mode").click();
    await page.locator("#btn-exit-focus").waitFor({ state: "visible" });
    await page.locator("#btn-exit-focus").click();

    for (const key of "WERQ") {
      await page.keyboard.press(key.toLowerCase());
      const button = page.locator("#tool-" + key);
      assert.equal(await button.getAttribute("aria-pressed"), "true");
      assert.equal(await button.textContent(), "", "transform buttons use icons only");
      assert.ok(await button.getAttribute("aria-label"));
    }

    // Hierarchy add, duplicate (Ctrl+D), transform edit, undo/redo
    const rows = page.locator('.tree-row[data-loaded="true"]');
    await rows.first().waitFor();
    const initialObjects = await rows.count();
    const waitCount = n => page.waitForFunction(expected =>
      document.querySelectorAll('.tree-row[data-loaded="true"]').length === expected, n);
    await page.locator("#hier-add-btn").click();
    await page.locator("#add-cube").click();
    await waitCount(initialObjects + 1);
    await rows.last().click();
    await page.keyboard.press("Control+d");
    await waitCount(initialObjects + 2);
    await page.locator("#undo").click();
    await waitCount(initialObjects + 1);

    await rows.last().click();
    assert.equal(await page.locator("#ins-parent, #ins-visible").count(), 0);
    assert.equal(await page.getByText("节点层级与可见性", { exact: true }).count(), 0);
    assert.ok(await page.locator('.tree-row.selected [title="隐藏"]').isVisible());
    await page.locator("#px").fill("2");
    await page.locator("#px").press("Tab");
    assert.equal(await page.locator("#px").inputValue(), "2");
    await page.locator("#undo").click();
    assert.equal(await page.locator("#px").inputValue(), "0");
    await page.locator("#redo").click();
    assert.equal(await page.locator("#px").inputValue(), "2");

    // Cancelling typed input or a live scrub must leave the undo stack untouched.
    const px = page.locator("#px");
    await px.fill("77");
    await px.press("Escape");
    assert.equal(await px.inputValue(), "2");
    const axis = await px.locator("..").locator(".scrubber-axis").boundingBox();
    const scrub = async () => {
      const x = Math.round(axis.x + axis.width / 2), y = Math.round(axis.y + axis.height / 2);
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + 80, y, { steps: 8 });
      await page.waitForFunction(() => document.querySelector("#px").value === "4");
    };
    await scrub();
    await page.keyboard.press("Escape");
    await page.mouse.up();
    assert.equal(await px.inputValue(), "2");
    await page.locator("#undo").click();
    assert.equal(await px.inputValue(), "0");
    await page.locator("#redo").click();
    await scrub();
    await page.mouse.up();
    assert.equal(await px.inputValue(), "4");
    await page.locator("#undo").click();
    assert.equal(await px.inputValue(), "2", "a completed scrub is one undo step");

    // Inspector flat component stack, search filter, inline descriptions & inline Material 2.0 slot editing
    assert.equal(await page.locator('[data-component-key="falx.transform"]').count(), 1);
    assert.equal(await page.locator('[data-component-key="falx.mesh_renderer"]').count(), 1);
    assert.equal(await page.locator(".comp-card-title").filter({ hasText: /^组件$/ }).count(), 0);
    await page.locator("#inspector-search").fill("投射阴影");
    await page.locator('[data-field="cast_shadow"]').waitFor({ state: "visible" });
    assert.equal(await page.locator('[data-component-key="falx.transform"]').count(), 0);
    await page.locator("#inspector-search").fill("");
    await page.locator('[data-component-key="falx.transform"]').waitFor({ state: "visible" });

    assert.equal(await page.locator(".prop-inline-desc").count(), 0);
    await page.locator("#inspector-toggle-descriptions").click();
    assert.ok((await page.locator(".prop-inline-desc").count()) > 0);
    await page.locator("#inspector-toggle-descriptions").click();
    assert.equal(await page.locator(".prop-inline-desc").count(), 0);

    const shared = page.locator('[data-override="shared"][data-slot="main"]');
    await shared.locator(".asset-ref-info").click();
    const materialOption = page.locator(".prop-popover [data-asset-option]").filter({ hasText: "polished_gold" }).first();
    await materialOption.waitFor({ state: "visible" });
    const selected = await materialOption.getAttribute("data-asset-option");
    await materialOption.click();
    await page.waitForFunction(
      uid => document.querySelector('[data-override="shared"][data-slot="main"] .asset-ref-slot')?.getAttribute("data-asset-uid") === uid,
      selected
    );
    await shared.getByRole("button", {name:"调参"}).click();
    await shared.locator("[data-inline-material]").waitFor({state:"visible"});
    await shared.getByRole("button", {name:"恢复继承"}).click();
    await shared.locator("[data-inline-material]").waitFor({state:"detached"});
    assert.ok(await shared.getByRole("button",{name:"恢复继承"}).isDisabled());

    // Backend asset upload import (PNG) + backend thumbnail serving
    const initialTexCount = await page.locator('.asset-card[data-kind="Texture"]').count();
    await page.locator("#asset-import-input").setInputFiles([
      resolve("examples/pbr/assets/textures/tiles.png"),
    ]);
    await page.waitForFunction(
      expected => document.querySelectorAll('.asset-card[data-kind="Texture"]').length > expected,
      initialTexCount,
      { timeout: 15000 }
    );
    await page.locator('[data-package-path="/assets/tiles"] [data-cache-hit="true"]').waitFor({ state: "attached" });

    // Open newly imported tiles.png in Texture Editor and verify default BC3 (Color) ->
    // type switch (Normal / Custom) -> explicit RGBA8 override -> reset to default BC3
    const importedMetaPath = resolve(projectDir, "assets/tiles.png.meta");
    const initialMetaText = await readFile(importedMetaPath, "utf8");
    assert.doesNotMatch(initialMetaText, /\[texture\.platforms/, "auto-generated .meta must leave platforms empty");

    const tilesCard = page.locator('.asset-card[data-kind="Texture"]').filter({ hasText: "tiles" }).first();
    await tilesCard.dblclick();
    await page.locator("#texture-editor-view").waitFor({ state: "visible", timeout: 10000 });
    await page.waitForFunction(() => /bc3_rgba_unorm_srgb.*平台默认/i.test(document.querySelector("#tex-stats")?.textContent || ""), undefined, { timeout: 15000 });
    assert.match(await page.locator("#tm-rule-source").textContent(), /平台默认/);
    assert.equal(await page.locator("#tm-type").inputValue(), "color");
    assert.equal(await page.locator("#tm-effective-max").textContent(), "Auto · 32×32");
    assert.match(await page.locator("#tm-auto-target").textContent(), /1024 px.*38 dB/);

    // A platform can override only size, keeping its inherited format and other targets intact.
    const webMax = page.locator("#tm-web-max");
    await page.locator("#tm-max").fill("768");
    assert.match(await webMax.getAttribute("placeholder"), /768/);
    await page.locator("#tm-web-auto").click();
    assert.match(await webMax.getAttribute("placeholder"), /Auto/);
    await webMax.fill("-1");
    assert.ok(await page.locator("#tm-apply").isDisabled());
    await webMax.fill("0");
    assert.ok(await page.locator("#tm-apply").isEnabled());
    await webMax.fill("16");
    await page.locator("#tm-apply").click();
    await page.waitForFunction(() => document.querySelector("#tm-effective-max")?.textContent === "16 px");
    assert.match(await page.locator("#tex-stats").textContent(), /16×16.*bc3_rgba_unorm_srgb.*显式覆写/i);
    const sizeMeta = await readFile(importedMetaPath, "utf8");
    assert.match(sizeMeta, /\[texture\.platforms\]\s+web = \{ max_size = 16 \}/);
    assert.doesNotMatch(sizeMeta, /\b(format|pc|android)\s*=/);

    // Verify TextureType inheritance (Normal -> Web Default BC5, PC inherits BC5) and Custom freeze
    await page.locator("#tm-type").selectOption("normal");
    assert.match(await page.locator("#tm-web option:checked").textContent(), /Default.*BC5/);
    await page.locator("#tm-web").selectOption("rgba8_unorm");
    assert.equal(await webMax.inputValue(), "16");
    await webMax.fill("");
    assert.equal(await page.locator("#tm-web").inputValue(), "rgba8_unorm");
    await page.locator("#tm-apply").click();
    await page.waitForFunction(() => /rgba8_unorm.*显式覆写/i.test(document.querySelector("#tex-stats")?.textContent || ""), undefined, { timeout: 15000 });
    assert.equal(await page.locator("#tm-pc").inputValue(), "");
    assert.equal(await page.locator("#tm-web").inputValue(), "rgba8_unorm");
    assert.match(await readFile(importedMetaPath, "utf8"), /rgba8_unorm/);
    assert.equal(await page.locator("#tm-effective-max").textContent(), "768 px");

    await page.locator("#tex-platform").selectOption("pc");
    await page.waitForFunction(() => /bc5_rg_unorm.*平台默认/i.test(document.querySelector("#tex-stats")?.textContent || ""), undefined, { timeout: 15000 });
    await page.locator("#tm-type").selectOption("custom");
    assert.equal(await page.locator("#tm-pc").inputValue(), "bc5_rg_unorm");
    await page.locator("#tm-reset").click();
    await page.locator("#tm-apply").click();
    await page.waitForFunction(() => /bc7_rgba_unorm_srgb.*平台默认/i.test(document.querySelector("#tex-stats")?.textContent || ""), undefined, { timeout: 15000 });
    assert.doesNotMatch(await readFile(importedMetaPath, "utf8"), /\[texture\.platforms|max_size/);
    assert.equal(await page.locator("#tm-effective-max").textContent(), "Auto · 32×32");

    await page.locator("#tex-platform").selectOption("web");
    await page.waitForFunction(() => /bc3_rgba_unorm_srgb.*平台默认/i.test(document.querySelector("#tex-stats")?.textContent || ""), undefined, { timeout: 15000 });
    await page.locator("#tex-channel").selectOption("r");
    await page.locator("#tex-channel").selectOption("rgba");

    // Persist a partial project policy and restore the defaults for the rest of the test.
    await page.click("#menu-settings-btn");
    await page.click("#texture-settings");
    await page.selectOption("#tc-max", "512");
    await page.fill("#tc-db-color", "43");
    await page.selectOption("#tc-format-color", "rgba8_unorm");
    await page.click("#tc-save");
    await page.waitForFunction(() => document.querySelector("#texture-settings-panel [role=status]")?.textContent.includes("已保存"));
    const compressionPath = resolve(projectDir, "settings/textures.json");
    assert.deepEqual(JSON.parse(await readFile(compressionPath, "utf8")), {
      web: { max_size: 512, psnr_db: { color: 43 }, formats: { color: "rgba8_unorm" } },
    });
    await page.waitForFunction(() => /rgba8_unorm_srgb/.test(document.querySelector("#tex-stats")?.textContent || ""));
    await page.click("#tc-reset");
    await page.click("#tc-save");
    await page.waitForFunction(() => /bc3_rgba_unorm_srgb/.test(document.querySelector("#tex-stats")?.textContent || ""));
    assert.deepEqual(JSON.parse(await readFile(compressionPath, "utf8")), {});
    await page.locator('.rail-btn[data-panel="inspector"]').click();

    // The model stays compact, but its children remain searchable when collapsed.
    await page.locator('[data-folder="/assets/models"]').click();
    const pavilion = page.locator('[data-package-path="/assets/models/pavilion"]');
    const pedestal = page.locator('[data-package-path="/assets/models/pavilion.pedestal"]');
    assert.equal(await pedestal.count(), 0);
    await pavilion.scrollIntoViewIfNeeded();
    await pavilion.locator('[data-cache-hit="true"]').waitFor({ state: "attached" });
    await pavilion.locator(".cb-disclosure").click();
    await pedestal.waitFor();
    assert.equal(await pavilion.locator(".thumb-badge").innerText(), "主模型");
    assert.equal(await pedestal.locator(".thumb-badge").innerText(), "内嵌网格");
    const modelGroup = page.locator(".cb-model-group").filter({ has: pedestal });
    assert.match(await modelGroup.locator(".cb-model-heading").innerText(), /pavilion\.glb.*内嵌资源/s);
    await modelGroup.locator(".cb-model-heading").click();
    assert.equal(await pedestal.count(), 0);
    await pavilion.locator(".cb-disclosure").click();
    await page.click("#cb-view-list");
    await pedestal.waitFor();
    assert.equal(await pedestal.locator(".cb-embedded-label").innerText(), "内嵌");
    assert.equal(await pedestal.locator(".cb-source").innerText(), "pavilion.glb");
    await pavilion.locator(".cb-disclosure").click();
    assert.equal(await pedestal.count(), 0);
    await page.fill("#cb-search", "pavilion.pedestal");
    await pedestal.waitFor();
    assert.equal(await pedestal.locator(".cb-source").innerText(), "pavilion.glb");
    await page.click("#cb-view-grid");
    assert.equal(await pedestal.locator(".asset-card-sub").innerText(), "pavilion.glb");
    await page.fill("#cb-search", "");
    await pavilion.dblclick();
    await page.locator("#model-editor-bar").waitFor({ state: "visible", timeout: 10000 });
    await page.locator("#model-clips .model-clip").first().waitFor();
    assert.match(await page.locator("#me-slot-mat .asset-ref-name").innerText(), /^内嵌 · /);
    await page.locator('#me-slot-mat [role="button"]').click();
    assert.ok((await page.locator(".prop-popover .prop-picker-item").allTextContents()).some(t => t.includes("引擎默认材质")));
    await page.keyboard.press("Escape");
    await page.locator('[data-folder="/assets/materials"]').click();
    await page.locator('.asset-card[data-kind="Material"]').first().dblclick();
    await page.locator("#material-editor-bar").waitFor({ state: "visible", timeout: 10000 });
    await page.locator('.tab[data-tab="scene"]').click();
    await page.locator("#viewport-3d-wrap").waitFor({ state: "visible" });

    // Save project to backend disk & verify clean state and disk persistence
    await page.locator("#save-project").click();
    await page.waitForFunction(() => document.querySelector("#saved-state").textContent === "已保存", undefined, { timeout: 10000 });
    const savedSceneToml = await readFile(resolve(projectDir, "assets/scenes/main.scene.toml"), "utf8");
    assert.match(savedSceneToml, /Cube/);
    assert.match(savedSceneToml, /^version\s*=\s*2\s*$/m);
    assert.match(savedSceneToml, /material_overrides\s*=/);
    assert.doesNotMatch(savedSceneToml, /\b(?:materials|lod_meshes)\s*=/);

    // Download project ZIP from backend /api/project/archive.zip
    const zipDownload = page.waitForEvent("download");
    await page.locator("#menu-project-btn").click();
    await page.locator("#download-zip").click();
    const zipPath = resolve(root, "browser-project.zip");
    await (await zipDownload).saveAs(zipPath);
    assert.equal((await readFile(zipPath)).subarray(0, 2).toString(), "PK");

    // Verify --read-only server enforcement & UI state
    roServer = await start(executable, ["serve", "--project", projectDir, "--host", "127.0.0.1", "--port", "0", "--read-only"]);
    const roPut = await fetch(roServer.base + "/api/project/files", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes: {}, deletes: [] }),
    });
    assert.equal(roPut.status, 403);
    const roPage = await context.newPage();
    roPage.on("pageerror", error => errors.push(error.message));
    await roPage.goto(roServer.base);
    await roPage.waitForFunction(() => document.querySelector("#loading")?.hidden &&
      document.querySelector("#viewport")?.dataset.assetsSettled === "true", undefined, { timeout: 30000 });
    assert.equal(await roPage.locator("#readonly-badge").isVisible(), true);
    assert.equal(await roPage.locator("#save-project").isDisabled(), true);
    await roPage.close();

    // Same-origin export & shader compile security checks
    const crossOrigin = await fetch(base + "/api/export/web", { method: "POST", headers: { Origin: "http://other.example" } });
    assert.equal(crossOrigin.status, 403);
    const crossOriginShader = await fetch(base + "/api/shaders/compile", { method: "POST", headers: { Origin: "http://other.example" } });
    assert.equal(crossOriginShader.status, 403);

    // Export Web from editor (standalone falx-web-server + .fpak v3 + boot.json + shaders.fshader)
    assert.equal(await page.locator("#viewport-perf-hud").isVisible(), true, "scene Viewport HUD must be visible");
    const webZip = resolve(root, "editor-web.zip");
    const webDownload = page.waitForEvent("download", { timeout: 180000 + buildExtraMs });
    await page.locator("#menu-export-btn").click();
    await page.locator("#export-web").click();
    await (await webDownload).saveAs(webZip);
    await page.waitForFunction(() => document.querySelector("#status").textContent.includes("导出 WEB 完整包 完成"));
    await page.screenshot({ path: resolve(root, "editor.png") });
    const webDirectory = resolve(root, "web");
    const web = await extractExport(webZip, webDirectory, "web");
    assert.ok(web.has("shared.fpak") && web.has("game.fpak"), "small-scene Web export must contain shared.fpak and game.fpak");
    assert.ok(web.has("boot.json") && web.has("shaders.fshader"));
    assert.equal(web.has("profiler-client.js"), false, "default editor Web export must strip profiler-client.js");

    // Launch standalone Web Release server (FalxWebServer.exe) and verify unified /.falx/cache/web/<uid>.fcook streaming!
    const webServerBin = resolve(webDirectory, process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server");
    playerServer = await start(webServerBin, ["--directory", webDirectory, "--host", "127.0.0.1", "--port", "0"]);
    // Direct .fpak downloads must be blocked (403) by PakSliceVfs
    assert.equal((await fetch(playerServer.base + "/game.fpak")).status, 403);

    const player = await context.newPage();
    const playerRequests = [];
    player.on("pageerror", error => errors.push(error.message));
    player.on("request", req => playerRequests.push(req.url()));
    await player.goto(playerServer.base + "/?verifyGpu=1");
    try {
      await player.waitForFunction(() => document.querySelector("#status").textContent === "" &&
        document.querySelector("canvas").dataset.psoWarm === "true" &&
        document.querySelector("canvas").dataset.assetsSettled === "true", undefined, { timeout: 30000 });
    } catch (error) {
      throw new Error("WebGPU player: " + await player.locator("#status").textContent(), { cause: error });
    }
    assert.equal(await player.locator("canvas").getAttribute("data-gpu-verification"), "passed");
    assert.match(await player.locator("canvas").getAttribute("data-backend"), /BrowserWebGpu/);
    await player.setViewportSize({ width: 1024, height: 768 });
    await player.waitForFunction(() => document.querySelector("canvas").width === 1024);
    await player.screenshot({ path: resolve(root, "web-player-a.png") });
    await player.waitForTimeout(400);
    await player.screenshot({ path: resolve(root, "web-player-b.png") });

    assert.ok(playerRequests.some(u => u.endsWith("/boot.json")));
    assert.ok(playerRequests.some(u => u.endsWith("/shaders.fshader")));
    assert.ok(playerRequests.some(u => u.includes("/.falx/cache/web/") && u.endsWith(".fcook")));
    assert.ok(playerRequests.every(u => !u.endsWith(".fpak")), "Web Release browser must not directly fetch .fpak");
    assert.ok(playerRequests.every(u => !u.includes("editor-runtime")));
    assert.ok(playerRequests.every(u => !/\.(png|jpg|hdr|glb|gltf)(\?|$)/i.test(u)));

    // WebGPU unavailable fallback message
    const unsupported = await context.newPage();
    await unsupported.addInitScript(() => {
      Object.defineProperty(navigator, "gpu", { value: undefined });
    });
    await unsupported.goto(playerServer.base);
    await unsupported.waitForFunction(() => document.querySelector("#status").textContent !== "加载场景…");
    assert.match(await unsupported.locator("#status").textContent(), /WebGPU|adapter/i);
    await unsupported.close();

    // Windows DX12 export & native verification
    let native;
    if (process.platform === "win32") {
      const dx12Zip = resolve(root, "editor-dx12.zip");
      const dx12Download = page.waitForEvent("download", { timeout: 180000 + buildExtraMs });
      await page.locator("#menu-export-btn").click();
      await page.locator("#export-dx12").click();
      await (await dx12Download).saveAs(dx12Zip);
      await page.waitForFunction(() => document.querySelector("#status").textContent.includes("导出 DX12 完整包 完成"));
      const nativeDirectory = resolve(root, "独立 DX12 游戏");
      const dx12 = await extractExport(dx12Zip, nativeDirectory, "dx12");
      assert.ok(dx12.has("shared.fpak") && dx12.has("game.fpak"));
      const playerPath = resolve(nativeDirectory, "FalxGame.exe");
      const gpu = execFileSync(playerPath, ["--verify-gpu"], { encoding: "utf8", timeout: 15000, windowsHide: true });
      assert.match(gpu, /Dx12: .*verified 2D\/3D texture upload and sampling/);
      native = execFileSync("powershell.exe", [
        "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr",
        "-Executable", playerPath, "-Screenshot", resolve(root, "dx12-player.png"),
      ], { encoding: "utf8", timeout: 45000, windowsHide: true });
      assert.match(native, /DX12 presented/);
      assert.match(native, /PBR required PSOs warmed: true/);
    }

    assert.deepEqual(errors, []);
    await writeFile(resolve(root, "results.json"), JSON.stringify({
      webgpu: "passed", webTextures: "passed", webArchive: [...web.keys()],
      dx12: native ?? "requires a Windows test host", pageErrors: errors,
    }, null, 2));
  } finally {
    await browser?.close();
    playerServer?.process.kill();
    roServer?.process.kill();
    server.process.kill();
  }
});

test("migrated examples/pbr renders on standalone Web server and DX12", { timeout: 360000 + 2 * buildExtraMs }, async () => {
  await mkdir("build/verification", { recursive: true });
  const root = resolve(await mkdtemp("build/verification/pbr-browser-"));
  const executable = buildCli();

  const inspection = execFileSync(executable, ["inspect", "--project", "examples/pbr", "--platform", "web"], { encoding: "utf8", windowsHide: true });
  assert.match(inspection, /USE_ALPHA_MASK.*Bool\(false\)/);
  assert.doesNotMatch(inspection, /USE_BASE_COLOR_TEXTURE/);

  const webZip = resolve(root, "pbr-web.zip");
  cliExport(executable, "web", "examples/pbr", webZip);
  const webDirectory = resolve(root, "web");
  await extractExport(webZip, webDirectory, "web");
  const webServerBin = resolve(webDirectory, process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server");
  const playerServer = await start(webServerBin, ["--directory", webDirectory, "--host", "127.0.0.1", "--port", "0"]);
  let browser;
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
    await page.goto(playerServer.base + "/?verifyGpu=1");
    await page.waitForFunction(() => document.querySelector("canvas").dataset.psoWarm === "true" &&
      document.querySelector("canvas").dataset.assetsSettled === "true", undefined, { timeout: 30000 });
    assert.equal(await page.locator("canvas").getAttribute("data-gpu-verification"), "passed");
    await page.locator("canvas").screenshot({ path: resolve(root, "pbr-web-player.png") });
  } finally {
    await browser?.close();
    playerServer.process.kill();
  }

  if (process.platform === "win32") {
    const dx12Zip = resolve(root, "pbr-dx12.zip");
    cliExport(executable, "dx12", "examples/pbr", dx12Zip);
    const nativeDirectory = resolve(root, "dx12");
    await extractExport(dx12Zip, nativeDirectory, "dx12");
    const log = execFileSync("powershell.exe", [
      "-NoProfile", "-File", resolve("engine/tools/native-window-test.ps1"), "-Pbr",
      "-Executable", resolve(nativeDirectory, "FalxGame.exe"), "-Screenshot", resolve(root, "pbr-dx12-player.png"),
    ], { encoding: "utf8", timeout: 45000, windowsHide: true });
    assert.match(log, /PBR required PSOs warmed: true/);
  }
});


test(
  "Pioneer GLB skeletal animation preview",
  { skip: !process.env.FALX_PIONEER, timeout: 360000 },
  async () => {
    await mkdir("build/verification", { recursive: true });
    const root = await mkdtemp("build/verification/pioneer-");
    console.log("Pioneer evidence", resolve(root));
    const projectDir = resolve(root, "small-scene");
    await copyFreshProject("examples/small-scene", projectDir);
    const source = resolve(projectDir, "assets/models/Pioneer.glb");
    await cp(process.env.FALX_PIONEER, source);
    const server = await start(buildCli(), [
      "serve",
      "--project",
      projectDir,
      "--port",
      "0",
      "--host",
      "127.0.0.1",
    ]);
    let browser;
    try {
      browser = await chromium.launch({
        channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
        headless: true,
      });
      const page = await browser.newPage({ viewport: { width: 1740, height: 1120 } });
      const errors = [],
        urls = [];
      page.on("request", (r) => urls.push(r.url()));
      page.on("pageerror", (e) => {
        errors.push(e.message);
        console.log(e.message);
      });
      page.on("console", (m) => {
        if (m.type() === "error" || /validation error/i.test(m.text())) {
          errors.push(m.text());
          console.log(m.text().slice(0, 500));
        }
      });
      const el = (s) => page.locator(s);
      await page.goto(server.base);
      await el("#loading").waitFor({ state: "hidden" });
      await el('[data-folder="/assets/models"]').click();
      await el('[data-package-path="/assets/models/Pioneer"]').dblclick();
      try {
        await el("#model-clips .model-clip").first().waitFor();
        assert.equal(await el("#model-clips .model-clip").count(), 187);
        const controls = el("#motion-controls");
        await el("#motion-controls[data-ready=true]").waitFor({ timeout: 20000 });
        await page.waitForFunction(
          () => document.querySelector("#viewport")?.dataset.assetsSettled === "true"
        );
        const screen = async (name) => {
          await page.evaluate(
            () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
          );
          return page.screenshot({ path: resolve(root, name + ".png") });
        };
        const clips = el("#model-clips .model-clip");
        const clipIds = await clips.evaluateAll((rows) => rows.map((row) => row.dataset.uid));
        const fetched = () => new Set(urls.filter((url) => clipIds.some((uid) => url.includes(uid))));
        assert.equal(fetched().size, 0);
        const meta = await readFile(source + ".meta");
        const search = page.getByLabel("搜索动作");
        const mode = page.getByLabel("播放模式");
        const click = (name) => page.getByRole("button", { name, exact: true }).click();
        const selected = (name) =>
          page.waitForFunction((n) => document.querySelector("#current-motion")?.textContent === n, name, {
            timeout: 8000,
          });
        const setTime = async (f) => {
          await page.getByLabel("时间轴").evaluate((el, f) => {
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(
              el,
              String(+el.max * f)
            );
            el.dispatchEvent(new Event("input", { bubbles: true }));
          }, f);
          await page.waitForFunction(
            () => document.querySelector("#motion-controls")?.dataset.playing === "false"
          );
        };
        const offset = async () =>
          Math.hypot(...(await controls.getAttribute("data-offset")).split(",").map(Number));
        const display = page.getByLabel("骨骼显示");
        await screen("rest");
        await search.fill("Walk");
        assert.equal(await clips.count(), 64);
        await clips.first().click();
        await selected("Walk_F");
        await click("暂停");
        await click("停止");
        await click("下一步");
        assert.ok(+(await page.getByLabel("时间轴").inputValue()) > 0);
        await click("上一步");
        assert.equal(+(await page.getByLabel("时间轴").inputValue()), 0);
        await page.getByLabel("速度").selectOption("2");
        await mode.selectOption("order");
        await click("播放");
        await selected("RM_Walk_F");
        await click("暂停");
        await setTime(0.75);
        await display.selectOption("both");
        await el(".motion-overlay circle").first().waitFor();
        assert.equal(await el(".motion-overlay circle").count(), 50);
        await screen("walk");
        assert.ok((await offset()) < 0.001);
        await page.getByLabel("Root Motion").check();
        await page.getByLabel("跟随", { exact: true }).check();
        await screen("motion");
        assert.ok((await offset()) > 0.7);
        await page.getByLabel("Root Motion").uncheck();
        await el('.motion-overlay circle[data-joint="33"]').dispatchEvent("click");
        await el('#joint-tree [data-joint="33"][aria-pressed=true]').waitFor();
        await page.getByLabel("搜索骨骼").fill("Chest");
        await el('#joint-tree [data-joint="38"]').click();
        assert.equal(await el('.motion-overlay circle[data-joint="38"]').getAttribute("r"), "6");
        assert.equal(await el(".motion-trs code").count(), 10);
        await screen("joint");
        await display.selectOption("bones");
        await screen("skeleton");
        await display.selectOption("mesh");
        await click("部件 4");
        await el(".motion-inspector label input").first().uncheck();
        await screen("attachments");
        await click("显示完整模型");
        await click("动作 64");
        await search.fill("not-a-clip");
        assert.ok(await el("#motion-play").isDisabled());
        await search.fill("");
        assert.equal(await clips.count(), 187);
        await search.fill("RM_Walk_F");
        const firstName = await clips.first().locator("strong").innerText();
        const lastName = await clips.last().locator("strong").innerText();
        await mode.selectOption("all");
        await clips.last().click();
        await selected(lastName);
        await selected(firstName);
        await mode.selectOption("once");
        await page.waitForFunction(
          () => document.querySelector("#motion-controls").dataset.playing === "false"
        );
        await mode.selectOption("repeat");
        await click("播放");
        await page.waitForFunction(
          () => Number(document.querySelector('input[aria-label="时间轴"]').value) > 0.5
        );
        await page.waitForFunction(
          () => Number(document.querySelector('input[aria-label="时间轴"]').value) < 0.4
        );
        await selected(firstName);
        await click("停止");
        await click("恢复绑定姿态");
        await selected("绑定姿态");
        assert.ok(fetched().size < 10);
        // Reopen a clip from the collection and keep the paused pose while isolating a child mesh.
        await el('[data-package-path="/assets/models/Pioneer"] .cb-disclosure').click();
        await el(".cb-clip-group").click();
        // The asset grid only mounts visible rows. Scroll through the expanded collection.
        const walkCard = '.asset-card[data-uid="' + clipIds[2] + '"]';
        await page.waitForFunction(selector => {
          const grid = document.querySelector("#cb-assets");
          if (grid.querySelector(selector)) return true;
          grid.scrollTop += grid.clientHeight * 0.8;
          return false;
        }, walkCard, { polling: 80 });
        await el(walkCard).dblclick();
        await selected("Walk_F");
        await click("暂停");
        await setTime(0.42);
        const at = await page.getByLabel("时间轴").inputValue();
        await el("#cb-assets").evaluate(grid => { grid.scrollTop = 0; });
        await el('.asset-card.cb-child[data-kind="Mesh"]').first().dblclick();
        await el("#motion-controls button").filter({ hasText: "完整模型" }).click();
        assert.equal(await page.getByLabel("时间轴").inputValue(), at);
        await selected("Walk_F");
        await search.fill("Run_F");
        await clips.first().click();
        await clips.nth(1).click();
        await selected(await clips.nth(1).locator("strong").innerText());
        await click("暂停");
        await page.waitForFunction(
          () => document.querySelector("#viewport")?.dataset.assetsSettled === "true"
        );
        await selected(await clips.nth(1).locator("strong").innerText());
        assert.deepEqual(await readFile(source + ".meta"), meta);
        assert.deepEqual(await readFile(source), await readFile(process.env.FALX_PIONEER));
      } finally {
        await page.screenshot({ path: resolve(root, "opened.png") });
      }
      assert.deepEqual(errors, []);
    } finally {
      await browser?.close();
      server.process.kill();
    }
  }
);

// Two primitives share a rig. The attachment and the joint deliberately have the same name.
async function rigFixture(invalidJoint = false, rest = false) {
  const file = await readFile("examples/small-scene/assets/models/pavilion.glb");
  const len = file.readUInt32LE(12);
  const doc = JSON.parse(file.subarray(20, 20 + len));
  let data = file.subarray(28 + len);
  const append = (bytes, type, count, componentType, normalized = false) => {
    const bufferView =
      doc.bufferViews.push({ buffer: 0, byteOffset: data.length, byteLength: bytes.length }) - 1;
    data = Buffer.concat([data, bytes]);
    return doc.accessors.push({ bufferView, count, type, componentType, normalized }) - 1;
  };
  for (const mesh of doc.meshes.slice(0, 2)) {
    const a = mesh.primitives[0].attributes;
    const count = doc.accessors[a.POSITION].count;
    const weights = Buffer.alloc(count * 4);
    for (let i = 0; i < count; ++i) weights[4 * i] = 255;
    a.JOINTS_0 = append(Buffer.alloc(count * 4, invalidJoint ? 2 : 0), "VEC4", count, 5121);
    a.WEIGHTS_0 = append(weights, "VEC4", count, 5121, true);
    a.JOINTS_1 = a.JOINTS_0;
    a.WEIGHTS_1 = append(Buffer.alloc(count * 4), "VEC4", count, 5121, true);
  }
  doc.buffers[0].byteLength = data.length;
  doc.scene = 1;
  doc.scenes = [{ nodes: [4] }, { nodes: [0, 1, 3] }];
  doc.nodes = [
    { mesh: 0, skin: 0 },
    { mesh: 1, skin: 0 },
    { name: "duplicate", mesh: 2, translation: [2, 0, 0] },
    { name: "duplicate", children: [2] },
    { mesh: 2, name: "other scene" },
  ];
  doc.skins = [{ joints: [3] }];
  doc.animations[0].channels[0].target.node = 3;
  doc.animations.push({
    name: "invalid",
    channels: [{ sampler: 0, target: { node: 99, path: "rotation" } }],
    samplers: doc.animations[0].samplers,
  });
  if (rest) doc.animations = [];
  return encodeGlb(doc, data);
}

test(
  "GLB preview uses the selected scene and recovers from broken rigs and clips",
  { timeout: 160000 },
  async () => {
    await mkdir("build/verification", { recursive: true });
    const root = await mkdtemp("build/verification/rig-");
    const projectDir = resolve(root, "small-scene");
    await copyFreshProject("examples/small-scene", projectDir);
    for (const model of ["Good", "Broken", "Rest"]) {
      await writeFile(
        resolve(projectDir, "assets/models/" + model + ".glb"),
        await rigFixture(model === "Broken", model === "Rest")
      );
    }
    const server = await start(buildCli(), [
      "serve",
      "--project",
      projectDir,
      "--port",
      "0",
      "--host",
      "127.0.0.1",
    ]);
    let browser;
    try {
      browser = await chromium.launch({
        channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
        headless: true,
      });
      const page = await browser.newPage({ viewport: { width: 1640, height: 1080 } });
      const errors = [];
      page.on("pageerror", (e) => errors.push(e.message));
      const el = (s) => page.locator(s);
      const model = (name) => el('[data-package-path="/assets/models/' + name + '"]');
      await page.goto(server.base);
      await el("#loading").waitFor({ state: "hidden" });
      await el('[data-folder="/assets/models"]').click();
      await model("Rest").dblclick();
      await el("#motion-controls[data-ready=true]").waitFor();
      assert.equal(await el("#motion-play").count(), 0);
      await page.getByLabel("骨骼显示").selectOption("bones");
      await el(".motion-overlay circle").waitFor();
      await model("Broken").dblclick();
      await el("#motion-controls [role=alert]").waitFor();
      assert.match(await el("#motion-controls").innerText(), /joints/);
      await model("Good").dblclick();
      await el("#motion-controls[data-ready=true]").waitFor();
      await page.getByRole("button", { name: "部件 3", exact: true }).click();
      assert.equal(await el(".motion-inspector label input").count(), 3);
      await page.getByRole("button", { name: "动作 2", exact: true }).click();
      const clips = el(".model-clip");
      await clips.last().click();
      await el("#motion-controls [role=alert]").waitFor();
      assert.match(await el("#motion-controls").innerText(), /invalid/);
      await clips.first().click();
      await page.waitForFunction(
        () => Number(document.querySelector('input[aria-label="时间轴"]').value) > 0.1
      );
      assert.equal(await el("#motion-controls [role=alert]").count(), 0);
      await page.getByLabel("骨骼显示").selectOption("both");
      await el(".motion-overlay circle").waitFor();
      assert.equal(await el(".motion-overlay circle").count(), 1);
      assert.deepEqual(errors, []);
    } finally {
      await browser?.close();
      server.process.kill();
    }
  }
);

async function assertCachedDeviceCapabilities(page) {
  const reads = await page.evaluate(async () => {
    const counts = { features: 0, limits: 0 };
    const prototype = GPUDevice.prototype;
    const original = Object.getOwnPropertyDescriptors(prototype);
    try {
      for (const key of Object.keys(counts)) {
        Object.defineProperty(prototype, key, {
          ...original[key],
          get() {
            counts[key]++;
            return original[key].get.call(this);
          },
        });
      }
      for (let i = 0; i < 4; i++) await new Promise(requestAnimationFrame);
      return counts;
    } finally {
      for (const key of Object.keys(counts)) Object.defineProperty(prototype, key, original[key]);
    }
  });
  assert.deepEqual(reads, { features: 0, limits: 0 }, "warm frames must reuse device capabilities");
}

test(
  "scene flight navigation draws no center dot while preserving guide toggles",
  { timeout: 90000 },
  async () => {
    const server = await start(buildCli(), [
      "serve",
      "--project",
      "examples/small-scene",
      "--read-only",
      "--port",
      "0",
      "--host",
      "127.0.0.1",
    ]);
    let browser;
    try {
      browser = await chromium.launch({
        channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
        headless: true,
      });
      const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
      const errors = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await page.goto(server.base);
      await page.waitForFunction(
        () =>
          document.querySelector("#loading")?.hidden &&
          document.querySelector("#viewport")?.dataset.psoWarm === "true",
        undefined,
        { timeout: 60000 }
      );
      await assertCachedDeviceCapabilities(page);
      const waitFrames = () =>
        page.evaluate(
          () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))
        );
      const overlay = page.locator(".scene-overlay");
      const overlayVisible = async () => {
        await waitFrames();
        return overlay.evaluate((c) =>
          c
            .getContext("2d")
            .getImageData(0, 0, c.width, c.height)
            .data.some((v) => v !== 0)
        );
      };
      const flying = () =>
        page.evaluate(() => document.querySelector("#viewport")?.dataset.flying === "true");
      const box = await page.locator("#viewport").boundingBox();
      const x = box.x + box.width / 2;
      const y = box.y + box.height / 2;

      assert.equal(await overlayVisible(), true, "scene guides should be visible by default");
      await page.mouse.move(x, y);
      await page.keyboard.press("g");
      assert.equal(await overlayVisible(), false, "G should hide all scene guides");

      // Held right-click flight must not draw a center dot.
      await page.mouse.down({ button: "right" });
      await page.waitForFunction(() => document.querySelector("#viewport")?.dataset.flying === "true");
      assert.equal(await overlayVisible(), false, "holding RMB must not draw a center dot");
      await page.keyboard.press("g");
      assert.equal(await overlayVisible(), true, "G should restore guides during RMB flight");
      await page.keyboard.press("g");
      assert.equal(await overlayVisible(), false, "G should hide guides again during RMB flight");
      await page.mouse.up({ button: "right" });
      await page.waitForFunction(() => document.querySelector("#viewport")?.dataset.flying === "false");
      assert.equal(await flying(), false);

      // Toolbar locked flight must also draw no center dot.
      await page.click("#vt-fly");
      await page.waitForFunction(
        () =>
          document.pointerLockElement?.id === "viewport" &&
          document.querySelector("#viewport")?.dataset.flying === "true"
      );
      assert.equal(await overlayVisible(), false, "locked flight must not draw a center dot");
      await page.keyboard.press("g");
      assert.equal(await overlayVisible(), true, "G should restore guides during locked flight");
      await page.keyboard.press("Escape");
      await page.waitForFunction(
        () => !document.pointerLockElement && document.querySelector("#viewport")?.dataset.flying === "false"
      );
      assert.deepEqual(errors, []);
    } finally {
      await browser?.close();
      server.process.kill();
    }
  }
);

test("Shader downloads recover from interruptions without reloading successful objects", { timeout: 150000 }, async () => {
  await mkdir("build/verification/ecs-v2-h-validation", { recursive: true });
  const root = await mkdtemp("build/verification/ecs-v2-h-validation/shader-delivery-");
  const project = resolve(root, "project");
  let server, browser;
  try {
    await copyFreshProject("examples/shader-material-v2-demo", project);
    // Same source, different manifest, not referenced by the startup world.
    const extra = "b2000002-0000-4000-8000-000000000077";
    const material = "b2000003-0000-4000-8000-000000000077";
    await writeFile(resolve(project, "assets/shaders/inspect_only.shader.toml"),
      `uid = "${extra}"\nname = "InspectOnly"\nsource = "wind_foliage.wesl"\n`);
    await writeFile(resolve(project, "assets/materials/inspect_only.material.toml"),
      `schema_version = 2\nuid = "${material}"\nshader = "${extra}"\n`);
    server = await start(buildCli(), ["serve", "--project", project, "--port", "0", "--host", "127.0.0.1", "--read-only"]);
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    const page = await browser.newPage({ viewport: { width: 760, height: 730 }, hasTouch: true });
    const requests = new Map();
    let failed, manifestReads = 0, legacyPosts = 0, inspected = 0;
    const objects = "**/.falx/cache/shaders/web/*.fshader";
    page.on("request", r => {
      if (r.url().endsWith("/api/shaders/compile")) legacyPosts++;
      if (r.url().includes("/api/shaders/manifest?base=1")) manifestReads++;
      if (r.url().includes("/api/shaders/manifest?uid=" + extra)) inspected++;
    });
    await page.route(objects, route => {
      const url = route.request().url();
      failed ??= url;
      const attempts = (requests.get(url) || 0) + 1;
      requests.set(url, attempts);
      if (url === failed && attempts <= 4) return route.abort("connectionreset");
      return route.continue();
    });
    await page.goto(server.base);
    await page.locator("#retry-project-shaders").waitFor({ timeout: 60000 });
    assert.equal(requests.get(failed), 4);
    assert.ok(requests.size > 1);
    const complete = page.waitForResponse(r => r.url() === failed && r.ok());
    await page.locator("#retry-project-shaders").tap();
    assert.match((await complete).headers()["cache-control"], /no-store/);
    await page.locator("#viewport-shader-status").waitFor({ state: "hidden" });
    for (const [url, count] of requests) assert.equal(count, url === failed ? 5 : 1, url);
    assert.equal(manifestReads, 2);
    assert.equal(legacyPosts, 0);
    const reload = page.waitForResponse(r => r.url() === failed && r.ok());
    await page.reload();
    await reload;
    await page.locator("#viewport-shader-status").waitFor({ state: "hidden" });
    assert.equal(requests.get(failed), 6);
    assert.equal(manifestReads, 3);
    await page.waitForFunction(() => document.querySelector("#viewport")?.dataset.assetsSettled === "true");
    assert.equal(inspected, 0);
    // Narrow layouts collapse the content browser. Restore the dock before
    // checking that browsing does not request the inspection-only program.
    await page.setViewportSize({ width: 1600, height: 1000 });
    if (await page.locator("#bottom-dock.collapsed").count()) {
      await page.locator("#btn-bottom-collapse").click();
    }
    await page.locator('[data-folder="/assets/materials"]').click();
    const card = page.locator('[data-package-path="/assets/materials/inspect_only"]');
    await card.waitFor();
    assert.equal(inspected, 0);
    await card.dblclick();
    await page.locator("#mat2-param-translucency").waitFor();
    assert.equal(inspected, 1);
  } finally {
    await browser?.close();
    server?.process.kill();
    await rm(root, { recursive: true, force: true, maxRetries: 3 });
  }
});

test(
  "Shader & Material 2.0 demo: Auto-UI, incremental single-shader compile, .wesl error line reporting, ghost-texture cleanup, and GBuffer debug views",
  { timeout: 240000 },
  async t => {
    await mkdir("build/verification/ecs-v2-h-validation", { recursive: true });
    const root = await mkdtemp("build/verification/ecs-v2-h-validation/shader-v2-e2e-");
    t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
    const projectDir = resolve(root, "shader-material-v2-demo");
    await copyFreshProject("examples/shader-material-v2-demo", projectDir);
    const server = await start(buildCli(), ["serve", "--project", projectDir, "--port", "0", "--host", "127.0.0.1"]);
    const { base } = server;
    let browser;
    try {
      browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
      const page = await browser.newPage({ viewport: { width: 1740, height: 1160 } });
      const errors = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", msg => {
        if (msg.type() === "error" || /validation error/i.test(msg.text())) {
          console.error("[browser console]", msg.text());
          errors.push(msg.text());
        }
      });
      const el = selector => page.locator(selector);
      const windUid = "b2000002-0000-4000-8000-000000000001";
      const downloads = new Set();
      const selections = [];
      page.on("response", response => {
        const { pathname, searchParams } = new URL(response.url());
        if (!response.ok()) return;
        if (pathname.endsWith(".fshader")) downloads.add(pathname);
        if (pathname === "/api/shaders/manifest" &&
            (searchParams.get("uid") === windUid ||
              searchParams.get("include")?.split(",").includes(windUid))) {
          selections.push(response);
        }
      });
      const shadersCompiled = page.waitForResponse(
        r => r.url().includes("/api/shaders/manifest?base=1") && r.request().method() === "GET",
        { timeout: 60000 }
      );
      await page.goto(base);
      await el("#loading").waitFor({ state: "hidden" });
      const compileResp = await shadersCompiled;
      assert.equal(compileResp.status(), 200, "project shader library must compile cleanly");
      await el("#viewport-shader-status").waitFor({ state: "hidden", timeout: 60000 });
      await page.waitForFunction(
        () =>
          document.querySelector("#viewport")?.dataset.assetsSettled === "true" &&
          document.querySelector("#viewport")?.dataset.psoWarm === "true",
        undefined,
        { timeout: 60000 }
      );
      // Let replacement project ShaderLibrary finish swapping onto WebGPU pipelines.
      await page.waitForTimeout(1500);
      await page.waitForFunction(
        () => document.querySelector("#viewport")?.dataset.psoWarm === "true",
        undefined,
        { timeout: 30000 }
      );
      await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));

      // Three instances of the same active shader share a download before any
      // material inspector is opened. A working Lit fallback alone is insufficient.
      assert.equal(selections.length, 1, "expected a single scene request for WindFoliage");
      const surface = (await selections[0].json()).shaders.find(s => s.uid === windUid);
      assert.ok(surface && downloads.has(surface.url), "the active surface must be installed");

      // 1. Verify GBuffer / Material Debug View switcher changes rendered output cleanly.
      const litShot = await el("#viewport").screenshot({ path: resolve(root, "v2-lit.png") });
      await el("#viewport-debug-view").selectOption("base_color");
      await page.waitForFunction(
        () => document.querySelector("#viewport")?.dataset.psoWarm === "true",
        undefined,
        { timeout: 30000 }
      );
      await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
      const baseShot = await el("#viewport").screenshot({ path: resolve(root, "v2-debug-basecolor.png") });
      await el("#viewport-debug-view").selectOption("shading_model");
      await page.waitForFunction(
        () => document.querySelector("#viewport")?.dataset.psoWarm === "true",
        undefined,
        { timeout: 30000 }
      );
      await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
      const smShot = await el("#viewport").screenshot({ path: resolve(root, "v2-debug-shadingmodel.png") });
      assert.ok(!litShot.equals(baseShot) || !litShot.equals(smShot), "debug view switcher must alter viewport output");
      await el("#viewport-debug-view").selectOption("lit");

      // 2. Open custom shader grandchild material (3-level inheritance with lock_static_switches) and check Auto-UI.
      await el('[data-folder="/assets/materials"]').click();
      await el('[data-package-path="/assets/materials/leaf_autumn_variant"]').dblclick();
      await el("#mat2-param-translucency").waitFor();
      await el("#mat2-param-tip_color").waitFor();
      assert.equal(await el("#mat2-kw-USE_WIND").isDisabled(), true, "locked static switch must be disabled on grandchild");
      await el('[data-package-path="/assets/materials/master_wind_foliage"]').dblclick();
      await el("#mat-shader").waitFor();
      await el("#mat-shader").click();
      const v2ShaderOpts = await el('.prop-popover [role="option"]').evaluateAll(opts =>
        opts.map(o => ({ value: o.dataset.optionValue || "", label: (o.textContent || "").toLowerCase() }))
      );
      await page.keyboard.press("Escape");
      assert.ok(v2ShaderOpts.length >= 4, `expected built-in + custom surface shaders, got ${JSON.stringify(v2ShaderOpts)}`);
      for (const forbidden of ["shadow", "skybox", "tone-map", "tonemap", "ui_2d", "/shaders/ui"]) {
        assert.ok(
          !v2ShaderOpts.some(o => o.label.includes(forbidden)),
          `#mat-shader must exclude non-Surface shader '${forbidden}', got: ${JSON.stringify(v2ShaderOpts)}`
        );
      }

      // 3. Inject an inactive ghost texture override via API + clean it via 1-click ghost cleanup endpoint.
      const rigidUid = "b2000003-0000-4000-8000-000000000004";
      const rigidPath = resolve(projectDir, "assets/materials/foliage_rigid_default_fallback.material.toml");
      const rigidBefore = await readFile(rigidPath, "utf8");
      await writeFile(rigidPath, rigidBefore + '\n[textures]\nalbedo_map = "00000000-0000-4000-8000-000000000099"\n');
      const cleanRes = await fetch(`${base}/api/materials/${rigidUid}/clean-ghost-textures`, {
        method: "POST",
        headers: { "Content-Type": "application/json", Origin: base },
        body: JSON.stringify({ active_slots: [] }),
      });
      assert.equal(cleanRes.status, 200);
      const cleanJson = await cleanRes.json();
      assert.deepEqual(cleanJson.removed, ["albedo_map"]);

      // 4. Test incremental single-shader hot reload & structured .wesl compile error line reporting.
      const windPath = resolve(projectDir, "assets/shaders/wind_foliage.wesl");
      const windOriginal = await readFile(windPath, "utf8");
      const okRes = await fetch(`${base}/api/shaders/compile-one?uid=${windUid}&target=web`, {
        method: "POST",
        headers: { Origin: base },
      });
      assert.equal(okRes.status, 200);
      await writeFile(windPath, windOriginal + "\nfn broken_syntax( { }\n");
      const errRes = await fetch(`${base}/api/shaders/compile-one?uid=${windUid}&target=web`, {
        method: "POST",
        headers: { Origin: base },
      });
      assert.equal(errRes.status, 422);
      const errJson = await errRes.json();
      assert.equal(errJson.ok, false);
      assert.ok(errJson.diagnostic.line >= 1, `expected diagnostic line number, got ${JSON.stringify(errJson)}`);
      await writeFile(windPath, windOriginal);
      const recoverRes = await fetch(`${base}/api/shaders/compile-one?uid=${windUid}&target=web`, {
        method: "POST",
        headers: { Origin: base },
      });
      assert.equal(recoverRes.status, 200);

      assert.deepEqual(errors, []);
    } finally {
      await browser?.close();
      server.process.kill();
    }
  }
);

test("Map attachments survive independent removal, undo, redo and save/reopen", async t => {
  await mkdir("build/verification", { recursive: true });
  const root = await mkdtemp("build/verification/map-attachments-");
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 5 }));
  await copyFreshProject(resolve("examples/small-scene"), resolve(root, "project"));
  const server = await startTestEditor(resolve(root, "project"), false);
  t.after(() => server.process.kill());
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  const light = "falx.lightmap", mirror = "falx.planar_reflection";
  const component = key => page.locator(`[data-component-key="${key}"]`);
  const select = () => page.locator('.tree-row[data-id="7"][data-loaded="true"]').click();
  const add = async key => {
    await page.click("#ins-add-component");
    await page.click(`[data-component-add="${key}"]`);
    await component(key).waitFor();
  };
  const remove = async key => {
    await component(key).locator('button[aria-label^="移除"]').click();
    await component(key).waitFor({ state: "detached" });
  };
  await page.goto(server.base);
  await select();
  const mesh = await page.locator("[data-mesh]").getAttribute("data-mesh");
  await add(mirror);
  await add(light);
  await remove(mirror);
  assert.ok(await component(light).isVisible());
  await page.click("#undo");
  await component(mirror).waitFor();
  await page.click("#redo");
  await component(mirror).waitFor({ state: "detached" });
  await page.click("#undo");
  await remove(light);
  assert.ok(await component(mirror).isVisible());
  await page.click("#undo");
  await component(light).waitFor();
  const [saved] = await Promise.all([
    page.waitForResponse(r => r.request().method() === "PUT" && r.url().endsWith("/api/project/map")),
    page.click("#save-project"),
  ]);
  assert.ok(saved.ok(), await saved.text());
  const [patch] = saved.request().postDataJSON().patches;
  assert.deepEqual(patch.path, [7]);
  assert.deepEqual(Object.keys(patch.after).sort(), [light, mirror]);
  assert.deepEqual(patch.after[mirror].plane, [0, 1, 0, 0]);
  assert.ok(patch.after[light].texture);
  await page.waitForFunction(() => document.querySelector("#saved-state")?.textContent === "已保存");
  await page.reload();
  await select();
  await component(light).waitFor();
  await component(mirror).waitFor();
  assert.equal(await page.locator("[data-mesh]").getAttribute("data-mesh"), mesh);
  assert.deepEqual(errors, []);
});

const allExamples = process.env.FALX_LOCAL_EXAMPLES === "1";
const playExamples = ["small-scene", "world-streaming-demo", "rain", "starfall"];
if (allExamples) playExamples.push("college-office", "pbr", "gameplay-ui-demo", "shader-material-v2-demo");
for (const example of playExamples) {
  const local = { rain: "after-the-rain", starfall: "starfall-front", "college-office": "college-office" }[example];
  test("Play and return to the editor in " + example, {
    timeout: 480000, skip: !!local && !allExamples && !process.env["FALX_CITY_" + example.toUpperCase()],
  }, async t => {
    const dir = "build/verification/ecs-v2-h-validation";
    await mkdir(dir, { recursive: true });
    const root = await mkdtemp(dir + "/play-");
    t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
    const project = resolve(root, "project");
    const source = local && allExamples
      ? process.env.FALX_LOCAL_EXAMPLES_DIR || "build/verification/ecs-cell-layout/local-examples"
      : "examples";
    await copyFreshProject(resolve(source, local ?? example), project);
    const server = await start(buildCli(), ["serve", "--project", project, "--host", "127.0.0.1", "--port", "0"]);
    let browser;
    try {
      browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
      const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      const errors = [], counts = new Map(), mapReads = new Map();
      let captureBodies = true;
      const objectType = async response => {
        const bytes = await response.body();
        const raw = bytes.toString("ascii", 0, 8) === "FLXZ0001" ? zstdDecompressSync(bytes.subarray(16)) : bytes;
        assert.equal(raw.readUInt32LE(8), 8);
        const magic = raw.toString("ascii", 0, 8);
        if (magic !== "FLXWLD01") return magic;
        // A second Edit map (e.g. a streamed sublevel) cannot prove a Play read.
        const revision = 52 + raw.readUInt32LE(48);
        assert.equal(raw.toString("utf8", 52, revision), "web");
        const purpose = raw.readUInt8(revision + 4 + raw.readUInt32LE(revision));
        return magic + "/" + ["edit", "play", "release"][purpose];
      };
      const checkReads = async (phase, previous = new Set()) => {
        // Only Edit requests the cold hierarchy. Play builds its tree from the live World.
        const required = ["FLXWLD01/" + phase, "FLXCEL01"];
        if (phase === "edit") required.push("FLXTRE01");
        for (const [version, responses] of mapReads) {
          if (previous.has(version)) continue;
          const types = new Set(await Promise.all(responses));
          if (required.every(type => types.has(type))) return;
        }
        assert.fail(phase + " did not read an independent v8 map with " + required.join(", "));
      };
      page.on("pageerror", err => errors.push(err.message));
      page.on("response", res => {
        const path = new URL(res.url()).pathname;
        if (path.startsWith("/api/gameplay/") || path.startsWith("/api/project/") || path.endsWith(".fcook")) {
          const object = path.match(/^\/api\/project\/map\/([a-f0-9]{64})\//);
          if (object && res.ok()) {
            const [, version] = object;
            if (!mapReads.has(version)) mapReads.set(version, []);
            // Read immediately to avoid eviction by large textures. Track versions
            // during save/reload too, but navigation can discard those response bodies.
            if (captureBodies) mapReads.get(version).push(objectType(res).catch(e => { errors.push(e.message); }));
          }
          const key = (object ? "map objects" : path.endsWith(".fcook") ? "fcook" : path) + "/" + res.status();
          counts.set(key, (counts.get(key) || 0) + 1);
        }
      });
      let delayed, attempts = 0;
      if (example === "starfall") {
        await page.route(/\.fcook(\?|$)/, async route => {
          const url = route.request().url();
          delayed ??= url;
          if (url === delayed && ++attempts === 1) {
            await new Promise(resolve => setTimeout(resolve, 300));
            return route.fulfill({ status: 503, body: "temporary interruption" });
          }
          return route.continue();
        });
      }
      const viewport = page.locator("#viewport");
      const startTime = performance.now();
      const report = phase => t.diagnostic(JSON.stringify({
        phase, ms: Math.round(performance.now() - startTime), requests: Object.fromEntries(counts),
      }));
      // The empty bootstrap World can report settled before the Map has opened.
      // These fixtures all require external assets in the startup scene.
      const settle = () => page.waitForSelector(
        '#viewport[data-pso-warm="true"][data-assets-settled="true"][data-pending-assets="0"][data-shader-state="ready"]',
        { timeout: 120000 },
      );
      const openScene = async navigate => {
        await Promise.all([
          page.waitForResponse(r => new URL(r.url()).pathname.endsWith(".fcook") && r.ok(), { timeout: 120000 }),
          navigate(),
        ]);
        await page.waitForSelector('.tree-row[data-loaded="true"]', { timeout: 120000 });
        await settle();
      };
      try {
        await openScene(() => page.goto(server.base));
        report("edit");
        await checkReads("edit");
        captureBodies = false;
        assert.equal(counts.get("/api/gameplay/build/200"), undefined);
        if (example === "small-scene") {
          const select = () => page.locator('.tree-row[data-id="7"]').click();
          await select();
          const x = page.locator("#px");
          assert.equal(+await x.inputValue(), 0);
          await x.fill("2");
          await x.press("Tab");
          const saved = page.waitForResponse(r => r.request().method() === "PUT" &&
            new URL(r.url()).pathname === "/api/project/map");
          await page.locator("#save-project").click();
          assert.ok((await saved).ok());
          await page.waitForFunction(() => document.querySelector("#saved-state")?.textContent === "已保存");
          await openScene(() => page.reload());
          await select();
          assert.equal(+await x.inputValue(), 2);
          assert.equal(counts.get("/api/gameplay/build/200"), undefined);
        }
        const editVersions = new Set(mapReads.keys());
        await page.locator('[data-dock="console"]').click();
        captureBodies = true;
        const [build] = await Promise.all([
          page.waitForResponse(r => new URL(r.url()).pathname === "/api/gameplay/build", { timeout: 180000 }),
          page.locator("#vt-play").click(),
        ]);
        if (!build.ok()) assert.fail("Gameplay build " + build.status() + ": " + (await build.text()).slice(-2000));
        await page.waitForSelector('#vt-play-status[data-status="playing"]', { timeout: 180000 });
        await settle();
        report("play");
        assert.ok(counts.get("/api/gameplay/build/200"));
        await checkReads("play", editVersions);
        captureBodies = false;
        if (example === "starfall") {
          assert.ok(attempts >= 2, "interrupted Cook request was not retried");
          await page.waitForFunction(() => document.querySelector("#logs")?.textContent.includes("STARFALL ready"), undefined, { timeout: 75000 });
        }
        if (example === "world-streaming-demo") {
          // Stage 6 begins the retreat at 320 m. Stage 0 logs the state after
          // reaching 520 m, before the next approach changes residency.
          await page.waitForFunction(() => document.querySelector("#logs")?.textContent.includes("WORLD_STREAMING_STAGE stage=0"));
          const logs = await page.locator("#logs").textContent();
          const stage = n => logs.match(new RegExp("WORLD_STREAMING_STAGE stage=" + n + " z=[0-9.]+ mounted_boxes=(\\d+) split_groups=(\\d+)"));
          const near = stage(4), far = stage(0);
          assert.ok(near && far && +near[1] > +far[1] && +near[2] > +far[2], logs);
          assert.match(logs, /WORLD_STREAMING_EVICT reclaimed=[1-9]/);
          assert.match(logs, /night_lights=true.*night_lights=false/s);
          t.diagnostic(near[0] + " -> " + far[0]);
        }
        if (example === "rain") {
          await viewport.click();
          for (const key of ["1", "l", "o"]) {
            await page.keyboard.press(key, { delay: 120 });
            await page.waitForTimeout(1700);
            const image = await viewport.screenshot({ path: resolve(dir, "rain-" + key + ".png") });
            assert.ok(image.length > 15000);
          }
        }
        await page.keyboard.press("Shift+Escape");
        await page.waitForSelector('#viewport[data-play-status="editing"]');
        await settle();
        assert.deepEqual(errors, []);
      } finally {
        report("end");
        t.diagnostic(JSON.stringify(await viewport.evaluate(el => el.dataset).catch(() => ({}))));
        t.diagnostic((await page.locator("#logs").textContent({ timeout: 1000 }).catch(() => ""))?.slice(-500));
      }
    } finally {
      await browser?.close();
      server.process.kill();
    }
  });
}
