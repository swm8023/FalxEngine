// node engine/tools/physics-demo.mjs
// The whole project is generated locally. No examples, downloads or gameplay scripts.
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { ball, block, glb } from "./physics-geometry.mjs";

export const demoDir = fileURLToPath(new URL("../../build/verification/physics-demo/", import.meta.url));
export const projectDir = join(demoDir, "project");
const uid = n => "5a174efe-f011-4853-a470-" + String(n).padStart(12, "0");
const scene = uid(1);
const standardLit = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568";

// Only emit the TOML subset used here (inline components and numeric vectors).
function toml(value) {
  if (Array.isArray(value)) return "[" + value.map(toml).join(", ") + "]";
  if (typeof value === "object") return "{ " + Object.entries(value)
    .map(([key, member]) => key + " = " + toml(member)).join(", ") + " }";
  return JSON.stringify(value);
}

export function physicsDemo() {
  const files = {};
  const materials = {};
  function material(name, rgb, roughness, metallic = 0, glow = 0) {
    const id = materials[name] = uid(100 + Object.keys(materials).length);
    files[`assets/materials/${name}.material.toml`] = `schema_version = 2
uid = "${id}"
shader = "${standardLit}"
[params]
base_color = { type = "vec4", value = [${rgb},1] }
roughness = { type = "f32", value = ${roughness} }
metallic = { type = "f32", value = ${metallic} }
emissive_factor = { type = "vec4", value = [${rgb.map(v => v * glow)},1] }
`;
  }
  material("slate", [0.048, 0.079, 0.13], 0.68);
  material("ink", [0.016, 0.029, 0.055], 0.54);
  material("ceramic", [0.61, 0.72, 0.77], 0.41);
  material("teal", [0.019, 0.32, 0.42], 0.34, 0.15);
  material("foam", [0.26, 0.79, 0.75], 0.42);
  material("signal", [1, 0.119, 0.032], 0.24, 0.08);
  material("ivory", [0.97, 0.86, 0.64], 0.27);
  material("mint", [0.025, 0.91, 0.68], 0.32, 0.05, 0.82);

  const models = [];
  function model(name, parts, colors) {
    const id = uid(200 + models.length);
    const { data, min, max } = glb(parts);
    const slots = parts.map(({ slot }, i) => ({ id: slot, display_name: slot, default_material: materials[colors[i]] }));
    const path = `assets/models/${name}.glb`;
    files[path] = data;
    files[path + ".meta"] = `uid = "${id}"\nimporter_version = 1\nkind = "model"\n[model]\nscale = 1.0\ngenerate_tangents = true\n`;
    files[`assets/meshes/${id}.mesh.toml`] = `uid = "${id}"
aabb_min = ${toml(min)}
aabb_max = ${toml(max)}
slots = ${toml(slots)}
levels = [{ geometry = "${id}", ranges = ${toml(parts.map(p => p.slot))} }]
lod = { metric = "distance", thresholds = [], entry_lod = 0, hysteresis_ratio = 0.1, preload_margin_ratio = 0.15 }
`;
    models.push(id);
    return id;
  }

  const lane = [10.8, 0.38, 4.8], incline = [4.85, 0.2, 1.86];
  const radius = 0.52, width = 0.68, cube = [width, width, width];
  const slab = model("deck", block(lane, 0.055), ["slate"]);
  const ramp = model("ramp", block(incline, 0.024), ["ceramic"]);
  const orb = model("roller", ball(radius), ["signal", "ivory", "signal"]);
  const brick = model("tile", block(cube, 0.029), ["teal"]);
  const trim = model("unit", block([1,1,1], 0), ["ink"]);
  const entities = [];
  function entity(name, translation, components, transform = {}) {
    const id = entities.length + 1;
    entities.push({ id, components: {
      "falx.name": { value: name },
      "falx.hierarchy": { order: id - 1 },
      "falx.transform": { translation, ...transform },
      ...components,
    } });
  }
  function mesh(mesh, color, cast = true) {
    return { "falx.mesh_renderer": { mesh, cast_shadow: cast,
      material_overrides: color ? [{ slot: "main", material: materials[color] }] : [] } };
  }
  const solid = (size, friction = 0.46) => ({ "falx.collider": { shape: "box", size, friction } });
  const dynamic = mass => ({ "falx.rigid_body": { kind: "dynamic", mass, ccd: true, angular_damping: 0.05 } });

  const camera = { eye: [6.9, 7.85, 12], look_at: [0.3, 0.44, 0], fov_y: 0.61, near: 0.06, far: 90 };
  entity("Overview", camera.eye, { "falx.camera": { ...camera, is_main: true, exposure: 1 } });
  const angle = 24 * Math.PI / 180, c = Math.cos(angle), s = Math.sin(angle);
  const slope = (along, up, z) => [-0.6 - along * c + up * s, 0.014 + along * s + up * c, z];
  const tilt = { rotation: [0, 0, -angle] };
  const release = slope(4.17, radius + 0.19, 0.105);
  entity("Roller", release, { ...mesh(orb), ...dynamic(5),
    "falx.collider": { shape: "sphere", radius, friction: 0.62, restitution: 0.14 } });
  entity("Ramp", slope(incline[0] / 2, -incline[1] / 2, 0), { ...mesh(ramp), ...solid(incline, 0.58) }, tilt);
  entity("Trigger", [0.56, 0, 0], {
    "falx.collider": { shape: "box", size: [1.08, 1.32, 2.48], offset: [0, 0.70, 0], sensor: true },
  });
  for (let row = 0; row < 3; row++) {
    for (let col = 0; col < 3 - row; col++) {
      const z = (col - (2 - row) / 2) * (width + 0.014);
      entity(`Tile ${row + 1}.${col + 1}`, [2.48, width / 2 + 0.006 + row * (width + 0.004), z],
        { ...mesh(brick, ["teal", "foam", "ivory"][row]), ...solid(cube), ...dynamic(0.82) });
    }
  }
  entity("Deck", [0, -lane[1] / 2, 0], { ...mesh(slab), ...solid(lane, 0.34) });
  entity("End stop", [5.19, 0.32, 0], { ...mesh(trim, "teal"), ...solid([1,1,1]) },
    { scale: [0.28, 0.64, 4.55] });
  entity("Key", [-4, 6, 4], { "falx.light": {
    kind: "directional", intensity: 3.8, color: [1, 0.95, 0.88], cast_shadow: true, source_radius: 0.045,
  } }, { rotation: [-0.96, -0.78, 0] });
  entity("Sky fill", [0, 0, 0], { "falx.environment": { ambient_color: [0.64, 0.78, 1], ambient_intensity: 0.44 } });

  // Visual detailing stays out of the solver. The four inlaid strips delineate
  // the exact sensor footprint, leaving the path across it unobstructed.
  const detail = (name, p, scale, color, transform = {}, cast = false) =>
    entity(name, p, mesh(trim, color, cast), { scale, ...transform });
  detail("Studio floor", [0, -0.67, 0], [180, 0.1, 180], "ink");
  detail("Plinth", [0, -0.48, 0], [10.36, 0.28, 4.38], "ink", {}, true);
  for (const sign of [-1, 1]) {
    detail("Gate crossbar", [0.56 + sign * 0.54, 0.006, 0], [0.038, 0.01, 2.52], "mint");
    detail("Gate edge", [0.56, 0.006, sign * 1.24], [1.08, 0.01, 0.04], "mint");
    detail("Ramp trim", slope(2.425, 0.003, sign * 0.806), [4.72, 0.008, 0.045], "signal", tilt);
    detail("Lane marking", [0, 0.003, sign * 1.85], [10, 0.004, 0.018], "ceramic");
  }
  for (const along of [1.75, 4.52]) {
    const [x, y] = slope(along, -0.2, 0);
    detail("Trestle", [x, y / 2, 0], [0.24, y, 1.44], "teal", {}, true);
  }
  for (let i = -5; i <= 5; i++)
    detail("Metre mark", [i, 0.004, 2.09], [0.026, 0.006, i % 5 ? 0.13 : 0.27], i % 5 ? "ceramic" : "signal");

  const records = entities.map(({ id, components }) =>
    `[[entities]]\nid = ${id}\n[entities.components]\n` +
      Object.entries(components).map(([key, value]) => `"${key}" = ${toml({ version: 1, ...value })}\n`).join(""));
  files["assets/scenes/impact.scene.toml"] = `format = "falx.ecs"
version = 2
kind = "scene"
uid = "${scene}"
name = "Impact"
next_id = ${entities.length + 1}

${records.join("\n")}`;
  files["project.toml"] = `name = "Impact Lab"\nengine_version = "0.2"\nentry_scene = "${scene}"\n`;
  files["settings/render.toml"] = `shadow_map_size = 2048
max_lights = 8
default_exposure = 1.0
[post_process]
taa = true
ao = true
ssr = false
motion_blur = false
`;
  return { files, models, entities };
}

export async function generateDemo() {
  const { files, models } = physicsDemo();
  for (const [file, content] of Object.entries(files)) {
    const target = join(projectDir, file);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, content);
  }
  return models;
}

if (import.meta.main) {
  await generateDemo();
  console.log(projectDir);
}
