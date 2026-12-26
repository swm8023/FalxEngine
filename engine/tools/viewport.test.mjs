// Run after cargo run --release -- build. These interact with the real canvas and read the Wasm document.
import test from "node:test";
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { startTestEditor } from "./test-cli.mjs";

test(
  "scene picking, guides, snapped gizmo previews, cancellation and single-step history",
  { timeout: 90000 },
  async () => {
    const server = await startTestEditor();
    let browser;
    try {
      browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge" });
      const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      const errors = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await page.goto(server.base);
      await page.waitForFunction(() => document.querySelector("#viewport")?.dataset.psoWarm === "true");
      const { mouse, keyboard } = page;
      const box = await page.locator("#viewport").boundingBox();
      const x = box.x + box.width / 2,
        y = box.y + box.height / 2;
      const pedestal = page.locator(".tree-row").filter({ hasText: "Stone Pedestal" });
      const cubeId = Number(await pedestal.getAttribute("data-id"));
      const read = () =>
        page.evaluate(async id => {
          const api = await import("./editor-runtime.js");
          const { memory } = await api.default();
          api.editor_state();
          const { scene, pendingWrites, undo } = JSON.parse(
            new TextDecoder().decode(
              new Uint8Array(memory.buffer, api.engine_output_ptr(), api.engine_output_len())
            )
          );
          const vp = document.querySelector("#viewport");
          return {
            cube: scene.entities.find((e) => e.id === id),
            pendingWrites,
            undo,
            world: [...api.editor_geometry(id, vp.clientWidth / vp.clientHeight)].slice(16, 32),
          };
        }, cubeId);
      const initial = await read();
      const wait = () =>
        page.evaluate(
          () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))
        );
      const move = async (a, b, dx, dy) => {
        await mouse.move(x + a, y + b);
        await mouse.down();
        await mouse.move(x + a + dx, y + b + dy, { steps: 6 });
        await wait();
      };
      const restore = async () => {
        await keyboard.press("Control+z");
        await wait();
        assert.deepEqual(await read(), initial);
      };
      await mouse.click(x, y);
      await wait();
      assert.equal(await page.locator(".tree-row.selected").getAttribute("data-id"), String(cubeId));
      const overlay = page.locator(".scene-overlay");
      const visible = () =>
        overlay.evaluate((c) =>
          c
            .getContext("2d")
            .getImageData(0, 0, c.width, c.height)
            .data.some((v) => v !== 0)
        );
      // Sample the red X axis separately on the selected cube and the corner triad.
      const guides = async () => {
        await wait();
        return overlay.evaluate((c) => {
          const ctx = c.getContext("2d");
          const hasRed = (x, y, size) => {
            const pixels = ctx.getImageData(x, y, size, size).data;
            for (let i = 0; i < pixels.length; i += 4)
              if (pixels[i] > 220 && pixels[i + 1] < 165 && pixels[i + 2] < 165 && pixels[i + 3] > 160) return true;
            return false;
          };
          return {
            gizmo: hasRed(c.width / 2 - 100, c.height / 2 - 100, 200),
            axes: hasRed(c.width - 100, 0, 100),
          };
        });
      };
      await keyboard.press("w");
      const shown = { gizmo: true, axes: true };
      assert.deepEqual(await guides(), shown);
      await mouse.down({ button: "right" });
      assert.deepEqual(await guides(), shown, "holding RMB keeps the tool and orientation axes visible");
      await keyboard.press("g");
      assert.deepEqual(await guides(), { gizmo: false, axes: false });
      assert.equal(await visible(), false, "holding RMB with hidden guides draws no center dot");
      await mouse.up({ button: "right" });
      await page.click("#vt-fly");
      await page.waitForFunction(() => document.pointerLockElement?.id === "viewport");
      assert.deepEqual(await guides(), { gizmo: false, axes: false }, "locked flight honors hidden guides");
      assert.equal(await visible(), false, "locked flight with hidden guides draws no center dot");
      await keyboard.press("g");
      assert.deepEqual(await guides(), shown, "G restores the tool and axes during locked flight");
      await keyboard.press("Escape");
      await page.waitForFunction(() => !document.pointerLockElement);
      assert.deepEqual(await read(), initial);
      await page.click("#vt-projection");
      await page.locator("#vt-projection-menu button").nth(1).click();
      await page.click("#vt-snap");
      await page.locator('#vt-snap-menu input[type="checkbox"]').check();
      await keyboard.press("Escape");
      await keyboard.press("w");
      await wait();
      assert.equal(await page.locator("#tool-W").getAttribute("aria-pressed"), "true");
      await move(42, 0, 57, 0);
      const pending = await read();
      assert.deepEqual(pending.cube, initial.cube);
      assert.notDeepEqual(pending.world, initial.world);
      await keyboard.press("Escape");
      await mouse.up();
      await wait();
      assert.deepEqual(await read(), initial);
      await move(42, 0, 57, 0);
      await mouse.up();
      await wait();
      const moved = await read();
      const dx = moved.cube.position[0] - initial.cube.position[0];
      assert.ok(dx > 0 && Math.abs(dx * 10 - Math.round(dx * 10)) < 0.001);
      assert.deepEqual(moved.cube.position.slice(1), initial.cube.position.slice(1));
      await restore();

      await keyboard.press("e");
      await wait();
      const r = (76 * 0.83) / Math.SQRT2;
      await move(r, r, -28, 28);
      await mouse.up();
      await wait();
      const rotation = (await read()).cube.rotation[1];
      assert.ok(Math.abs(rotation) > 0.01);
      assert.ok(Math.abs(rotation / (Math.PI / 12) - Math.round(rotation / (Math.PI / 12))) < 0.001);
      await restore();

      await keyboard.press("r");
      await wait();
      await move(0, 0, 32, -13);
      await mouse.up();
      await wait();
      const scaled = (await read()).cube.scale;
      assert.deepEqual(scaled, [1.5, 1.5, 1.5]);
      await restore();
      await keyboard.press("q");
      await keyboard.press("g");
      await wait();
      assert.equal(await overlay.evaluate((c) => getComputedStyle(c).pointerEvents), "none");
      assert.equal(await visible(), false);
      await keyboard.press("g");
      await wait();
      assert.equal(await visible(), true);
      for (const width of [1280, 1050, 1440]) {
        await page.setViewportSize({ width, height: 850 });
        await wait();
        assert.ok(await page.locator(".vt-bar").evaluate((el) => el.scrollWidth <= el.clientWidth));
      }
      assert.deepEqual(errors, []);
    } finally {
      await browser?.close();
      server.process.kill();
    }
  }
);
