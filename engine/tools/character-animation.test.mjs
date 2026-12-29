import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { mkdir, readFile, rm } from "node:fs/promises";
import { join, resolve } from "node:path";
import { zstdDecompressSync } from "node:zlib";
import { start } from "./test-cli.mjs";
import { createCharacterProject, graphPath, modelPath } from "./character-animation/project.mjs";

const scenePath = "assets/scenes/main.scene.toml";

async function fixture(t) {
  const project = await createCharacterProject();
  t.after(() => rm(project, { recursive: true, force: true, maxRetries: 5 }));
  const read = path => readFile(join(project, path), "utf8");
  return { project, read, scene: await read(scenePath), graph: JSON.parse(await read(graphPath)) };
}

test("character fixture adds two independently addressable skinned actors to a copy of small-scene", async t => {
  const original = await readFile(join("examples/small-scene", scenePath), "utf8");
  const { scene, graph, read } = await fixture(t);
  const rows = scene.split("[[entities]]").slice(1);
  const actors = rows.filter(row => row.includes('"falx.character_animator"'));
  const sockets = rows.filter(row => row.includes('"falx.socket_binding" = { socket = "Muzzle" }'));
  const ids = rows.map(row => Number(row.match(/^id = (\d+)/m)[1]));
  assert.equal(new Set(ids).size, rows.length);
  assert.equal(Number(scene.match(/^next_id = (\d+)/m)[1]), Math.max(...ids) + 1);
  assert.equal(actors.length, 2);
  assert.deepEqual(sockets.map(row => row.match(/parent = (\d+)/)[1]),
    actors.map(row => row.match(/^id = (\d+)/m)[1]));
  assert.notEqual(...actors.map(row => row.match(/translation = \[([^\]]+)\]/)[1]));
  for (const actor of actors) {
    assert.ok(actor.includes(`"falx.character_animator" = { graph = "${graph.uid}" }`));
    assert.ok(actor.includes(`"falx.mesh_renderer" = { mesh = "${graph.skeleton}"`));
  }
  const descriptor = await read(`assets/meshes/${graph.skeleton}.mesh.toml`);
  assert.ok(descriptor.includes(`geometry = "${graph.skeleton}"`));
  assert.match(scene, /"falx\.animator"/, "legacy node animation stays in the same scene");
  assert.equal(await readFile(join("examples/small-scene", scenePath), "utf8"), original);
});

