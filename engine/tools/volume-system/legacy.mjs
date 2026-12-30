import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { cli, command, editor, waitFor } from "./host.mjs";
import { ids, mainFile, near, profiles } from "./project.mjs";

// Some private snapshots predate MeshRendererSpec.lightmap/reflection_plane.
// Preserve the payloads verbatim in the disposable fixture. Refuse unknown
// versions or ambiguous records instead of dropping the baked lighting.
async function legacyRenderer(t, project) {
  const path = mainFile(project);
  const text = await readFile(path, "utf8");
  if (!/^"falx\.(lightmap|planar_reflection)"/m.test(text)) return;
  let maps = 0, planes = 0;
  const normalized = text.split("[[entities]]").map(entity => {
    const fields = [];
    const rest = entity.replace(/^"falx\.lightmap" = \{ version = 1, (.+) \}\r?\n/gm, (_, payload) => {
      fields.push("lightmap = { " + payload + " }");
      maps++;
      return "";
    }).replace(/^"falx\.planar_reflection" = \{ version = 1, plane = (\[.+\]) \}\r?\n/gm, (_, plane) => {
      fields.push("reflection_plane = " + plane);
      planes++;
      return "";
    });
    if (!fields.length) return rest;
    assert.match(rest, /^"falx\.mesh_renderer" = \{ /m);
    assert.doesNotMatch(rest, / (lightmap|reflection_plane) = /);
    return rest.replace('"falx.mesh_renderer" = { ', '"falx.mesh_renderer" = { ' + fields.join(", ") + ", ");
  }).join("[[entities]]");
  assert.doesNotMatch(normalized, /^"falx\.(lightmap|planar_reflection)"/m);
  await writeFile(path, normalized);
  t.diagnostic("legacy fixture adapted to MeshRendererSpec · lightmaps=" + maps + " reflection planes=" + planes);
}

async function legacyTransforms(t, project) {
  for (const script of ["director.rs", "practical.rs"]) {
    const path = join(project, "gameplay", script);
    const src = await readFile(path, "utf8");
    if (!src.includes(", Pose},")) continue;
    const adapted = src.replace(", Pose},", ", LocalTransform},").replaceAll("::<Pose>", "::<LocalTransform>")
      .replace(/\btr\.(rotation|translation)\b/g, "tr.0.$1");
    await writeFile(path, adapted);
    t.diagnostic(script + " · legacy Pose access adapted to LocalTransform.0 on copy");
  }
}

async function frame(page, pose) {
  await page.evaluate(async pose => {
    window.t13.previewCamera(pose, true);
    for (let i = 0; i < 24; i++) await new Promise(requestAnimationFrame);
  }, pose);
  await page.waitForFunction(() => {
    const d = document.querySelector("#viewport").dataset;
    return d.assetsSettled === "true" && d.psoWarm === "true";
  }, null, { timeout: 90000 });
  const png = await page.locator("#viewport").screenshot({ timeout: 30000 });
  // Compare a downsampled grid to tolerate subpixel jitter, not a file hash.
  return page.evaluate(async source => {
    const img = new Image();
    img.src = "data:image/png;base64," + source;
    await img.decode();
    const ctx = new OffscreenCanvas(80, 48).getContext("2d");
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, 80, 48);
    return [...ctx.getImageData(0, 0, 80, 48).data].filter((_, i) => i % 4 !== 3);
  }, png.toString("base64"));
}

async function view(page, play = false) {
  return page.evaluate(play => {
    const api = window.t13.volume;
    const w = api.worlds().find(w => w.play === play && w.active);
    if (!w || !api.state(w).ready) return;
    const { fields, point } = api.trace({ world: w.world, group: "post_process",
      target: { kind: "view", view: w.views[0].view } });
    return { point, values: Object.fromEntries(Object.entries(fields).map(([k,v]) => [k, v.final])) };
  }, play);
}

async function director(page, t, homeEye) {
  await page.locator("[data-dock=volume]").click();
  await page.getByRole("button", { name: "未保存 Play" }).click();
  await page.waitForFunction(() => window.t13.volume.worlds().some(w => w.active && w.play) ||
    document.body.innerText.includes("启动 Play Mode 失败"), null, { timeout: 180000 });
  if (await page.getByText(/启动 Play Mode 失败/).count()) throw Error("director failed to start");
  async function shot(key, eye, close) {
    if (key) await page.evaluate(key => window.t13.pushInput({ type: "key_down", key }), key);
    try {
      return await waitFor("after-the-rain " + (key || "opening"), async () => {
        const state = await view(page, true);
        if (state?.values.dof.bool !== close) return;
        if (eye.every((v, i) => Math.abs(state.point.position?.[i] - v) < 1e-5)) return state.values;
      });
    } finally {
      if (key) await page.evaluate(key => window.t13.pushInput({ type: "key_up", key }), key);
    }
  }
  // Home is already the opening pose. Queuing Home here can consume the same
  // input frame as Digit3 because fixed() gives Home precedence.
  const home = await shot(null, homeEye, false);
  const close = await shot("Digit3", [.72, 1.313, -.805], true);
  const back = await shot("Home", homeEye, false);
  near(home.focus_distance.float, 4);
  near(close.focus_distance.float, 2.16020656);
  near(close.aperture.float, 2.8);
  for (const key of ["focus_distance", "aperture", "focal_length", "max_blur"]) {
    near(back[key].float, home[key].float, key);
  }
  near(back.fog_density.float, .0058);
  t.diagnostic("director opening → Digit3 → Home " + [home, close, back].map(s => s.focus_distance.float).join(" → "));
  await page.getByRole("button", { name: "停止 Play" }).click();
  await waitFor("return from director", () => view(page));
}

