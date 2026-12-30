import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { buildDesktop, editor, waitFor } from "./host.mjs";
import { ids, initial, mainFile, near, samples, scene } from "./project.mjs";

const button = (page, name) => page.getByRole("button", { name, exact: true });
const row = (page, id) => page.locator('[draggable=true][data-id="' + id + '"]');
const state = page => page.evaluate(() => window.t13.volume.state());
const trace = (page, target, group = "post_process", field = "fog_density", world = 1) =>
  page.evaluate(q => window.t13.volume.trace(q), { world, target, group, field });
const entity = id => ({ kind: "entity", path: [id] });

async function author(page) {
  const panel = page.locator("#volume-panel");
  const file = panel.getByLabel("打开 Volume 资产");
  async function create(kind, name) {
    await button(panel, "新建 " + kind).click();
    await panel.getByLabel("Volume 资产名").fill(name);
    await button(panel, "创建草稿").click();
    await panel.getByLabel("Volume 资产名").waitFor({ state: "hidden" });
    return file.inputValue();
  }
  const type = await create("Profile Definition", "WeatherMeter");
  await button(panel, "＋ 添加字段").click();
  await panel.getByLabel("field_1 稳定键").fill("amount");
  await panel.getByLabel("amount 默认值").fill("1");
  await button(panel, "＋ 添加字段").click();
  await panel.getByLabel("field_2 稳定键").fill("enabled");
  await panel.getByLabel("enabled 类型").selectOption("bool");
  const profile = await create("Volume Profile", "Meter");
  await panel.getByLabel("参数类型").selectOption(type);
  await panel.getByLabel("新组标识").fill("Meter");
  await button(panel, "＋ 添加参数组").click();
  await panel.getByLabel("覆盖 Meter.enabled").check();
  await panel.getByLabel("覆盖 Meter.amount").check();
  await panel.locator('[data-field=amount] input[type=number]').fill("0");
  await button(panel, "应用修改").click();
  await panel.getByText(/已应用，可撤销/).waitFor();
  await page.evaluate(uid => window.t13.volume.scene({ path: [1], components: {
    "falx.volume": {}, "falx.volume_profile_binding": { default_profile: uid },
  } }), profile);
  const amount = async () => (await trace(page, { kind: "world" }, "Meter", "amount")).fields.amount;
  await waitFor("explicit zero", async () => (await amount()).contributed);
  near((await amount()).final.float, 0);
  await panel.getByLabel("覆盖 Meter.amount").uncheck();
  // Reorder and rename *after* the references exist. The saved profile
  // should keep both the disabled zero and the explicit default false.
  await file.selectOption(type);
  await panel.locator('[aria-label="定义字段"] button').filter({ hasText: "enabled" }).click();
  await button(panel, "上移").click();
  await panel.getByLabel("enabled 显示名").fill("Rain");
  await button(panel, "应用修改").click();
  await panel.getByText(/已应用，可撤销/).waitFor();
  await waitFor("disabled zero", async () => !(await amount()).contributed && (await amount()).final.float === 1);
  await verifyMeter(page, { type, profile });
  return { type, profile };
}

async function verifyMeter(page, { type, profile }) {
  const read = uid => page.evaluate(uid => window.t13.volume.request({ op: "read", uid }), uid);
  const def = (await read(type)).source.definition;
  assert.deepEqual(def.fields.map(f => f.key), ["enabled", "amount"]);
  assert.equal(def.fields[0].display_name, "Rain");
  const group = (await read(profile)).source.profile.groups[0];
  assert.equal(group.type_key.dynamic, type);
  const stored = Object.fromEntries(group.fields.map(f => [f.key, [f.enabled, f.source.constant]]));
  assert.deepEqual(stored, { enabled: [true, { bool: false }], amount: [false, { float: 0 }] });
  const amount = (await trace(page, { kind: "world" }, "Meter", "amount")).fields.amount;
  assert.deepEqual([amount.final, amount.contributed], [{ float: 1 }, false]);
  const enabled = (await trace(page, { kind: "world" }, "Meter", "enabled")).fields.enabled;
  assert.deepEqual([enabled.final, enabled.contributed], [{ bool: false }, true]);
  const affected = await page.evaluate(dynamic => window.t13.volume.request({
    op: "impact", key: { dynamic }, field: "amount",
  }), type);
  assert.ok(affected.some(item => item.asset === profile && item.field === "amount"));
}

