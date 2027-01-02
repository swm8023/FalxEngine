// After the normal Release editor build: node engine/tools/physics-screenshots.mjs
// Uses the prebuilt CLI and bundled Web editor. No Cargo invocation or private scene.
// FALX_PHYSICS_EDITOR can point to another prebuilt editor directory.
// Optional on Windows: $env:FALX_PHYSICS_GIF="1" adds 06-play.gif in a second, uninterrupted Play.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { access } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { start } from "./test-cli.mjs";
import { demoDir, generateDemo, projectDir } from "./physics-demo.mjs";

// Read the live ECS through the same read-only command as the debug overlay.
// Never move an object or step the simulation from the test.
async function observe(condition) {
  const api = await import("./editor-runtime.js");
  const { memory } = await api.default();
  const canvas = document.querySelector("#viewport");
  const rect = canvas.getBoundingClientRect();
  const aspect = rect.width / rect.height;
  const command = op => {
    const bytes = new TextEncoder().encode(JSON.stringify(op === "physics_debug" ? { op, aspect } : { op }));
    const ptr = api.engine_input(bytes.length);
    new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
    const status = api.editor_map_command();
    const text = new TextDecoder().decode(new Uint8Array(memory.buffer, api.engine_output_ptr(), api.engine_output_len()));
    if (status !== 0) throw Error(op + " failed: " + text);
    return JSON.parse(text);
  };
  const deadline = performance.now() + 20000;
  let last, startX, scatterTick;
  do {
    await new Promise(resolve => requestAnimationFrame(resolve));
    const data = command("physics_debug");
    const ball = data?.rows.find(r => r.kind === "dynamic" && r.value.shape === "sphere");
    if (!ball) continue;
    const tiles = data.rows.filter(r => r.kind === "dynamic" && r.value.shape === "box");
    const pos = row => row.matrix.slice(12, 15);
    const p = pos(ball);
    const { vp, stats, world, total } = data;
    const row = i => vp[i] * p[0] + vp[i+4] * p[1] + vp[i+8] * p[2] + vp[i+12];
    const w = row(3);
    const center = [rect.x + rect.width * (1 + row(0) / w) * 0.5, rect.y + rect.height * (1 - row(1) / w) * 0.5];
    const pixels = ball.value.radius * rect.height * Math.hypot(vp[1], vp[5], vp[9]) / (2 * w);
    // Initially all six boxes share an X coordinate. Require two full tile
    // widths of separation along the lane before counting the pile as scattered.
    const xs = tiles.map(t => pos(t)[0]);
    const moved = tiles.length === 6 && Math.max(...xs) - Math.min(...xs) >= 2 * tiles[0].value.size[0];
    last = { world, total, stats, ball: ball.value, p, center, pixels, moved, tiles: tiles.map(pos) };
    if (!condition) return { ...last, status: command("status") };
    if (world !== 4 || stats.tick === 0) continue;
    if (moved && p[0] > 1.5) scatterTick ??= stats.tick;
    if (condition === "movie") {
      startX ??= p[0];
      // The runtime FixedClock runs at 60 Hz. Leave Play running through the
      // next half second, even if the host drops some display frames.
      if (scatterTick && stats.tick >= scatterTick + 30) return { startX, scatterTick, endTick: stats.tick };
      continue;
    }
    const trigger = data.rows.find(r => r.value.sensor);
    const inside = trigger && pos(trigger).every((v, i) =>
      Math.abs(p[i] - v - trigger.value.offset[i]) <= trigger.value.size[i] / 2);
    // Pause near the sensor centre, then as the two middle tiles hit the deck.
    const match = condition === "gate"
      ? stats.intersections > 0 && inside && p[0] >= pos(trigger)[0] - 0.12
      : scatterTick && stats.tick >= scatterTick + 26;
    if (match) {
      // Pause via the real UI before any screenshot/automation round trip.
      document.querySelector("#vt-pause").click();
      return last;
    }
  } while (performance.now() < deadline);
  throw Error("Missing physics milestone " + condition + " · " + JSON.stringify(last));
}

