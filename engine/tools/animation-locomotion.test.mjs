import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { courierGraph } from "./character-animation/graph.mjs";
import { createCharacterProject, graphPath, modelPath } from "./character-animation/project.mjs";
import { drill } from "./character-animation/scenario.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const generator = join(root, "engine/tools/character-animation/project.mjs");

async function fixture(t, cli = false) {
  const dir = cli
    ? execFileSync(process.execPath, [generator, "--locomotion"], { encoding: "utf8", windowsHide: true }).trim()
    : await createCharacterProject({ locomotion: true });
  assert.equal(dirname(resolve(dir)), join(root, "build/verification/animation-p2/T09"));
  t.after(() => rm(dir, { recursive: true, force: true, maxRetries: 5 }));
  const read = path => readFile(join(dir, path), "utf8");
  const graph = JSON.parse(await read(graphPath));
  return { graph, read };
}

test("locomotion selects a distinct graph without changing the two existing modes", () => {
  const graph = options => courierGraph("courier", name => name, options);
  const base = graph(), range = graph({ scenario: true });
  const lab = graph({ locomotion: true });
  assert.equal(base.uid, "1b1db482-5dfe-47b9-90c6-142bed72ac33");
  assert.equal(base.pose_graph, undefined);
  assert.equal(range.uid, "dbff7a9d-5f9f-400a-9f68-afba6154f1f4");
  assert.deepEqual(range.pose_graph.nodes.map(n => n.id), ["base", "upper", "ik", "upperBlend", "full", "output"]);
  assert.equal(new Set([lab.uid, base.uid, range.uid]).size, 3);
  assert.deepEqual(lab, graph({ scenario: true, locomotion: true }));
  assert.deepEqual(lab.clips, range.clips);
  assert.deepEqual(lab.actions, range.actions);
  assert.deepEqual(lab.groups, range.groups);
  assert.deepEqual(graph({ scenario: true }), range);
  assert.deepEqual(graph(), base);
});

test("locomotion wires inertia, gait and ground to the output with live float parameters", async t => {
  const { graph } = await fixture(t);
  const nodes = graph.pose_graph.nodes;
  const node = kind => {
    const matches = nodes.filter(n => n.kind === kind);
    assert.equal(matches.length, 1, kind);
    return matches[0];
  };
  const ground = node("ground"), gait = node("gait"), inertia = node("inertial");
  assert.equal(node("output").input, ground.id);
  assert.equal(ground.input, gait.id);
  assert.equal(gait.input, inertia.id);
  assert.equal(inertia.input, nodes.find(n => n.slot === "Full").id);
  assert.ok(inertia.duration >= 0.01 && inertia.duration <= 1);
  assert.equal(new Set(nodes.map(n => n.position.join(","))).size, nodes.length);
  const defaults = new Map(graph.parameters.map(p => [p.name, p.default.float]));
  assert.equal(defaults.get(gait.stride_parameter), 1);
  assert.equal(defaults.get(gait.yaw_parameter), 0);
  assert.equal(gait.stride, 1);
  assert.equal(gait.yaw, 0);
  assert.ok(0 <= ground.plant && ground.plant < ground.release && ground.release <= ground.max_distance);
  assert.ok(ground.max_pelvis > 0 && ground.max_pelvis <= ground.max_distance);
  assert.deepEqual(ground.legs, gait.legs);
});