async function drag(page, id, name) {
  // WebView2 has no CDP Input.dispatchDragEvent. Run the actual hierarchy
  // dragstart and drop handlers with one DataTransfer in both hosts.
  const slot = page.locator('[data-volume-slot="' + name + '"]');
  await slot.scrollIntoViewIfNeeded();
  const transfer = await page.evaluateHandle(() => new DataTransfer());
  try {
    await row(page, id).dispatchEvent("dragstart", { dataTransfer: transfer });
    assert.ok(await transfer.evaluate(dt => dt.types.includes("application/x-falx-volume-entity")));
    await slot.dispatchEvent("dragover", { dataTransfer: transfer });
    await slot.dispatchEvent("drop", { dataTransfer: transfer });
    await row(page, id).dispatchEvent("dragend", { dataTransfer: transfer });
  } finally { await transfer.dispose(); }
}

async function bind(page) {
  async function lamp(index) {
    const declaration = page.locator('[data-volume-declaration="' + index + '"]');
    await declaration.getByLabel("目标组件").selectOption("falx.light");
    await button(declaration, "接受自动匹配 intensity").click();
    await declaration.getByLabel("intensity 参数字段").selectOption("intensity_scale");
    assert.equal(await declaration.getByLabel("intensity 操作").inputValue(), "multiply");
    assert.ok(await declaration.locator('[aria-label="color 参数字段"] option[value=intensity]').isDisabled());
  }
  async function apply() {
    const apply = button(page, "应用绑定");
    await apply.click();
    await apply.waitFor({ state: "hidden" });
  }
  await row(page, 3).click();
  await button(page, "添加自身绑定").click();
  await lamp(0);
  await apply();
  await row(page, 13).click();
  await drag(page, 4, "添加绑定目标");
  await lamp(0);
  await drag(page, 2, "添加绑定目标");
  const sun = page.locator('[data-volume-declaration="1"]');
  await sun.getByLabel("目标组件").selectOption("falx.light");
  await button(sun, "接受自动匹配 color").click();
  await sun.getByLabel("目标组件").selectOption("falx.transform");
  await button(sun, "接受自动匹配 rotation").click();
  await apply();
}

async function verifyLights(page, t) {
  const bound = async id => (await trace(page, entity(id), "Light", "intensity")).bindings;
  for (const [id, base, owner] of [[3, 100, 3], [4, 200, 13]]) {
    const b = (await bound(id)).find(b => b.field === "intensity");
    assert.deepEqual(b.owners.map(o => o.path), [[owner]]);
    assert.deepEqual([b.base.intensity, b.operation, b.source], [base, "multiply", "intensity_scale"]);
    assert.ok(Math.abs(b.final.intensity - base * .6) < 2e-5);
    t.diagnostic("lamp #" + id + " @ " + b.point.position + " " + base + " → " + b.final.intensity);
  }
  const sun = await bound(2);
  assert.deepEqual(sun.find(b => b.field === "color").final.color, [1, .5, .25]);
  const turn = sun.find(b => b.field === "rotation");
  assert.equal(turn.point.position, null);
  near(turn.final.rotation[1], Math.PI / 2, "sun rotation");
  t.diagnostic("sun XYZ " + turn.final.rotation);
}

async function configure(page) {
  await row(page, 13).click();
  await button(page, "TOD 时间轴").click();
  await page.evaluate(input => window.t13.volume.preview(input), initial);
  await waitFor("weather", async () => (await state(page)).weights?.sun === .75);
  await page.getByText("场景初始设置 · 仅显式写入").click();
  await page.getByLabel("初始默认天气").fill("sun");
  await page.getByLabel("启动时暂停").check();
  await button(page, "将预览写入场景初值").click();
  await page.getByText(/已更新实体 13/).waitFor();
}

const point = page => page.evaluate(() => window.t13.volume.geometry([[5]])[0].point);
async function anchor(page) {
  await row(page, 5).click();
  await drag(page, 16, "Anchor");
  const attached = async () => (await point(page))?.path?.[0] === 16;
  await waitFor("Anchor drag", attached);
  await page.keyboard.press("Control+z");
  await waitFor("Anchor undo", async () => (await point(page))?.path?.[0] === 5);
  await page.keyboard.press("Control+y");
  await waitFor("Anchor redo", attached);
}

async function branches(page, t) {
  await button(page, "Volume Debugger").click();
  const panel = page.locator("#volume-panel");
  await panel.getByLabel("采样目标").selectOption("entity");
  await panel.getByLabel("实体地址").fill("5");
  const read = async () => trace(page, entity(5));
  for (const [x, sun, rain, expected] of samples) {
    await page.evaluate(x => window.t13.setTransform(16, [x, 0, 0], [0, 0, 0], [1, 1, 1]), x);
    const current = await waitFor("Player x=" + x, async () => {
      const result = await read();
      if (result.point.position?.[0] === x) return result;
    });
    assert.deepEqual(current.point.path, [16]);
    const { branches, final } = current.fields.fog_density;
    for (const [key, n, weight] of [["sun", sun, .75], ["rain", rain, .25]]) {
      near(branches[key].weight, weight);
      near(branches[key].value.float, n, key);
      const code = panel.locator('[data-weather="' + key + '"] > code');
      await waitFor("debugger " + key, async () => Math.abs(Number(await code.textContent({ timeout: 1000 })) - n) < 1e-6);
    }
    near(final.float, expected);
    near((await trace(page, entity(17))).fields.fog_density.final.float, .006);
    t.diagnostic("x=" + x + " sun=" + branches.sun.value.float + " rain=" + branches.rain.value.float +
      " camera=" + final.float + " exterior=.006");
  }
}

