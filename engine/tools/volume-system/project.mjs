import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { cp, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";

const base = resolve("build/verification/volume-system/T13");
const available = path => existsSync(join(path, "project.toml"));
export function input(name) {
  return [join(base, "inputs", name), resolve("examples", name)].find(available);
}

// Include every source byte, even untracked local assets. Never follow a link
// from a private project into a directory that a test might subsequently edit.
async function fingerprint(path, hash = createHash("sha256")) {
  for (const item of (await readdir(path, { withFileTypes: true })).sort((a,b) => a.name.localeCompare(b.name))) {
    if (item.name === ".falx") continue;
    const file = join(path, item.name);
    assert.ok(!item.isSymbolicLink(), file);
    hash.update(item.name + "\0");
    if (item.isDirectory()) await fingerprint(file, hash);
    else hash.update(createHash("sha256").update(await readFile(file)).digest());
  }
  return hash;
}

export async function withProject(name, run) {
  const src = input(name);
  assert.ok(src, "missing private input " + name);
  const original = (await fingerprint(src)).digest("hex");
  await mkdir(base, { recursive: true });
  assert.equal(await realpath(base), base);
  const root = await mkdtemp(join(base, "run-"));
  const project = join(root, name);
  try {
    await cp(src, project, { recursive: true, filter: file => basename(file) !== ".falx" });
    assert.equal((await fingerprint(project)).digest("hex"), original);
    return await run({ project, root });
  } finally {
    assert.equal(dirname(await realpath(root)), base);
    await rm(root, { recursive: true, force: true, maxRetries: 12, retryDelay: 200 });
    assert.equal((await fingerprint(src)).digest("hex"), original, "input changed: " + name);
  }
}

export const ids = {
  sun: "d1300000-0000-4000-8000-000000000001",
  rain: "d1300000-0000-4000-8000-000000000002",
  forest: "d1300000-0000-4000-8000-000000000003",
  cave: "d1300000-0000-4000-8000-000000000004",
  type: "d1300000-0000-4000-8000-000000000005",
  behavior: "d1300000-0000-4000-8000-000000000006",
};

// Same independent branch oracles for the debugger and packaged Gameplay.
export const samples = [
  // player x, sun, rain, composite
  [8, .004, .012, .006], [6, .004, .018, .0075], [4, .004, .024, .009],
  [2, .003, .013, .0055], [0, .002, .002, .002],
];

export function near(actual, expected, label = "") {
  assert.ok(Number.isFinite(actual) && Math.abs(actual - expected) <= 1e-6, label + " " + actual + " != " + expected);
}

export const initial = { hour: 12, paused: true, default_weather: "sun", weights: { sun: 3, rain: 1 } };
const light = { component: "falx.light", field: "intensity" };
export const multiply = {
  group: "Light", accepted: [light],
  rules: [{ target: light, operation: "multiply", source: "intensity_scale" }],
};
export const local = source_id => ({ kind: "local", source_id });
export const solar = { group: "Light", target: local(2), accepted: [
  { component: "falx.transform", field: "rotation" }, { component: "falx.light", field: "color" },
] };

const constant = (key, value, enabled = true) => ({ key, enabled, source: { constant: value } });
const group = (id, native, fields) => ({ id, type_key: { native }, version: 1, fields });
function profile(name, density, extra = [], groups = []) {
  return { uid: ids[name], version: 1, groups: [
    group("fog", "engine.post_fog", [constant("fog_density", { float: density }), ...extra]), ...groups,
  ] };
}

// Write only the documented authoring formats, so every run has to scan,
// validate, compile, partition and load the project through the shipping tools.
function inline(value) {
  if (Array.isArray(value)) return "[" + value.map(inline).join(", ") + "]";
  if (typeof value !== "object") return JSON.stringify(value);
  return "{ " + Object.entries(value).map(([k, v]) => k + " = " + inline(v)).join(", ") + " }";
}

export async function profiles(project, scripted = false) {
  const data = { dynamic: ids.type };
  const def = { key: data, version: 1, fields: [
    { key: "amount", default: { float: 1 } }, { key: "wet", default: { bool: true } },
    { key: "scale", default: { float: 1 } },
  ] };
  const values = {
    "climate.volume-type": def,
    "sun.volume": profile("sun", .004, [
      constant("fog", { bool: true }),
    ], [
      group("dof", "engine.post_dof", [constant("focus_distance", { float: 6 })]),
      group("Light", "falx.light_profile", [
        constant("intensity_scale", { float: .6 }),
        constant("rotation", { quaternion: [0, Math.SQRT1_2, 0, Math.SQRT1_2] }),
        constant("color", { color: [1, .5, .25] }),
      ]),
      { id: "Climate", type_key: data, version: 1, fields: [
        constant("amount", { float: 0 }), constant("wet", { bool: false }), constant("scale", { float: .6 }),
      ] },
      ...(scripted ? [group("Street", "game.street", [constant("scale", { float: .6 })])] : []),
    ]),
    "rain.volume": profile("rain", .012, [], [
      group("dof", "engine.post_dof", [constant("focus_distance", { float: 12 })]),
    ]),
    "forest.volume": profile("forest", .024),
    "cave.volume": profile("cave", .002),
  };
  for (const [stem, value] of Object.entries(values)) {
    await writeFile(join(project, "assets", stem + ".toml"),
      Object.entries(value).map(([k,v]) => k + " = " + inline(v) + "\n").join(""), { flag: "wx" });
  }
}

const binding = (...declarations) => ({ volume_binding: { declarations } });
export const mainFile = project => join(project, "assets/scenes/main.scene.toml");

export async function scene(project, scripted = false) {
  await profiles(project, scripted);
  let source = await readFile(mainFile(project), "utf8");
  assert.match(source, /^next_id = 13$/m, "unexpected small-scene layout");
  source = source.replace("next_id = 13", "next_id = 18")
    .replace("intensity = 6.5", "intensity = 100.0")
    .replace("intensity = 8.0", "intensity = 200.0");
  function attach(id, components) {
    const head = "id = " + id + "\n[entities.components]\n";
    const text = Object.entries(components).map(([k,v]) => '"falx.' + k + '" = ' + inline(v) + "\n").join("");
    if (id < 13) {
      assert.ok(source.includes(head));
      source = source.replace(head, head + text);
    } else {
      source += "\n[[entities]]\n" + head + text;
    }
  }
  source = source.replaceAll("\r\n", "\n");
  const entity = (id, value, extra) => attach(id, { name: { value }, hierarchy: { order: id }, transform: {}, ...extra });
  attach(3, binding(...(scripted ? [multiply] : [])));
  attach(5, { volume_listener: { mode: "anchor", ...(scripted && { anchor: local(16) }) } });
  entity(13, "Weather", {
    volume: {}, volume_profile_binding: { default_profile: ids.sun, weather: { rain: ids.rain } },
    ...binding(...(scripted ? [{ ...multiply, target: local(4) }, solar] : [])),
    behaviors: { bindings: [{ key: 1, behavior: ids.behavior }] },
    ...(scripted && { environment_settings: initial }),
  });
  entity(14, "Forest", { volume: { priority: 1, blend_distance: 2 }, volume_shape: { kind: "sphere", radius: 5 },
    volume_profile_binding: { weather: { rain: ids.forest } } });
  entity(15, "Cave", { volume: { priority: 2, blend_distance: 2 }, volume_shape: { kind: "box", half_extents: [1, 1, 1] },
    volume_profile_binding: { default_profile: ids.cave } });
  entity(16, "Player", { transform: { translation: [4, 0, 0] } });
  entity(17, "Exterior", { camera: { eye: [8, 0, 0], look_at: [0, 0, 0], is_main: false } });
  await writeFile(mainFile(project), source);
  const script = join(project, "gameplay/volume_probe.rs");
  await cp(new URL(scripted ? "./probe.rs" : "./views.rs", import.meta.url), script, { errorOnExist: true, force: false });
  await writeFile(script + ".meta", 'uid = "' + ids.behavior + '"\nimporter_version = 2\nkind = "behavior"\n', { flag: "wx" });
}