// Read the generated glTF tracks themselves. Courier's leg joints rotate about X.
test("both authored gaits cross the plant and release thresholds with the configured sole heights", async t => {
  const { graph, read } = await fixture(t);
  const gltf = JSON.parse(await read(modelPath));
  const ground = graph.pose_graph.nodes.find(n => n.kind === "ground");
  const bytes = Buffer.from(gltf.buffers[0].uri.split(",")[1], "base64");
  const joint = name => gltf.nodes.find(n => n.name === name);
  function floats(index) {
    const a = gltf.accessors[index];
    assert.equal(a.componentType, 5126);
    const view = gltf.bufferViews[a.bufferView];
    return new Float32Array(bytes.buffer, bytes.byteOffset + view.byteOffset, view.byteLength / 4);
  }
  assert.equal(ground.legs.length, 2);
  for (const leg of ground.legs) {
    const bones = [ground.pelvis, leg.thigh, leg.shin, leg.ankle].map(joint);
    for (const [i, bone] of bones.entries()) {
      assert.ok(bone);
      if (i) assert.ok(bones[i - 1].children.includes(gltf.nodes.indexOf(bone)));
    }
    assert.equal(leg.pole[0], bones[1].translation[0]);
    assert.ok(leg.pole[2] > 0);
    for (const name of ["Walk", "Run"]) {
      const clip = graph.clips.find(c => c.name === name);
      const animation = gltf.animations.find(a => a.name === name);
      const event = clip.events.find(e => graph.sockets.some(s => s.name === e.socket && s.bone === leg.ankle));
      assert.equal(-graph.sockets.find(s => s.name === event.socket).translation[1], leg.sole_height);
      const times = floats(animation.samplers[0].input);
      const [hips, thigh, knee, foot] = bones.map(bone => {
        const channel = animation.channels.find(c => gltf.nodes[c.target.node] === bone);
        const sampler = animation.samplers[channel.sampler];
        assert.deepEqual(floats(sampler.input), times);
        return floats(sampler.output);
      });
      const height = Array.from(times, (_, i) => {
        const angle = q => 2 * Math.atan2(q[i * 4], q[i * 4 + 3]);
        const a = angle(thigh), b = a + angle(knee);
        assert.ok(Math.abs(b + angle(foot)) < 1e-6);
        return hips[i * 3 + 1] + bones[1].translation[1] + bones[2].translation[1] * Math.cos(a)
          + bones[3].translation[1] * Math.cos(b) - leg.sole_height;
      });
      const contact = times.indexOf(event.time);
      assert.ok(Math.abs(height[contact]) < 1e-6);
      assert.ok(height[contact + 1] < ground.plant);
      assert.ok(Math.max(...height) > ground.release);
    }
  }
});