test("character fixture has a weighted rig and usable keyed poses for all five clips", async t => {
  const { graph, read } = await fixture(t);
  const model = JSON.parse(await read(modelPath));
  const skin = model.skins[model.nodes.find(node => node.mesh === 0).skin];
  const bytes = Buffer.from(model.buffers[0].uri.split(",")[1], "base64");
  assert.equal(bytes.length, model.buffers[0].byteLength);
  const data = index => {
    const { bufferView, componentType } = model.accessors[index];
    const { byteOffset, byteLength } = model.bufferViews[bufferView];
    const buffer = bytes.subarray(byteOffset, byteOffset + byteLength);
    assert.equal(buffer.length, byteLength);
    return componentType === 5126
      ? Array.from({ length: byteLength / 4 }, (_, i) => buffer.readFloatLE(i * 4))
      : [...buffer];
  };
  const inverse = data(skin.inverseBindMatrices);
  const jointNames = skin.joints.map(i => model.nodes[i].name);
  const weighted = new Set();
  assert.equal(inverse.length, 16 * jointNames.length);
  // The bind pose is translation-only. Each inverse must bring its joint origin back to zero.
  const origin = id => {
    const parent = model.nodes.findIndex(n => n.children?.includes(id));
    const base = parent < 0 ? [0, 0, 0] : origin(parent);
    return model.nodes[id].translation.map((v, axis) => base[axis] + v);
  };
  skin.joints.forEach((id, i) => {
    origin(id).forEach((v, axis) => assert.ok(Math.abs(v + inverse[i * 16 + 12 + axis]) < 1e-6));
  });
  for (const { attributes } of model.meshes[0].primitives) {
    const joints = data(attributes.JOINTS_0), weights = data(attributes.WEIGHTS_0);
    assert.equal(joints.length, 4 * model.accessors[attributes.POSITION].count);
    assert.equal(weights.length, joints.length);
    assert.equal(model.accessors[attributes.WEIGHTS_0].normalized, true);
    for (let i = 0; i < joints.length; i += 4) {
      assert.deepEqual(weights.slice(i, i + 4), [255, 0, 0, 0]);
      weighted.add(jointNames[joints[i]]);
    }
  }
  assert.deepEqual(weighted, new Set(jointNames));
  for (const socket of graph.sockets) assert.ok(weighted.has(socket.bone));
  assert.deepEqual(graph.clips.map(c => c.name), ["Idle", "Walk", "Run", "Roll", "Fire"]);
  for (const clip of graph.clips) {
    const animation = model.animations.find(a => a.name === clip.name);
    assert.ok(animation.channels.length > 0);
    const keys = new Map();
    for (const { sampler, target } of animation.channels) {
      const { input, output } = animation.samplers[sampler];
      const times = data(input), values = data(output);
      const name = model.nodes[target.node].name;
      assert.ok(weighted.has(name));
      keys.set(name + "." + target.path, { times, values });
      assert.equal(times[0], 0);
      assert.equal(times.at(-1), clip.end);
      assert.ok(times.every((v, i) => !i || times[i - 1] < v));
      assert.equal(model.accessors[output].count, times.length);
      assert.ok(values.every(Number.isFinite));
      if (target.path === "rotation") {
        for (let i = 0; i < values.length; i += 4) {
          assert.ok(Math.abs(Math.hypot(...values.slice(i, i + 4)) - 1) < 1e-6, clip.name);
        }
      }
    }
    // The courier has explicit X-pitch keys on each contact and shot. Check
    // actual animation data against the event times without simulating a clock.
    const key = (property, time) => {
      const { times, values } = keys.get(property);
      const i = times.indexOf(time), stride = values.length / times.length;
      assert.ok(i >= 0, `${clip.name}: no key for ${property} at ${time}`);
      return values.slice(i * stride, (i + 1) * stride);
    };
    const pitch = (bone, time) => {
      const [x, , , w] = key(bone + ".rotation", time);
      return 2 * Math.atan2(x, w);
    };
    for (const event of clip.events ?? []) {
      const { time } = event;
      if (event.name === "Footstep") {
        const side = event.payload.foot;
        const thigh = pitch(side + "Thigh", time);
        const shin = thigh + pitch(side + "Knee", time);
        const sole = graph.sockets.find(s => s.name === event.socket);
        const height = key("Hips.translation", time)[1] - 0.045 -
          0.355 * Math.cos(thigh) - 0.36 * Math.cos(shin) + sole.translation[1];
        assert.ok(Math.abs(height) < 1e-6, `${clip.name}: ${side} foot height ${height}`);
      } else if (event.name === "Fire") {
        const aim = pitch("Spine", time) + pitch("RightArm", time) + pitch("RightElbow", time);
        assert.ok(Math.abs(aim + Math.PI / 2) < 1e-6, "the barrel must point forward at the shot");
      }
    }
    if (clip.name === "Roll") assert.ok(Math.abs(pitch("Hips", 0.5) - Math.PI) < 1e-6);
  }
});