async function openEditor(page, base, preview) {
  const load = async () => {
    await page.goto(base);
    await page.waitForFunction(() => {
      const loading = document.querySelector("#loading");
      if (loading?.querySelector("button") && !loading.hidden) throw Error(loading.innerText);
      const d = document.querySelector("#viewport")?.dataset;
      return d?.psoWarm === "true" && d.assetsSettled === "true";
    }, undefined, { timeout: 90000 });
  };
  try {
    await load();
  } catch (error) {
    // A staging build may combine fresh Wasm with an old shader bundle.
    // Recompile through the running project's Web endpoint only on that
    // specific startup failure. Never patch dist or the preview on disk.
    if (!preview || !error.message.includes("incompatible FLXSHD02")) throw error;
    console.warn("Preview shader version mismatch. Recompiling Web shaders in memory for this demo.");
    const response = await page.request.post(base + "/api/shaders/compile?target=web&base=1", {
      headers: { Origin: base }, timeout: 90000,
    });
    if (!response.ok()) throw Error("Web shader build failed: " + await response.text());
    const body = await response.body();
    await page.route(base + "/shaders.fshader", route => route.fulfill({ contentType: "application/octet-stream", body }));
    await load();
  }
}

async function exercise(page, models) {
  const viewport = page.locator("#viewport");
  const read = () => page.evaluate(observe);
  const settle = () => page.evaluate(() => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  const shot = async (file, full = false) => {
    await settle();
    const path = join(demoDir, file + ".png");
    if (full) await page.screenshot({ path });
    else if (file.endsWith("-debug")) await viewport.screenshot({ path });
    else {
      // Frame the same unobstructed part of the canvas before and after Play.
      const box = await viewport.boundingBox();
      await page.screenshot({ path, clip: { ...box, y: box.y + 44, height: box.height - 88 } });
    }
    console.log(path);
  };
  const debug = async enabled => {
    await page.click("#vt-display");
    await page.locator("#vt-display-menu").getByRole("checkbox", { name: "物理调试" }).setChecked(enabled);
    await page.keyboard.press("Escape");
    await page.locator(".physics-overlay").waitFor({ state: enabled ? "visible" : "detached" });
  };
  const waitForStatus = state => page.locator(`#viewport[data-play-status="${state}"]`).waitFor({ timeout: 120000 });
  await page.evaluate(async ids => {
    const api = await import("./editor-runtime.js");
    const { memory } = await api.default();
    const deadline = performance.now() + 30000;
    do {
      if (api.editor_streaming_snapshot() !== 0) throw Error("Cannot read editor streaming snapshot");
      const { budget } = JSON.parse(new TextDecoder().decode(
        new Uint8Array(memory.buffer, api.engine_output_ptr(), api.engine_output_len())));
      if (ids.every(id => budget.files.some(f => f.uid === id && f.stage === "GPU"))) return;
      if (performance.now() >= deadline) throw Error("Model upload timeout: " + JSON.stringify(budget.files));
      await new Promise(resolve => setTimeout(resolve, 100));
    } while (true);
  }, models);
  const original = await read();
  assert.equal(original.world, 1);
  assert.equal(original.total, 11);
  assert.equal(original.tiles.length, 6);
  assert.equal(original.status.dirty, false);
  await viewport.focus();
  await page.keyboard.press("g");
  await shot("01-overview");
  await page.click("#tool-Q");
  await page.locator('.tree-row[data-loaded="true"]').filter({ hasText: "Roller" }).click();
  const card = page.locator('[data-component-key="falx.collider"]');
  const fit = card.getByRole("button", { name: "适配模型" });
  await fit.scrollIntoViewIfNeeded();
  await card.locator('[data-field="offset"]').scrollIntoViewIfNeeded();
  await settle();
  assert.equal(await card.locator('[data-field="size"]').count(), 0);
  const { mouse } = page;
  const drag = async (radius, dx, dy) => {
    const { center, pixels } = await read();
    const x = center[0] + (radius ? pixels : 0), y = center[1];
    await mouse.move(x, y);
    await mouse.down();
    await mouse.move(x + dx, y + dy, { steps: 6 });
    await settle();
  };
  // Escape restores a preview. A long radius drag is still one undo command.
  await drag(true, 24, 0);
  assert.ok((await read()).ball.radius > original.ball.radius);
  await page.keyboard.press("Escape");
  await mouse.up();
  assert.deepEqual((await read()).ball, original.ball);
  assert.equal((await read()).status.undo, false);
  await drag(true, 24, 0);
  await mouse.up();
  const resized = await read();
  assert.ok(resized.ball.radius > original.ball.radius);
  await page.click("#undo");
  assert.deepEqual((await read()).ball, original.ball);
  assert.equal((await read()).status.undo, false);
  await page.click("#redo");
  await drag(false, 13, -20);
  await mouse.up();
  const shifted = await read();
  assert.notDeepEqual(shifted.ball.offset, original.ball.offset);
  assert.deepEqual(shifted.p, original.p);
  await fit.click();
  assert.deepEqual((await read()).ball, original.ball);
  await page.click("#undo");
  assert.deepEqual((await read()).ball, shifted.ball, "fit center + radius must undo together");
  await page.click("#undo");
  assert.deepEqual((await read()).ball, resized.ball);
  await page.click("#undo");
  assert.equal((await read()).status.dirty, false);
  await debug(true);
  await page.locator('.physics-overlay[data-world="1"][data-shapes="11"]').waitFor();
  await shot("02-editor", true);

  await page.click("#vt-play");
  await waitForStatus("playing");
  const gate = await page.evaluate(observe, "gate");
  await waitForStatus("paused");
  assert.ok(gate.stats.intersections >= 1 && gate.p[1] < original.p[1] - 1);
  assert.equal(gate.stats.sensors, 1);
  assert.equal(gate.stats.dynamic, 7);
  assert.equal(gate.stats.skipped, 0);
  await page.locator('.physics-overlay[data-world="4"][data-shapes="11"]').waitFor();
  await shot("03-trigger", true);
  await page.click("#vt-pause");
  await waitForStatus("playing");
  const impact = await page.evaluate(observe, "impact");
  await waitForStatus("paused");
  assert.ok(impact.moved && impact.stats.tick > gate.stats.tick);
  await shot("04-impact-debug");
  await debug(false);
  await shot("05-impact");
  await page.click("#vt-stop");
  await waitForStatus("editing");
  const restored = await read();
  assert.deepEqual(restored.ball, original.ball);
  assert.deepEqual(restored.p, original.p);
  assert.equal(restored.status.dirty, false);
  console.log(JSON.stringify({ gate: gate.stats, impact: impact.stats, roller: impact.p, tiles: impact.tiles }));
}

// Keep compressed frames in memory. No scratch frame files or per-frame disk
// writes can delay the compositor or survive a failed recording.
export function encodeGif(clip, frames, path) {
  const script = fileURLToPath(new URL("physics-gif.ps1", import.meta.url));
  return new Promise((resolve, reject) => {
    const proc = spawn("pwsh", ["-NoProfile", "-NonInteractive", "-STA", "-File", script, "-OutputPath", path],
      { windowsHide: true, stdio: ["pipe", "inherit", "inherit"], timeout: 90000 });
    proc.on("error", reject);
    proc.stdin.on("error", reject);
    proc.on("close", code => code === 0 ? resolve() : reject(Error("GIF encoder exited with " + code)));
    proc.stdin.end(JSON.stringify({ clip, frames }));
  });
}

// The five stills use pauses and diagnostics. Record a fresh run without
// either, sampling the actual browser surface and reading only ECS milestones.
async function recordPlay(page) {
  const cdp = await page.context().newCDPSession(page);
  const frames = [];
  let origin, previous = -5, clip, timing;
  cdp.on("Page.screencastFrame", ({ sessionId, metadata, data }) => {
    // Acknowledge even frames we drop. Delayed ACKs throttle Chrome.
    void cdp.send("Page.screencastFrameAck", { sessionId }).catch(() => {});
    const stamp = metadata.timestamp ? metadata.timestamp * 100 : Date.now() / 10;
    origin ??= stamp;
    const time = Math.round(stamp - origin); // GIF delays are in centiseconds.
    if (frames.length >= 120 || time - previous < 5) return;
    if (frames.length) frames.at(-1).delay = time - previous;
    frames.push({ data, delay: 5 });
    previous = time;
  });
  try {
    await page.click("#vt-play");
    const playing = await page.waitForFunction(() => {
      const canvas = document.querySelector("#viewport");
      if (canvas?.dataset.playStatus !== "playing") return false;
      // Trim the HUD using its actual bounds. The compositor may downsample
      // the page, so send the crop as fractions of the original viewport.
      const rect = canvas.getBoundingClientRect();
      const hud = name => canvas.parentElement.querySelector(name)?.getBoundingClientRect();
      const top = hud(".vp-hud-tr")?.bottom || rect.top;
      const bottom = hud(".vp-hud-br")?.top || rect.bottom;
      return { left: rect.left / innerWidth, right: rect.right / innerWidth,
        top: (top + 3) / innerHeight, bottom: (bottom - 3) / innerHeight };
    }, undefined, { timeout: 120000 });
    await cdp.send("Page.startScreencast", { format: "png", maxWidth: 1280, maxHeight: 790 });
    clip = await playing.jsonValue();
    timing = await page.evaluate(observe, "movie");
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
  } finally {
    await cdp.send("Page.stopScreencast").catch(() => {});
    await cdp.detach().catch(() => {});
    if (await page.locator("#viewport").getAttribute("data-play-status") === "playing") {
      await page.click("#vt-stop");
      await page.locator('#viewport[data-play-status="editing"]').waitFor();
    }
  }
  assert.ok(timing.startX < -3.7 && frames.length >= 12 && frames.length < 120 && previous > 120,
    "Insufficient uninterrupted Play footage");
  const path = join(demoDir, "06-play.gif");
  await encodeGif(clip, frames, path);
  console.log(path, { ...timing, frames: frames.length, seconds: (previous + 5) / 100 });
}

export async function captureDemo() {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const cli = resolve(process.env.FALX_CLI || join(root, "target/release", process.platform === "win32" ? "falx-cli.exe" : "falx-cli"));
  const bundled = join(root, "dist/editor");
  const directory = resolve(process.env.FALX_PHYSICS_EDITOR || bundled);
  await access(cli);
  await access(join(directory, "editor-runtime.js"));
  const models = await generateDemo();
  const server = await start(cli, ["serve", "--directory", directory, "--project", projectDir, "--host", "127.0.0.1", "--port", "0"]);
  let browser, page;
  const errors = [];
  try {
    browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
    page = await browser.newPage({ viewport: { width: 1800, height: 1110 }, deviceScaleFactor: 1 });
    page.on("pageerror", e => errors.push(e.message));
    page.on("console", msg => { if (msg.type() === "error") console.warn(msg.text().slice(0, 1000)); });
    await openEditor(page, server.base, directory !== bundled);
    await exercise(page, models);
    assert.deepEqual(errors, []);
    if (process.env.FALX_PHYSICS_GIF === "1") {
      try {
        if (process.platform !== "win32") throw Error("GIF recording requires Windows with pwsh");
        await recordPlay(page);
        assert.deepEqual(errors, []);
      } catch (error) {
        console.warn("Five PNGs saved. Optional Play GIF failed:", error);
      }
    }
  } catch (error) {
    console.error(errors.join("\n"), server.errors().slice(-3000));
    if (page && !page.isClosed()) {
      console.error(await page.evaluate(() => [document.querySelector("#viewport")?.dataset,
        document.body.innerText.slice(-1200)]).catch(() => ""));
    }
    throw error;
  } finally {
    await browser?.close();
    server.process.kill();
  }
}

if (import.meta.main) await captureDemo();