export async function legacy(t, paths, name) {
  await legacyRenderer(t, paths.project);
  if (name === "after-the-rain") await legacyTransforms(t, paths.project);
  const poses = {
    "small-scene": { studio: {eye: [4.2,3.3,6.4], look_at: [0,1.1,0], fov_y: .72, near: .1, far: 150} },
    "after-the-rain": { home: {eye: [-.88,1.28,4.62], look_at: [2.34,.7,-10.4], fov_y: .818, near: .035, far: 240} },
  };
  if (name === "college-office") {
    const { room, avenue } = JSON.parse(await readFile(join(paths.project, "cameras.json"), "utf8"));
    poses[name] = { room, avenue };
  }
  await editor(paths, false, async page => {
    const output = {};
    for (const [key, pose] of Object.entries(poses[name])) {
      const before = await frame(page, pose);
      const baseline = await view(page);
      assert.equal(Object.keys(baseline.values).length, 72);
      assert.ok(new Set(before).size > 20, "empty viewport");
      const path = await page.evaluate(() => [...document.querySelectorAll("[data-id][data-loaded=true]")]
        .map(e => e.dataset.id).filter(s => /^\d+$/.test(s)).map(Number).slice(0,1));
      assert.equal(path.length, 1);
      await page.evaluate(path => window.t13.volume.scene({ path, components: {
        "falx.volume": { enabled: false },
      }}), path);
      const after = await frame(page, pose);
      const current = await view(page);
      assert.deepEqual(current.values, baseline.values);
      const error = after.reduce((n, v, i) => n + Math.abs(v - before[i]), 0) / before.length;
      t.diagnostic(key + " 72 fields unchanged · RGB MAE " + error.toFixed(4) + "/255 · fog " +
        current.values.fog_density.float + " · eye " + pose.eye);
      assert.ok(error < 4, "same shot changed at " + key);
      output[key] = before;
      await page.evaluate(() => window.t13.volume.undo());
    }
    if (name === "college-office") assert.notDeepEqual(output.room, output.avenue);
    if (name === "after-the-rain") await director(page, t, poses[name].home.eye);
  });
}

export async function streaming(t, paths) {
  const project = paths.project;
  await profiles(project);
  const file = join(project, "assets/scenes/world.scene.toml");
  const src = await readFile(file, "utf8");
  const root = src.match(/^uid = "(.*)"/m)[1];
  const same = src.replace("c3000001-0000-4000-8000-000000000003", "c3000001-0000-4000-8000-000000000002");
  assert.notEqual(same, src);
  await writeFile(file, same.replace('"falx.name" = { value = "Environment" }', [
    '"falx.volume" = {}',
    '"falx.volume_profile_binding" = { default_profile = "' + ids.sun + '", weather = { rain = "' + ids.rain + '" } }',
    '"falx.environment_settings" = { paused = true, hour = 12.0, weights = { sun = 3.0, rain = 1.0 } }',
    '"falx.name" = { value = "Environment" }',
  ].join("\n")));
  t.diagnostic(command(cli, ["cook", "--directory", project, "--platform", "web"]).trim());
  await editor(paths, false, async page => {
    for (const level of [18, 19, 18]) {
      const x = level === 18 ? 180 : -180;
      await page.evaluate(({x, root, level}) => {
        window.t13.previewCamera({ eye: [x, 35, 10], look_at: [x, 10, -40], near: .1, far: 2000, fov_y: .78 }, true);
        return window.t13.volume.scene({ path: [4], components: {
          "falx.volume_listener": { mode: "anchor", anchor: { kind: "instance_path", root, path: [level, 1] } },
        } });
      }, { x, root, level });
      const result = await waitFor("mounted outpost " + level, async () => {
        const sample = await page.evaluate(() => window.t13.volume.trace({ world: 1, group: "post_process",
          field: "fog_density", target: { kind: "entity", path: [4] } }));
        return sample.point.path?.[0] === level && sample;
      });
      assert.deepEqual(result.point.path, [level, 1]);
      assert.deepEqual(result.point.position, [x, 10, -40]);
      near(result.fields.fog_density.final.float, .006);
      t.diagnostic("placement " + level + "/1 @ " + result.point.position + " fog " + result.fields.fog_density.final.float);
    }
  });
}