test("--locomotion binds a real step, the shared controller and relative Roll targets", async t => {
  const { graph, read } = await fixture(t, true);
  const scene = await read("assets/scenes/main.scene.toml");
  const manifest = await read("project.toml");
  const script = await read("gameplay/courier_drill.rs");
  const ui = await read("assets/ui/courier.ui.toml");
  const meta = await read("gameplay/courier_drill.rs.meta");
  const uid = doc => doc.match(/^uid = "([^"]+)"/m)[1];
  assert.ok(manifest.includes(`entry_scene = "${uid(scene)}"`));
  assert.ok(scene.includes(`behavior = "${uid(meta)}"`));
  assert.ok(scene.includes(`asset = "${uid(ui)}"`));
  const ids = [graph.uid, uid(scene), uid(meta), uid(ui)];
  assert.equal(new Set(ids).size, 4);
  for (const previous of ["66f6a102-569a-5a83-a8ec-7a50aeb9fc45", "d104c7c3-97b8-4c65-bc38-92d87fb06f6c",
    "6bf46074-7849-4cfe-ad01-88140017c5fd"]) assert.ok(!ids.includes(previous));
  const rows = scene.split("[[entities]]").slice(1);
  assert.equal(rows.filter(r => r.includes(`graph = "${graph.uid}", root_motion = true, critical = true`)).length, 2);
  const step = rows.find(r => r.includes('"B step"'));
  const position = JSON.parse(step.match(/translation = (\[[^\]]+\])/)[1]);
  const size = JSON.parse(step.match(/scale = (\[[^\]]+\])/)[1]);
  const height = position[1] + size[1] / 2;
  const [x, z] = [0, 2].map(i => [position[i] - size[i] / 2, position[i] + size[i] / 2]);
  assert.equal(position[1] - size[1] / 2, 0);
  assert.ok(x[0] > 0 && x[0] < 1.35 && x[1] > 1.35 && z[0] > -1.5 && z[0] < 0 && z[1] > 0);
  assert.ok(height > 0 && height <= graph.pose_graph.nodes.find(n => n.kind === "ground").max_pelvis);
  // Both root support and foot probes use the very same footprint as the rendered box.
  for (const limits of [x, z]) assert.ok(script.includes(limits.join("..=")));
  assert.equal(Number(script.match(/fn ground_height[\s\S]*?\{\s*([\d.]+)\s*\} else/)[1]), height);
  assert.match(script, /fn ground\([\s\S]*?GroundHit[\s\S]*?ground_height\(position\)/);
  assert.match(script, /root\.translation\[1\] = ground_height/);
  assert.match(ui, /value = "contact"/);
  assert.match(script, /actor\.player\.quality\(\)/);
  for (const field of ["locked", "slip", "pelvis"]) assert.ok(script.includes("q." + field));

  // B crosses both edges at a walk before reversing. A stays on the flat lane.
  const origin = label => JSON.parse(rows.find(r => r.includes(`"Courier ${label}"`))
    .match(/translation = (\[[^\]]+\])/)[1]);
  const [bx, , bz] = origin("B");
  assert.ok(origin("A")[0] < x[0] && bx > x[0] && bx < x[1]);
  const walk = graph.clips.find(c => c.name === "Walk");
  const speed = walk.motion.at(-1).translation[2] / walk.end;
  const [stop] = drill.amber.find(([, , forward]) => forward !== speed);
  assert.ok(bz < z[0] && bz + (stop - 7) / 60 * speed > z[1]);

  const [, start, end] = script.match(/\.play_warped\("Roll", target, ([\d.]+), ([\d.]+)\)/).map(Number);
  const roll = graph.clips.find(c => c.name === "Roll");
  assert.equal(roll.looping, false);
  assert.equal(roll.motion.at(-1).time, roll.end);
  assert.equal(roll.motion.at(-1).translation[2], 2);
  assert.ok(start > 8 / 60 && start < end && end <= roll.end);
  const [, target, yaw] = script.match(/let target = Motion \{\s*translation: (\[[^\]]+\]),\s*yaw: ([\d.]+)/);
  assert.deepEqual(JSON.parse(target), [0, 0, 1.5]);
  assert.equal(Number(yaw), 0.3);
  const gait = graph.pose_graph.nodes.find(n => n.kind === "gait");
  for (const p of [gait.stride_parameter, gait.yaw_parameter]) assert.ok(script.includes(`set("${p}",`));
  const guide = await read("README.md");
  for (const term of ["--locomotion", "stride", "yaw", "play_warped", "台阶", "脚锁", "animation-locomotion.test.mjs"]) {
    assert.ok(guide.includes(term));
  }
});

test("the generated B track turns before the warp and holds the landing through a full update batch", async t => {
  const { graph, read } = await fixture(t);
  const script = await read("gameplay/courier_drill.rs");
  const track = script.split("const AMBER:")[1].split("];")[0];
  const cues = Array.from(track.matchAll(/Cue\((\d+), (\[[^\]]+\]), "(\w*)"\)/g),
    ([, tick, velocity, action]) => [Number(tick), ...JSON.parse(velocity), action]);
  const i = cues.findIndex(cue => cue[3] === "Roll");
  assert.ok(i > 0 && i < cues.length - 1);
  assert.deepEqual(cues[i - 1].slice(1, 3), [0, 1]);
  assert.deepEqual(cues[i].slice(1, 3), [0, 0]);
  assert.ok(cues.every(([tick], i) => (cues[i + 1]?.[0] ?? drill.ticks) - tick >= 8));
  const duration = graph.clips.find(clip => clip.name === "Roll").end;
  assert.ok(cues[i + 1][0] - cues[i][0] - 7 >= duration * 60 + 8);
  assert.deepEqual(drill.amber.find(cue => cue[3] === "Roll"), [280, 0, 1, "Roll"]);
});
