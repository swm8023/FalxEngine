// Produce a deterministic camera and one visible skin per independently
// animated actor. Use the same shot for every population in a benchmark.
import { readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { createCharacterProject, graphPath } from "./project.mjs";
import { rangeBase } from "./scenario.mjs";

export async function createCrowdProject(count) {
  if (!Number.isInteger(count) || count < 1 || count > 100) throw Error("Expected 1..100 actors");
  const project = await createCharacterProject();
  const graph = JSON.parse(await readFile(join(project, graphPath), "utf8"));
  const path = join(project, "assets/scenes/main.scene.toml");
  const base = rangeBase(await readFile(path, "utf8"))
    .replaceAll("[3.6, 4.2, 9.0]", "[0.0, 15.0, 25.0]")
    .replace('name = "Courier range"', 'name = "Courier crowd"');
  const first = Number(base.match(/^next_id = (\d+)/m)[1]);
  const cols = Math.min(count, 10), rows = Math.ceil(count / cols);
  let level = base.replace(/^next_id = (\d+)/m, "next_id = " + (first + count));
  for (let i = 0; i < count; i++) {
    const x = (i % cols - (cols - 1) / 2) * 1.55, z = (Math.floor(i / cols) - (rows - 1) / 2) * 1.65;
    level += `
[[entities]]
id = ${first + i}
[entities.components]
"falx.name" = { value = "Walker ${i + 1}" }
"falx.hierarchy" = { order = ${first + i - 1} }
"falx.transform" = { translation = [${x.toFixed(3)}, 0.0, ${z.toFixed(3)}] }
"falx.mesh_renderer" = { mesh = "${graph.skeleton}" }
"falx.character_animator" = { graph = "${graph.uid}" }
`;
  }
  await writeFile(path, level);
  return project;
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  console.log(await createCrowdProject(Number(process.argv[2] ?? 100)));
}
