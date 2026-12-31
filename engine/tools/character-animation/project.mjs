// node engine/tools/character-animation/project.mjs prints a fresh project path for either editor.
// Preview the locomotion graph with speed 0 (idle), 1 (walk) or 3 (run).
// Fire animates the upper body. Roll releases its block on Fire at 0.75 s.
// Add --scenario for the playable range. Its README.md lists controls and checks.
// --locomotion includes the range with P2 foot placement, steps and targeted rolls.
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { basename, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { courier } from "./courier.mjs";
import { courierGraph } from "./graph.mjs";
import { installScenario, rangeBase } from "./scenario.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
export const modelPath = "assets/animations/courier.gltf";
export const graphPath = "assets/animations/locomotion.animgraph.json";

// AssetUid::deterministic and registry::build_model_sub_assets for this fresh
// import. Leave .meta creation to Falx and check every UID against its registry.
function uid(namespace, name) {
  const bytes = createHash("sha256").update(namespace + "\0" + name).digest();
  bytes[6] = (bytes[6] & 15) | 0x50;
  bytes[8] = (bytes[8] & 63) | 0x80;
  const hex = bytes.toString("hex", 0, 16);
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

function meshDefinition(uid, slots) {
  // Cover the outstretched arm and the tucked roll as well as the bind pose.
  return `uid = "${uid}"
aabb_min = [-0.65, -0.2, -1.1]
aabb_max = [0.65, 1.95, 1.1]

[lod]
entry_lod = 0
hysteresis_ratio = 0.1
metric = "distance"
preload_margin_ratio = 0.15
thresholds = []

[[levels]]
geometry = "${uid}"
ranges = ${JSON.stringify(Object.keys(slots))}
${Object.entries(slots).map(([name, material]) => `
[[slots]]
id = "${name}"
display_name = "${name}"
default_material = "${material}"
`).join("")}`;
}

function addCharacters(scene, graph, accent, scenario) {
  const next = /^next_id = (\d+)/m;
  const first = Number(scene.match(next)?.[1]);
  if (!Number.isSafeInteger(first)) throw new Error("small-scene has no next_id");
  const actor = (id, name, x, z, override) => `
[[entities]]
id = ${id}
[entities.components]
"falx.name" = { value = "Courier ${name}" }
"falx.hierarchy" = { order = ${id - 1} }
"falx.transform" = { translation = [${x}, 0.0, ${z}] }
"falx.mesh_renderer" = { mesh = "${graph.skeleton}"${override} }
"falx.character_animator" = { graph = "${graph.uid}"${scenario ? ", root_motion = true, critical = true" : ""} }
`;
  // SocketBinding owns the complete local transform. Scale the small-scene
  // emissive sphere on a child so its size survives each socket update.
  const marker = (id, parent) => `
[[entities]]
id = ${id}
[entities.components]
"falx.name" = { value = "Muzzle" }
"falx.hierarchy" = { parent = ${parent} }
"falx.transform" = {}
"falx.socket_binding" = { socket = "Muzzle" }

[[entities]]
id = ${id + 1}
[entities.components]
"falx.name" = { value = "Muzzle indicator" }
"falx.hierarchy" = { parent = ${id} }
"falx.transform" = { scale = [0.075, 0.075, 0.075] }
"falx.mesh_renderer" = { mesh = "0f49af50-face-53e6-9701-4e87a9a05912", material_overrides = [{ slot = "main", material = "de7e4123-8ab4-5f7a-90bb-d7352d6271fb" }] }
`;
  const level = scene.replace(next, "next_id = " + (first + 6)) + actor(first, "A", -1.35, 1.5, "") +
    actor(first + 1, "B", 1.35, scenario ? -1.5 : 1.5, `, material_overrides = [{ slot = "shell", material = "${accent}" }]`) +
    marker(first + 2, first) + marker(first + 4, first + 1);
  return { level, actors: [first, first + 1], lamps: [first + 3, first + 5] };
}

export async function createCharacterProject({ scenario = false, locomotion = false } = {}) {
  scenario ||= locomotion;
  const scratch = join(root, "build/verification", locomotion ? "animation-p2" : "animation-p15", "T09");
  await mkdir(scratch, { recursive: true });
  const project = await mkdtemp(join(scratch, "project-"));
  try {
    const smallScene = [join(root, "examples/small-scene"), join(root, "../../examples/small-scene")]
      .find(p => existsSync(p)) ?? join(root, "examples/small-scene");
    await cp(smallScene, project, {
      recursive: true,
      filter: path => basename(path) !== ".falx",
    });
    const model = courier({ scenario });
    await mkdir(join(project, "assets/animations"), { recursive: true });
    const source = JSON.stringify(model);
    await writeFile(join(project, modelPath), source);
    const hash = createHash("sha256").update(source).digest("hex").slice(0, 32);
    const modelUid = uid("falx.asset", modelPath + ":" + hash);
    const subasset = (kind, index, name) => uid(modelUid, `${kind}:${index}:${name.toLowerCase()}`);
    const mesh = subasset("mesh", 0, model.meshes[0].name);
    const slots = Object.fromEntries(model.meshes[0].primitives.map(({ extras, material }) =>
      [extras.falx_slot, subasset("mat", material, model.materials[material].name)]));
    const graph = courierGraph(mesh, name => {
      const index = model.animations.findIndex(a => a.name === name);
      if (index < 0) throw new Error(`Missing animation ${name}`);
      return subasset("anim", index, name);
    }, { scenario, locomotion });
    await writeFile(join(project, "assets/meshes", mesh + ".mesh.toml"), meshDefinition(mesh, slots));
    await writeFile(join(project, graphPath), JSON.stringify(graph, null, 2) + "\n");
    const scene = join(project, "assets/scenes/main.scene.toml");
    const base = await readFile(scene, "utf8");
    const cast = addCharacters(scenario ? rangeBase(base) : base, graph, slots.signal, scenario);
    await writeFile(scene, scenario ? await installScenario(project, cast, slots, { locomotion }) : cast.level);
    return project;
  } catch (error) {
    await rm(project, { recursive: true, force: true, maxRetries: 5 });
    throw error;
  }
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  console.log(await createCharacterProject({
    scenario: process.argv.includes("--scenario"),
    locomotion: process.argv.includes("--locomotion"),
  }));
}