test("character fixture synchronizes footsteps, masks Fire and blocks it until Roll recovery", async t => {
  const { graph } = await fixture(t);
  const move = graph.states.find(s => s.name === "Move").pose;
  assert.equal(move.kind, "blend1d");
  assert.equal(move.x, "speed");
  assert.deepEqual(move.samples.map(p => p.clip), ["Walk", "Run"]);
  const clip = name => graph.clips.find(c => c.name === name);
  for (const point of move.samples) {
    const gait = clip(point.clip);
    assert.deepEqual(gait.events.map(e => [e.name, e.socket, e.time / gait.end]),
      [["Footstep", "LeftSole", 0.125], ["Footstep", "RightSole", 0.625]]);
    assert.deepEqual(gait.events.map(e => e.time), gait.markers.map(m => m.time));
    assert.equal(gait.motion.at(-1).translation[2] / gait.end, point.x);
  }
  const shot = graph.actions.find(a => a.name === "Fire");
  const upper = graph.slots.find(s => s.name === shot.slot);
  assert.equal(graph.masks.find(m => m.name === upper.mask).branches[0].bone, "Root/Hips/Spine");
  const event = clip(shot.clip).events[0];
  assert.equal(event.name, "Fire");
  assert.equal(graph.sockets.find(s => s.name === event.socket).bone, "RightHand");
  const roll = graph.actions.find(a => a.name === "Roll");
  assert.ok(roll.blocks.includes(shot.slot));
  const action = clip(roll.clip);
  const recovery = roll.sections.find(s => s.name === "Recover").time;
  assert.equal(action.looping, false);
  assert.deepEqual(roll.cancel, [[recovery, action.end]]);
  assert.ok(action.events[0].time < action.events[0].end && action.events[0].end < recovery);
  assert.deepEqual(action.motion.at(-1).translation, [0, 0, 2]);
});

// Use an existing Release CLI. The headless project service needs no UI bundle.
const cli = resolve(process.env.FALX_CLI ||
  "target/release/falx-cli" + (process.platform === "win32" ? ".exe" : ""));

function runCli(project, command, platform = "web", ...options) {
  execFileSync(cli, [command, "--directory", project, "--platform", platform, ...options],
    { windowsHide: true, timeout: 180000, encoding: "utf8" });
}

function decode(bytes) {
  return bytes.toString("ascii", 0, 8) === "FLXZ0001" ? zstdDecompressSync(bytes.subarray(16)) : bytes;
}

// PakV3Writer stores a path table followed by typed entries and their direct dependencies.
function packageEntries(bytes) {
  assert.equal(bytes.toString("ascii", 0, 8), "FLXPACK1");
  assert.equal(bytes.readUInt32LE(8), 3);
  const uid = at => bytes.toString("hex", at, at + 16);
  const entries = new Map();
  let cursor = 28;
  for (let i = 0; i < bytes.readUInt32LE(16); i++) cursor += 4 + bytes.readUInt32LE(cursor) + 16;
  for (let i = 0; i < bytes.readUInt32LE(20); i++) {
    const kind = bytes.readUInt32LE(cursor + 16);
    const offset = Number(bytes.readBigUInt64LE(cursor + 20));
    const length = Number(bytes.readBigUInt64LE(cursor + 28));
    const count = bytes.readUInt32LE(cursor + 68);
    const deps = Array.from({ length: count }, (_, j) => uid(cursor + 72 + j * 16));
    entries.set(uid(cursor), { kind, deps, payload: bytes.subarray(offset, offset + length) });
    cursor += 72 + count * 16;
  }
  assert.equal(cursor, 28 + bytes.readUInt32LE(24));
  return entries;
}