async function play(page, t) {
  await page.evaluate(() => window.t13.volume.preview({ hour: 16, weights: { rain: 1 } }));
  await waitFor("preview only", async () => (await state(page)).hour === 16);
  await button(page, "未保存 Play").click();
  const running = await waitFor("Play with separate GameViews", () => page.evaluate(() =>
    window.t13.volume.worlds().find(w => w.active && w.play && w.views.length === 2 && window.t13.volume.state(w).ready)), 240000);
  assert.notEqual(running.views[0].view, running.views[1].view);
  for (const [i, { view, main }] of running.views.entries()) {
    const target = { kind: "view", view, camera: main };
    const camera = await trace(page, target, "post_process", "fog_density", running.world);
    assert.deepEqual(camera.point.path, [i ? 17 : 16]);
    assert.deepEqual(camera.point.position, [i ? 8 : 0, 0, 0]);
    assert.equal(camera.state.hour, 12);
    near(camera.state.weights.sun, .75);
    const fog = camera.fields.fog_density.final.float;
    near(fog, i ? .006 : .002);
    t.diagnostic("unsaved Play view " + view + " · #" + camera.point.path + " @ " + camera.point.position + " fog " + fog);
    const limited = await page.evaluate(q => window.t13.volume.trace(q), {
      world: running.world, target, group: "post_process", android: true,
    });
    near(limited.fields.fog_density.value.float, fog);
    near(limited.fields.fog_density.final.float, .01);
    assert.deepEqual(limited.fields.fog.final, { bool: false });
    assert.ok(limited.adjustments.some(a => a.reason === "Android compatibility mode" && a.fields.includes("fog")));
  }
  t.diagnostic("Android simulation (debugger) · fog disabled, density .01");
  await button(page, "停止 Play").click();
  await waitFor("restore edit", async () => (await state(page)).hour === 16);
  near((await state(page)).weights.rain, 1);
}

async function reload(page, t) {
  const doc = await page.evaluate(uid => window.t13.volume.request({ op: "read", uid }), ids.cave);
  const change = async value => {
    doc.source.profile.groups[0].fields[0].source.constant.float = value;
    return page.evaluate(edit => window.t13.volume.write({ edits: [edit] }), doc);
  };
  const fog = async () => (await trace(page, entity(5))).fields.fog_density.final.float;
  near(await fog(), .002);
  await assert.rejects(change(-1), error => {
    t.diagnostic("invalid hot edit " + error.message.slice(0, 400));
    return error.message.includes("fog_density");
  });
  near(await fog(), .002);
  await change(.003);
  await waitFor("recovered hot edit", async () => Math.abs(await fog() - .003) < 1e-6);
  await change(.002);
  await waitFor("restore cave", async () => Math.abs(await fog() - .002) < 1e-6);
}

export async function workflow(t, paths, native) {
  if (native) buildDesktop();
  await scene(paths.project);
  const source = mainFile(paths.project);
  const original = await readFile(source, "utf8");
  let meter;
  await editor(paths, native, async (page, backend) => {
    t.diagnostic("editor " + backend);
    await page.locator("[data-dock=volume]").click();
    meter = await author(page);
    await bind(page);
    await verifyLights(page, t);
    await configure(page);
    await anchor(page);
    await branches(page, t);
    await reload(page, t);
    await play(page, t);
    assert.equal(await readFile(source, "utf8"), original);
    await button(page, "Profile 编辑器").click();
    await button(page, "保存到工程").click();
    await waitFor("save", () => page.evaluate(() => !window.t13.getState().dirty));
  });
  const saved = await readFile(source, "utf8");
  for (const key of ["environment_settings", "intensity_scale", "source_id", meter.profile]) assert.ok(saved.includes(key), key);
  assert.doesNotMatch(saved, /Resolved|volume_handle|runtime_entity/);
  await editor(paths, native, async page => {
    await verifyMeter(page, meter);
    await verifyLights(page, t);
    assert.deepEqual((await point(page)).path, [16]);
    near((await state(page)).hour, 12);
    near((await state(page)).weights.sun, .75);
    near((await trace(page, entity(5))).fields.fog_density.final.float, .002);
  });
}
