// Run with node --test engine/tools/projection.test.mjs after cargo run --release -- build.
import test from "node:test";
import assert from "node:assert/strict";
import { cp, mkdir, mkdtemp, rm } from "node:fs/promises";
import { basename, join } from "node:path";
import { once } from "node:events";
import { chromium } from "playwright";
import { startTestEditor } from "./test-cli.mjs";

test(
  "standard views share projection with picking and keep the editable scene intact",
  { timeout: 90000 },
  async t => {
    const root = "build/verification";
    await mkdir(root, { recursive: true });
    const project = await mkdtemp(join(root, "projection-"));
    t.after(() => rm(project, { recursive: true, force: true, maxRetries: 5 }));
    await cp("examples/small-scene", project, { recursive: true, filter: path => basename(path) !== ".falx" });
    const server = await startTestEditor(project, false);
    let browser;
    try {
      browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge" });
      const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
      const errors = [];
      page.on("pageerror", (error) => errors.push(error.message));
      await page.goto(server.base);
      await page.waitForFunction(() => document.querySelector("#viewport")?.dataset.psoWarm === "true");

      // The animated sculpture advances its child transforms independently.
      // Compare the hierarchy, edit history and the actual edited transform.
      const read = () =>
        page.evaluate(async columnId => {
          const api = await import("./editor-runtime.js");
          const { memory } = await api.default();
          const bytes = () =>
            new Uint8Array(memory.buffer, api.engine_output_ptr(), api.engine_output_len()).slice();
          api.engine_camera();
          const pose = [...new Float32Array(bytes().buffer)];
          const command = (op, data = {}) => {
            const body = new TextEncoder().encode(JSON.stringify({ op, ...data }));
            const ptr = api.engine_input(body.length);
            new Uint8Array(memory.buffer, ptr, body.length).set(body);
            if (api.editor_map_command() !== 0) throw Error("Map command failed: " + op);
            return JSON.parse(new TextDecoder().decode(bytes()));
          };
          const { dirty, undo, redo } = command("status");
          const { cursor, rows } = command("hierarchy", { subscribe: true, since: null });
          // Runtime entity handles can change when undo returns a detached row to its Cell.
          const scene = rows.filter(row => row.path?.length === 1).map(({ path, entity, name, source_parent, order }) => ({
            id: path[0], name, parent: source_parent, order,
            transform: path[0] === columnId ? command("selected", { cursor, entity }).transform : undefined,
          })).sort((a, b) => a.id - b.id);
          const canvas = document.querySelector("#viewport");
          const aspect = canvas.clientWidth / canvas.clientHeight;
          return {
            pose,
            height: api.editor_ortho_height(),
            axis: api.editor_projection_axis(),
            vp: [...api.editor_geometry(0, aspect)].slice(0, 16),
            picked: api.editor_pick(0, 0, aspect),
            document: { scene, dirty, undo, redo },
          };
        }, columnId);
      const choose = async (axis) => {
        await page.click("#vt-projection");
        await page.locator("#vt-projection-menu button").nth(axis).click();
        const view = await read();
        assert.equal(view.axis, axis);
        return view;
      };

      // A known edit provides a nonempty history and a pivot away from the
      // initial camera target, so the focus and undo assertions are meaningful.
      // The center pedestal has an animated sculpture above it. Use the
      // unobstructed column so a top-down pick always hits the edited mesh.
      const column = page.locator('.tree-row[data-loaded="true"]').filter({ hasText: "West Stone Column" });
      const columnId = Number(await column.getAttribute("data-id"));
      const initial = await read();
      const original = initial.document.scene.find(entity => entity.id === columnId);
      await column.click();
      await page.fill("#px", "-2");
      await page.press("#px", "Tab");
      const edited = await read();
      assert.ok(edited.document.undo);
      assert.equal(edited.document.scene.find(entity => entity.id === columnId).transform.translation[0], -2);
      assert.equal(edited.height, 0);

      // Signed world axis numbers for screen right, up and camera back.
      const axes = [
        [1, -3, 2],
        [1, 3, -2],
        [1, 2, 3],
        [-1, 2, -3],
        [3, 2, -1],
        [-3, 2, 1],
      ];
      for (const [i, [right, up, back]] of axes.entries()) {
        const { vp, pose, height, document } = await choose(i + 1);
        assert.deepEqual(document, edited.document);
        assert.ok(height > 0 && vp.every(Number.isFinite));
        assert.ok(vp[3] === 0 && vp[7] === 0 && vp[11] === 0 && vp[15] === 1);
        assert.equal(Math.sign(vp[(Math.abs(right) - 1) * 4]), Math.sign(right));
        assert.equal(Math.sign(vp[(Math.abs(up) - 1) * 4 + 1]), Math.sign(up));
        const direction = pose.slice(0, 3).map((v, j) => Math.sign(v - pose[j + 3]) || 0);
        assert.deepEqual(
          direction,
          [1, 2, 3].map((n) => (n === Math.abs(back) ? Math.sign(back) : 0))
        );
      }

      const top = await choose(1);
      await page.locator("#viewport").hover();
      await page.mouse.wheel(0, -120);
      await page.waitForFunction(
        async (height) => (await import("./editor-runtime.js")).editor_ortho_height() < height,
        top.height,
        { timeout: 4000 }
      );
      const zoomed = await read();
      assert.deepEqual(zoomed.pose, top.pose, "orthographic zoom must not move the eye");
      assert.ok(zoomed.height > 0 && zoomed.height < top.height);
      await column.click();
      await page.keyboard.press("f");
      const focused = await read();
      assert.deepEqual(focused.pose.slice(3, 6), [-2, ...original.transform.translation.slice(1)].map(Math.fround));
      assert.ok(focused.height > 0 && focused.height < zoomed.height);
      assert.equal(focused.picked, columnId, "a parallel ray through the focused pivot hits the column");
      assert.deepEqual(focused.document, edited.document);

      const restored = await choose(0);
      assert.deepEqual(restored, edited, "restore the exact perspective pose and document");
      await page.click("#undo");
      const undone = await read();
      assert.deepEqual(undone.document.scene, initial.document.scene);
      assert.equal(undone.document.undo, initial.document.undo);
      assert.ok(undone.document.redo, "one undo reverts the transform, no view entries");
      assert.deepEqual(errors, []);
    } finally {
      await browser?.close();
      if (server.process.exitCode === null) {
        const exited = once(server.process, "exit");
        server.process.kill();
        await exited;
      }
    }
  }
);