test("Falx imports and packages the Cell → graph → geometry and clip dependencies", async t => {
  const { project, graph, read } = await fixture(t);
  const out = join(project, ".falx/paks");
  // pack runs the disk cooker on a cold cache, traversing the entry scene.
  runCli(project, "pack", "web", "--output", out);
  const { records } = JSON.parse(await read(".falx/registry.json"));
  const entries = packageEntries(await readFile(join(out, "game.fpak")));
  const hex = uid => uid.replaceAll("-", "");
  const check = (uid, kind, subName, index, tag) => {
    const r = records[uid];
    assert.ok(r, `unregistered ${kind} ${subName} ${uid}`);
    assert.deepEqual([r.kind, r.source_file, r.sub_name, r.sub_index], [kind, modelPath, subName, index]);
    assert.equal(entries.get(hex(uid))?.kind, tag, `unpacked ${subName}`);
  };
  check(graph.skeleton, "Mesh", "courier", 0, 2);
  graph.clips.forEach((c, i) => check(c.asset, "AnimationClip", c.name.toLowerCase(), i, 7));
  assert.equal(records[graph.uid]?.kind, "AnimationGraph");
  assert.equal(records[graph.uid].source_file, graphPath);
  const entry = entries.get(hex(graph.uid));
  assert.equal(entry?.kind, 13);
  assert.ok([...entries.values()].some(e => e.kind === 12 && e.deps.includes(hex(graph.uid))),
    "at least one Cell must retain the animation graph");
  assert.deepEqual(entry.deps.toSorted(), [graph.skeleton, ...graph.clips.map(c => c.asset)].map(hex).sort());
  const payload = decode(entry.payload);
  assert.equal(payload.toString("ascii", 0, 8), "FLXAGR01");
  const { source } = JSON.parse(payload.toString("utf8", 8));
  assert.equal(source.uid, graph.uid);
  assert.equal(source.skeleton, graph.skeleton);
  assert.deepEqual(source.clips.map(c => c.asset), graph.clips.map(c => c.asset));

  // Compare the authored motion data after platform compression. No GPU or
  // connected Android device is needed to exercise these package writers.
  for (const platform of ["dx12", "vulkan", "android"]) {
    const dir = join(project, ".falx", platform + "-paks");
    runCli(project, "pack", platform, "--output", dir);
    const packed = packageEntries(await readFile(join(dir, "game.fpak")));
    for (const id of [hex(graph.uid), ...entry.deps]) {
      const asset = packed.get(id);
      assert.equal(asset?.kind, entries.get(id).kind, platform + ": missing asset " + id);
      assert.ok(decode(asset.payload).equals(decode(entries.get(id).payload)),
        platform + ": different animation data for " + id);
    }
  }
});

test("editor project service assembles the two actors and serves one graph on Web and PC", async t => {
  const { project, graph, scene } = await fixture(t);
  // The read-only server cannot create a glTF import sidecar.
  runCli(project, "cook");
  const web = join(project, ".falx/static");
  await mkdir(web, { recursive: true });
  const app = await start(cli, ["serve", "--directory", web, "--project", project,
    "--read-only", "--host", "127.0.0.1", "--port", "0"]);
  const request = async (path, body) => {
    const response = await fetch(app.base + path, body && {
      method: "POST", headers: { "Content-Type": "application/json", Origin: app.base },
      body: JSON.stringify(body),
    });
    if (!response.ok) assert.fail(path + " " + response.status + " " + await response.text());
    return response;
  };
  try {
    const { project_id, revision, editor_startup_scene: map } =
      await (await request("/api/project/bootstrap")).json();
    const document = async uid => (await request("/api/project/document?uid=" + uid)).json();
    const level = await document(map);
    assert.equal(level.files[scenePath], scene);
    assert.ok(level.files[`assets/meshes/${graph.skeleton}.mesh.toml`]);
    assert.equal(level.registry.records[graph.uid]?.kind, "AnimationGraph");
    const doc = await document(graph.uid);
    assert.deepEqual(JSON.parse(doc.files[graphPath]), graph);
    assert.equal(doc.registry.records[graph.skeleton]?.kind, "Mesh");
    for (const clip of graph.clips) assert.equal(doc.registry.records[clip.asset]?.kind, "AnimationClip");
    const programs = [];
    for (const platform of ["web", "pc"]) {
      const result = await request("/api/project/map", { project_id, revision, map, platform, purpose: "edit" });
      const receipt = await result.json();
      assert.equal(receipt.next_id, Number(scene.match(/^next_id = (\d+)/m)[1]));
      const entry = await request(`/api/project/map/${receipt.version}/${receipt.entry}`);
      assert.equal(decode(Buffer.from(await entry.arrayBuffer())).toString("ascii", 0, 8), "FLXWLD01");
      const cooked = await request(`/.falx/cache/${platform}/${graph.uid}.fcook`);
      const program = decode(Buffer.from(await cooked.arrayBuffer()));
      assert.equal(program.toString("ascii", 0, 8), "FLXAGR01");
      programs.push(program);
    }
    assert.deepEqual(programs[0], programs[1]);
  } finally {
    if (app.process.exitCode === null) {
      const exited = once(app.process, "exit");
      app.process.kill();
      await exited;
    }
  }
});
