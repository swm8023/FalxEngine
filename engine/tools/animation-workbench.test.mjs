import assert from "node:assert/strict";
import test from "node:test";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { build } from "esbuild";
import {
  appendClip, duration, geometryUid, handoffTime, newGraph, prepareRig, previewInputs, previewCycle, rename, retime, soloClip, sortTrack, wrapPreview,
} from "../editor/ui/src/core/animationGraph.ts";
import { exportMontage, importMontage, playbackTime, segmentsOf } from "../editor/ui/src/core/animationMontage.ts";
import {
  closeGraph, editGraph, graphHistory, openGraph, saveGraph, useGraphDocuments,
} from "../editor/ui/src/core/animationDocuments.ts";

function fixture() {
  const graph = newGraph(crypto.randomUUID());
  const uid = crypto.randomUUID();
  appendClip(graph, uid, "Idle", 3.75);
  appendClip(graph, uid, "Idle", 3.75);
  return graph;
}

test("automatic directional preview loops by whole strides after entry, preserving overshoot", () => {
  const graph = fixture();
  Object.assign(graph.clips[0], { start: 3, end: 3.9375, speed: .9375 / .74 });
  const frame = { graph: { state: "move", leader: "Idle", triangles: [[[0,0],[1,0],[0,1]]] },
    samples: [{clip:0,slot:null}], quality: { inertia: 0 } };
  const cycle = previewCycle(graph, frame, .12);
  assert.ok(cycle);
  const t = wrapPreview(3.013, 3, cycle);
  assert.ok(t >= .12 && t < 3);
  assert.ok(Math.abs((3.013 - t) / .74 - Math.round((3.013 - t) / .74)) < 1e-6);
  assert.equal(wrapPreview(2.9, 3, cycle), 2.9);
  assert.equal(previewCycle(graph, {...frame, graph:{...frame.graph, transition:{from:"ready"}}}, 2), undefined);
  assert.equal(previewCycle(graph, {...frame, quality:{inertia:.4}}, 2), undefined);
  assert.equal(previewCycle(graph, {...frame, graph:{...frame.graph, triangles:[]}}, 2), undefined);
  assert.equal(previewCycle(graph, {...frame, samples:[{clip:0,slot:0}]}, 2), undefined);
  assert.ok(Math.abs(wrapPreview(3.013, 3) - .013) < 1e-6);
  graph.clips[0].looping = false;
  assert.equal(previewCycle(graph, frame, 2), undefined);
});

test("changing stride speed follows the incoming clip's marker-mapped phase, including a simultaneous tick", () => {
  const graph = fixture();
  Object.assign(graph.clips[1], { start: 2, end: 3, speed: 2 });
  const before = {
    graph: { state: "move", leader: graph.clips[0].name, phase: .6, triangles: [[[0,0],[1,0],[0,1]]] },
    samples: [{ clip: 0, slot: null }, { clip: 1, slot: null, time: 2.75 }],
  };
  const after = { ...before, graph: { ...before.graph, leader: graph.clips[1].name, phase: .5 } };
  const previous = { frame: before, time: 1.25 };
  assert.equal(handoffTime(graph, previous, after, 1.25, 3), 1.375);
  assert.equal(handoffTime(graph, previous, { ...after, graph: { ...after.graph, phase: .625 } }, 1.3125, 3), 1.4375);
  assert.equal(handoffTime(graph, previous, after, 1.25, 1.3), .875);
  assert.equal(handoffTime(graph, previous, before, 1.25, 3), 1.25);
  graph.clips[1].speed = -2;
  assert.equal(handoffTime(graph, previous, after, 1.25, 3), 1.125);
  graph.clips[1].motion_bone = "Hips";
  assert.equal(handoffTime(graph, previous, after, 1.25, 3), 1.25);
});

test("new source uses stable asset IDs, distinct reusable ranges and a playable initial state", () => {
  const graph = fixture();
  assert.match(graph.uid, /^[0-9a-f-]{36}$/);
  assert.notEqual(graph.uid, fixture().uid);
  assert.equal(graph.clips[0].asset, graph.clips[1].asset);
  assert.notEqual(graph.clips[0].name, graph.clips[1].name);
  assert.equal(graph.clips[0].end, 3.75);
  assert.equal(graph.states.find(s => s.name === graph.initial).pose.clip, "Idle");
  graph.states.push({name: "Move", pose: {kind: "blend1d", x: "speed", samples: [{x: 0, y: 0, clip: "Idle"}]}});
  graph.states.push({name: "Pick", pose: {kind: "select", parameter: "ok", on: "Idle", off: "Idle"}});
  graph.transitions.push({from: graph.initial, to: "Move", conditions: [{parameter: "speed", op: "gt", value: {float: 2}}]});
  graph.parameters.push({ name: "speed", default: { float: 0 } });
  graph.actions.push({ name: "Hit", clip: "Idle", slot: "Hands", blocks: ["Body"] });
  graph.masks.push({ name: "Spine", branches: [] });
  graph.slots.push({ name: "Hands", mask: "Spine" }, { name: "Body", mask: null });
  graph.sockets.push({name: "Foot", bone: "B"});
  graph.clips[0].events.push({name: "step", time: 0, socket: "Foot", payload: {kind: "Foot"}});
  for (const [list, i, name] of [
    ["states", 0, "Rest"], ["clips", 0, "Still"], ["parameters", 0, "velocity"],
    ["masks", 0, "Upper"], ["slots", 0, "Arms"], ["slots", 1, "Legs"], ["sockets", 0, "Sole"],
  ]) rename(graph, list, i, name);
  assert.equal(graph.initial, "Rest");
  assert.equal(graph.transitions[0].from, "Rest");
  assert.equal(graph.transitions[0].conditions[0].parameter, "velocity");
  assert.equal(graph.states[1].pose.x, "velocity");
  assert.equal(graph.states[1].pose.samples[0].clip, "Still");
  assert.equal(graph.states[2].pose.on, "Still");
  assert.equal(graph.states[2].pose.off, "Still");
  assert.equal(graph.actions[0].clip, "Still");
  assert.equal(graph.actions[0].slot, "Arms");
  assert.deepEqual(graph.actions[0].blocks, ["Legs"]);
  assert.equal(graph.slots[0].mask, "Upper");
  assert.equal(graph.clips[0].events[0].socket, "Sole");
  assert.equal(graph.clips[0].events[0].payload.kind, "Foot");
});

test("renaming graph nodes preserves group entries, references, segment dependencies and layout", () => {
  const g = fixture();
  g.groups = [{ name: "Move", initial: "Idle", members: ["Idle"] }];
  g.initial = "Move";
  g.layout = { Idle: [32, 45], Move: [0, 12] };
  g.poses = [{ name: "Locomotion", pose: g.states[0].pose }];
  g.states[0].pose = { kind: "reference", name: "Locomotion" };
  g.actions = [{ name: "Wake", clip: "Idle_2", segments: [{ name: "End", clip: "Idle" }] }];
  g.transitions = [{ from: "*", to: "Move", interrupt: true, conditions: [] }];
  rename(g, "groups", 0, "Base");
  rename(g, "states", 0, "Standing");
  rename(g, "poses", 0, "Shared");
  rename(g, "clips", 0, "Rest");
  assert.equal(g.transitions[0].to, "Base");
  assert.equal(g.initial, "Base");
  assert.deepEqual(g.groups[0], { name: "Base", initial: "Standing", members: ["Standing"] });
  assert.deepEqual(g.layout, { Standing: [32, 45], Base: [0, 12] });
  assert.equal(g.states[0].pose.name, "Shared");
  assert.equal(g.poses[0].pose.clip, "Rest");
  assert.equal(g.actions[0].segments[0].clip, "Rest");
  const solo = soloClip(g, 0);
  assert.deepEqual([solo.groups, solo.poses, solo.layout], [[], [], {}]);
});

test("montage transfer preserves used references, respects speed and rejects partial edits", () => {
  const g = fixture();
  g.clips[0].speed = -1.5;
  g.clips[1].speed = 3;
  g.clips[1].events.push({ name: "shot", socket: "Muzzle", time: 0.1, end: null, payload: {} });
  appendClip(g, crypto.randomUUID(), "Unused", 1);
  g.masks = [{ name:"Upper", branches:[{bone:"Spine",weight:1}] }];
  g.slots = [{ name:"Body", mask:null, additive:false },{ name:"Arms", mask:"Upper", additive:false }];
  g.sockets = ["Muzzle","Unused"].map(name => ({ name, bone:"Hand", translation:[0,0,0], rotation:[0,0,0,1] }));
  g.actions = [{ name:"Fire", slot:"Arms", blocks:["Body"], clip:"Idle", priority:1, fade_in:0, fade_out:0,
    cancel:[], sections:[{name:"late",time:1.5}], segments:[{name:"follow",clip:"Idle_2",blend:0.2,cancel:[[0,0.5]]}] }];
  assert.deepEqual(segmentsOf(g, g.actions[0]).map(p => p.start), [0, 2.5]);
  assert.equal(playbackTime(g, g.actions[0]), 3.75);
  assert.equal(playbackTime(g, g.actions[0], "follow"), 1.25);
  assert.equal(playbackTime(g, g.actions[0], "late"), 2.25);
  const text = JSON.stringify(exportMontage(g, 0));
  const dest = newGraph(g.skeleton);
  const imported = importMontage(dest, text, graph => assert.equal(graph.initial, "Idle"));
  assert.deepEqual(imported.actions, g.actions);
  assert.deepEqual(imported.slots, g.slots);
  assert.equal(imported.sockets.length, 1);
  assert.equal(imported.clips.length, 2);
  const again = importMontage(imported, text, () => {});
  assert.equal(again.actions[1].name, "Fire_2");
  assert.equal(again.clips.length, 2);
  imported.clips[1].speed = 1;
  assert.throws(() => importMontage(imported, text, () => {}), /同名/);
  assert.throws(() => importMontage(fixture(), text, () => {}), /骨架/);
  assert.throws(() => importMontage(dest, text, () => { throw Error("bad graph"); }), /bad graph/);
  assert.equal(dest.actions.length + dest.clips.length, 0);
});

test("pose graph references follow renames without changing link IDs", () => {
  const graph = fixture();
  graph.parameters.push({ name: "power", default: { float: 0.5 } });
  graph.slots.push({ name: "arm", mask: "upper", additive: false });
  graph.masks.push({ name: "upper", branches: [] });
  graph.pose_graph = { nodes: [
    { kind: "machine", id: "Idle", position: [0, 0] },
    { kind: "slot", id: "arm", slot: "arm", input: "Idle", position: [1, 0] },
    { kind: "clip", id: "upper", clip: "Idle", position: [1, 1] },
    { kind: "blend", id: "power", a: "arm", b: "upper", parameter: "power", alpha: 0, mask: "upper", position: [2, 0] },
    { kind: "output", id: "out", input: "power", position: [3, 0] },
  ] };
  rename(graph, "parameters", 0, "amount");
  rename(graph, "slots", 0, "action");
  rename(graph, "masks", 0, "torso");
  rename(graph, "clips", 0, "rest");
  const [,slot,clip,mix,out] = graph.pose_graph.nodes;
  assert.deepEqual([slot.slot, clip.clip, mix.mask, mix.parameter], ["action", "rest", "torso", "amount"]);
  assert.deepEqual([slot.input, mix.a, mix.b, out.input], ["Idle", "arm", "upper", "power"]);
  assert.equal(soloClip(graph, 0).pose_graph ?? null, null);
});

test("gait inputs track renamed parameters independently from bones and graph links", () => {
  const graph = fixture();
  graph.parameters.push({name:"stride", default:{float:1}}, {name:"yaw", default:{float:0}});
  const gait = {kind:"gait", id:"yaw", input:"stride", pelvis:"stride", spine:"yaw", legs:[],
    position:[50,50], stride:1, yaw:0, stride_parameter:"stride", yaw_parameter:"yaw"};
  graph.pose_graph = {nodes:[gait]};
  rename(graph, "parameters", 0, "length");
  rename(graph, "parameters", 1, "turn");
  assert.deepEqual([gait.stride_parameter, gait.yaw_parameter], ["length", "turn"]);
  assert.deepEqual([gait.input,gait.id,gait.pelvis,gait.spine], ["stride","yaw","stride","yaw"]);
});

test("timeline edits operate in range-relative seconds, preserve interval length and sort keys", () => {
  const clip = fixture().clips[0];
  clip.start = 2;
  const window = {time: 0.3, end: 0.8};
  assert.deepEqual(retime(window, 10, 1.75, "move"), {time: 1.25, end: 1.75});
  assert.deepEqual(retime(window, -0.6, 1.75, "move"), {time: 0, end: 0.5});
  assert.ok(retime(window, 0, 1.75, "end").end > window.time);
  assert.ok(retime(window, 1, 1.75, "start").time < window.end);
  assert.equal(retime({time: 0}, 8, clip.end - clip.start, "move").time, 1.75);
  assert.equal(duration({start:30.8, end:30.9}), Math.fround(Math.fround(30.9) - Math.fround(30.8)));
  const keys = [[0,1],[1,-2],[0.25,3]];
  assert.equal(sortTrack(keys, keys[2]), 1);
  assert.deepEqual(keys, [[0,1],[0.25,3],[1,-2]]);
});

test("preview overrides are typed and confined to the player, even after schema edits", () => {
  const graph = fixture();
  graph.parameters = [{name:"speed", default:{float:0}}, {name:"fire", default:{trigger:false}}];
  const inputs = previewInputs(graph, {speed:{int:1},fire:{trigger:true},stale:{bool:false}});
  assert.deepEqual(inputs, {speed:{float:0},fire:{trigger:true}});
  assert.deepEqual(graph.parameters[1].default, {trigger:false});
});

test("skeleton uses a geometry subasset even when creating from a model or embedded animation", () => {
  const parts = [
    {kind:"Mesh", uid:"hand", source_index:1, sub_name:"Glove"},
    {kind:"AnimationClip", uid:"run", source_index:0, sub_name:"Run"},
    {kind:"Mesh", uid:"body", source_index:0, sub_name:"Body"},
  ];
  assert.equal(geometryUid(parts, "model"), "body");
  assert.equal(geometryUid(parts, "run"), "body");
  assert.equal(geometryUid(parts, "hand"), "hand");
  assert.equal(geometryUid([], "model"), "");
});

test("multi-mesh preview loads all indexed parts, deduplicates clip assets and rejects late activation", async () => {
  const source = fixture();
  const other = crypto.randomUUID();
  const model = {uid:source.skeleton, animations:[], sub_assets:[
    {uid:other, kind:"Mesh", source_index:0}, {uid:source.skeleton, kind:"Mesh", source_index:2},
  ]};
  const loaded = new Set();
  let parts;
  const engine = {
    inspectModel: async () => model,
    activatePreview() {},
    loadPreviewAsset: async uid => {
      assert.ok(!loaded.has(uid));
      loaded.add(uid);
    },
    openRig(meshes) {
      assert.deepEqual(loaded, new Set([source.skeleton, other, source.clips[0].asset]));
      parts = meshes;
      return {joints:[],parts:[],root:null};
    },
  };
  await prepareRig(engine, source.skeleton, source.clips.map(c => c.asset), () => true);
  assert.deepEqual(parts, [[2,source.skeleton],[0,other]]);
  parts = undefined;
  loaded.clear();
  const pending = Promise.withResolvers();
  const late = prepareRig({...engine, inspectModel: () => pending.promise}, source.skeleton, [], () => false);
  pending.resolve(model);
  await late;
  assert.equal(parts, undefined);
});

test("a 31-clip preview leaves IPC capacity free and stops queuing work on a tab switch", async () => {
  const skeleton = crypto.randomUUID(), clips = Array.from({ length: 31 }, () => crypto.randomUUID());
  let inflight = 0, peak = 0, loads = 0, opens = 0;
  const bridge = {
    inspectModel: async () => ({ sub_assets: [] }),
    async loadPreviewAsset() {
      loads++;
      peak = Math.max(peak, ++inflight);
      await Promise.resolve();
      inflight--;
    },
    activatePreview() { opens++; },
    openRig() { return {}; },
  };
  await prepareRig(bridge, skeleton, clips, () => true);
  assert.ok(peak > 1 && peak <= 8);
  assert.equal(loads, 32);
  assert.equal(opens, 1);
  loads = 0;
  await prepareRig(bridge, skeleton, clips, () => loads === 0);
  assert.equal(loads, peak);
  assert.equal(opens, 1);
});

test("one drag undoes as one edit, concurrent edits survive save, and failed writes preserve the draft", async () => {
  const graph = fixture();
  const uid = graph.uid;
  const current = () => useGraphDocuments.getState()[uid];
  openGraph(graph, false);
  const drag = {};
  editGraph(uid, g => g.clips[0].end = 2, drag);
  editGraph(uid, g => g.clips[0].end = 1, drag);
  graphHistory(uid, "undo");
  assert.equal(current().source.clips[0].end, 3.75);
  graphHistory(uid, "redo");
  assert.equal(current().source.clips[0].end, 1);
  const writing = Promise.withResolvers();
  const saving = saveGraph(uid, {saveAnimationGraph: () => writing.promise});
  editGraph(uid, g => g.clips[0].end = 1.5);
  writing.resolve("assets/animations/" + uid + ".animgraph.json");
  await saving;
  assert.equal(current().saved.clips[0].end, 1);
  assert.equal(current().source.clips[0].end, 1.5);
  await assert.rejects(saveGraph(uid, {saveAnimationGraph: async () => { throw Error("版本冲突"); }}), /版本冲突/);
  assert.equal(current().source.clips[0].end, 1.5);
  graphHistory(uid, "undo");
  assert.equal(current().source, current().saved);
  closeGraph(uid);
  assert.equal(current(), undefined);
});

// Use the actual React shell, command serialization, project client, history
// and pointer capture. Only the runtime and project server are replaced here.
test("animation tab authors, persists and reopens a graph and inspects Play without opening a preview", async t => {
  const repo = fileURLToPath(new URL("../../", import.meta.url));
  const ui = resolve(repo, "engine/editor/ui");
  const dir = resolve(repo, "build/verification/animation-p15/workbench");
  await mkdir(dir, { recursive: true });
  const profile = await mkdtemp(resolve(dir, "edge-"));
  t.after(async () => {
    if (dirname(resolve(profile)) === dir) await rm(profile, {recursive:true, force:true, maxRetries:3});
  });
  const context = await chromium.launchPersistentContext(profile, {
    channel: process.env.FALX_BROWSER_CHANNEL || "msedge",
    headless: true, chromiumSandbox: true, viewport: {width: 1366, height: 800},
  });
  try {
    const page = context.pages()[0] || await context.newPage();
    page.setDefaultTimeout(4500);
    const errors = [];
    page.on("pageerror", e => errors.push(String(e)));
    const skeleton = crypto.randomUUID(), clip = crypto.randomUUID(), parent = crypto.randomUUID();
    const assets = [
      [parent, "Mesh", null], [skeleton, "Mesh", "Body"], [clip, "AnimationClip", "Idle"],
    ].map(([uid,kind,subName]) => ({
      uid, kind, subName, sourceFile:"assets/demo.glb", packagePath:"/assets/demo" + (subName ? "." + subName : ""),
      builtin:false, hasMeta:true, contentHash:"demo",
    }));
    const model = {
      uid:skeleton, source_file:"assets/demo.glb", animations:[["Idle", clip, 2]],
      sub_assets:[{uid:skeleton,kind:"Mesh",source_index:0,sub_name:"Body"}],
    };
    const files = {};
    const writes = [];
    await page.route("http://localhost/**", async route => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      if (path === "/") return route.fulfill({contentType:"text/html", body:'<!doctype html><div id="root"></div>'});
      if (path.endsWith("/inspect")) return route.fulfill({json:model});
      const reply = {project_id:"demo",revision:"v1",file_hashes:{},files,folders:{},versions:{},registry:assets};
      if (path === "/api/project/files") {
        const body = request.postDataJSON();
        writes.push(body);
        const [file, text] = Object.entries(body.writes)[0];
        const {uid} = JSON.parse(text);
        files[file] = text;
        if (!assets.some(a => a.uid === uid)) assets.push({
          uid,kind:"AnimationGraph",subName:null,builtin:false,hasMeta:false,contentHash:"graph",
          packagePath:"/" + file.replace(".animgraph.json",""),sourceFile:file,
        });
        Object.assign(reply, {ok:true,revision:"v2",file_hashes:{[file]:"graph-hash"},invalidated_uids:[uid]});
      }
      return route.fulfill({json:reply});
    });
    await page.goto("http://localhost/");
    const result = await build({
      stdin: {resolveDir: ui, loader:"tsx", contents: `
        import React from "react";
        import {createRoot} from "react-dom/client";
        import {App} from "./src/App";
        import {useEditorStore} from "./src/core/editorStore";
        import {ProjectClient} from "./src/core/projectStorage";
        import {useConsoleStore} from "./src/core/consoleStore";
        useConsoleStore.subscribe((s, before) => {
          if (s.unreadErrors > before.unreadErrors) throw Error(s.entries.at(-1).message);
        });
        import {EditorEngineBridge} from "./src/core/wasmBridge";
        import "./src/styles/tokens.css";
        import "./src/styles/components.css";
        import "./src/styles/workbench.css";
        import "./src/styles/properties.css";
        const loaded = new Set();
        const docs = {};
        let args, result, opened, lastFrame, playing = false;
        let assets = [];
        const runtime = {
          projectId:"demo", platform:"web", decoder:new TextDecoder(),
          exports:{editor_geometry:()=>new Float32Array(),editor_ack_save(){}},
          state:() => ({...useEditorStore.getState().snapshot, assets}),
          input:json => {args = JSON.parse(json);},
          output:() => new TextEncoder().encode(JSON.stringify(result)),
          assetStream:{preview:async uid => loaded.add(uid),sync(){}},
          call(name) {
            result = {};
            if (name === "editor_sync_backend") {
              assets = args.registry;
              Object.assign(docs,args.files,args.updated_files);
            }
            if (name === "editor_rig_open") {
              opened = args[0][1];
              result = {joints:[{name:"Hip",id:1,parent:null}],parts:[],root:1};
            }
            if (name === "editor_play_state") result = {active:playing,status:"playing",newLogs:[],newErrors:[]};
            if (name === "editor_animation_graph") {
              const {op,source,uid,time,parameters} = args;
              if (op === "read") result = JSON.parse(docs["assets/animations/"+uid+".animgraph.json"]);
              if (op === "write") result = {path:"assets/animations/"+source.uid+".animgraph.json", content:JSON.stringify(source)};
              if (op === "validate") result = {ok:true};
              if (op === "preview") {
                if (playing || source.skeleton !== opened || !loaded.has(opened) || source.clips.some(c => !loaded.has(c.asset)))
                  throw Error("preview outside the prepared rig");
                lastFrame = result = {
                  uid:source.uid,graph:{state:source.initial,leader:source.clips[0].name,parameters,phase:time/2,time,transition:null,marker:null},
                  samples:[{clip:0,time,slot:null,weight:1}],events:[],actions:{active:[],windows:[],markers:[]},
                  joints:[{name:"Hip",parent:null,position:[0,0,0]},{name:"Knee",parent:0,position:[0,-0.5,0.1]},
                    {name:"Foot",parent:1,position:[0,-1,0]}],
                  sockets:{},motion:{translation:[0,0,0],yaw:0}
                };
              }
              if (op === "inspect") result = [
                {entity:"1",name:"Alpha",graph:lastFrame.uid,snapshot:lastFrame,error:null},
                {entity:"2",name:"Beta",graph:lastFrame.uid,snapshot:null,error:"缺少绑定"},
              ];
            }
            return 0;
          },
          dispose(){},
        };
        EditorEngineBridge.prototype.init = async function(canvas) {
          this.engine = runtime;
          this.client = new ProjectClient(runtime,canvas,()=>{},()=>{});
          this.client.attachMap({name:"demo",read_only:false,project_id:"demo",revision:"v1",file_hashes:{}});
        };
        EditorEngineBridge.prototype.playStart = async () => {playing = true};
        createRoot(document.querySelector("#root")).render(<App/>);
      `},
      bundle:true, write:false, outdir:dir, alias:{"@":resolve(ui,"src")},
      define:{"process.env.NODE_ENV":'"production"'}, logLevel:"silent",
    });
    await page.addStyleTag({content:result.outputFiles.find(f => f.path.endsWith(".css")).text});
    await page.addScriptTag({content:result.outputFiles.find(f => f.path.endsWith(".js")).text});
    const click = name => page.getByRole("button",{name,exact:true}).click();
    const label = name => page.getByLabel(name,{exact:true});
    const text = name => page.getByText(name,{exact:true});
    try {
      await page.locator("#cb-new-btn").click();
      await page.locator("#cb-new-animation").click();
      await label("骨架网格").selectOption(skeleton);
      assert.equal(await label("骨架网格").locator("option[value='"+parent+"']").count(), 0);
      await text("assets/demo.glb · 1 个内嵌动作").waitFor();
      await click("添加片段");
      await text("100.0%").waitFor();
      await click("下一帧");
      await text("0.017 s").first().waitFor();
      await click("＋ 标记");
      const lane = page.locator('[data-lane="markers"] .ag-track');
      const rect = await lane.boundingBox();
      await lane.locator("button").hover();
      await page.mouse.down();
      await page.mouse.move(rect.x + rect.width * 0.5, rect.y + 12, {steps:6});
      await page.mouse.up();
      const moved = Number(await label("时间").inputValue());
      assert.ok(moved > 0.9 && moved < 1.1);
      await page.keyboard.press("Control+z");
      assert.ok(Number(await label("时间").inputValue()) < 0.03);
      await page.keyboard.press("Control+y");
      await click("＋ 区间");
      await label("事件载荷 JSON").fill('{"power":7}');
      await label("事件载荷 JSON").blur();
      await click("＋ 曲线");
      await label("数值").fill("0.6");
      await click("状态");
      await label("姿态类型").selectOption("blend2d");
      await page.locator(".ag-domain").click();
      await page.locator(".ag-bar").getByRole("button", { name: "撤销", exact: true }).click();
      await label("姿态类型").selectOption("blend1d");
      await page.locator(".ag-domain").click();
      await click("添加状态");
      await click("连接转移");
      await page.locator(".ag-nodes button").first().click();
      await click("＋ 条件");
      await label("比较").selectOption("gt");
      await click("设为入口");
      await click("预览循环");
      await click("播放预览");
      await page.waitForFunction(() => +document.querySelector('[aria-label="预览时间"]').value > 0.08);
      await click("暂停预览");
      await click("节点");
      const canvas = page.locator(".agn-canvas:visible");
      const cards = canvas.locator('.agn-node[data-kind="state"]');
      assert.equal(await cards.count(), 2);
      const drag = async (handle, target) => {
        await canvas.scrollIntoViewIfNeeded();
        const box = await handle.boundingBox();
        const x = box.x + box.width / 2, y = box.y + box.height / 2;
        await page.mouse.move(x, y);
        await page.mouse.down();
        await page.mouse.move(target ? target.x + target.width / 2 : x + 6,
          target ? target.y + target.height / 2 : y + 14, {steps: 5});
        await page.mouse.up();
      };
      const first = cards.first();
      const initial = await first.getAttribute("transform");
      await drag(first.locator("rect"));
      assert.notEqual(await first.getAttribute("transform"), initial);
      await drag(first.locator("[data-port=out]"), await cards.last().locator("rect").boundingBox());
      assert.equal(await canvas.locator(".agn-edge").count(), 2);
      await click("删除连线");
      assert.equal(await canvas.locator(".agn-edge").count(), 1);
      await click("放大画布");
      await page.getByRole("dialog", {name:"放大动画状态图"}).waitFor();
      await click("收起画布");
      await click("IK");
      await click("添加两骨 IK");
      await page.locator('.ag-ik-plot [data-handle="target"]').waitFor();
      await page.locator('.ag-ik-plot').click({ position: { x: 220, y: 101 } });
      await click("分层");
      await click("添加骨骼遮罩");
      await click("添加动作槽");
      await label("遮罩").selectOption("Mask");
      await click("挂点");
      await click("添加挂点");
      await click("动作");
      await click("添加动作");
      await click("＋ 分段");
      await click("＋ 取消窗");
      const visible = await page.locator('[data-lane="cancel"] .ag-window').evaluate(el =>
        el.getBoundingClientRect().bottom <= el.closest(".ag-tracks").getBoundingClientRect().bottom
      );
      assert.equal(visible, true);
      await click("添加蒙太奇片段");
      await label("段名").fill("Recover");
      await label("段名").blur();
      await label("混合秒").fill("0.15");
      await click("＋ 取消窗");
      assert.equal(await page.locator('[data-lane="cancel"] .ag-window').count(), 1);
      await click("从本段播放");
      await click("暂停预览");
      await page.setViewportSize({width:970,height:660});
      await click("诊断");
      await page.locator(".ag-monitor").waitFor();
      await click("诊断");
      await page.setViewportSize({width:1366,height:800});
      await click("校验");
      await text("编译校验通过").waitFor();
      await click("保存动画图");
      await page.locator("#animation-save:disabled").waitFor();
      const [path, json] = Object.entries(writes[0].writes)[0];
      const saved = JSON.parse(json);
      assert.equal(path, "assets/animations/" + saved.uid + ".animgraph.json");
      assert.equal(saved.skeleton, skeleton);
      assert.equal(saved.clips[0].asset, clip);
      assert.equal(saved.clips[0].end, 2);
      assert.equal(saved.clips[0].events[0].payload.power, 7);
      assert.equal(saved.clips[0].curves[0].keys[0][1], 0.6);
      assert.ok(Math.abs(saved.clips[0].markers[0].time - moved) < 0.0001);
      assert.equal(saved.slots[0].mask,"Mask");
      assert.equal(saved.sockets[0].bone,"Hip");
      assert.equal(saved.actions[0].sections.length,1);
      assert.equal(saved.actions[0].cancel.length,1);
      assert.equal(saved.actions[0].segments[0].name, "Recover");
      assert.equal(saved.actions[0].segments[0].blend, 0.15);
      assert.equal(saved.actions[0].segments[0].cancel.length, 1);
      assert.equal(saved.layout[saved.initial].length, 2);
      assert.equal(saved.ik[0].kind, "limb");
      assert.equal(saved.ik[0].tip, "Foot");
      assert.notDeepEqual(saved.ik[0].target, [0,-1,0]);
      assert.deepEqual(saved.parameters[0].default, {float:0});
      assert.equal(saved.states[0].pose.kind,"blend1d");
      assert.equal(saved.states[1].name,saved.initial);
      assert.equal(saved.transitions[0].from,saved.initial);
      assert.equal(saved.transitions[0].conditions[0].op,"gt");
      await page.locator(".editor-tab.active .tab-close").click();
      await page.locator("#cb-filter").selectOption("AnimationGraph");
      await page.locator('[data-kind="AnimationGraph"]').first().dblclick();
      await label("终点秒").waitFor();
      assert.equal(await label("终点秒").inputValue(), "2");
      await label("终点秒").fill("1.9");
      await page.keyboard.press("Control+s");
      await page.waitForFunction(() => document.querySelector("#saved-state")?.textContent === "已保存");
      await page.locator("#status", { hasText: "工程已保存" }).waitFor();
      assert.deepEqual(writes[1].base_hashes, {[path]:"graph-hash"});
      await click("运行场景");
      await page.locator("#animation-inspect").click();
      await label("选择动画实例").selectOption("2");
      await text("缺少绑定").waitFor();
      await click("暂停回看");
      await label("诊断历史").waitFor();
      // Track 4: switching back to the animation tab during Play preserves PIE in read-only Live Debug mode.
      await page.locator('[data-tab^="animation:"]').first().click();
      await page.getByLabel("LIVE PIE 实时调试").waitFor();
      await click("工具");
      await page.getByRole("tab", { name: "测试地形" }).waitFor();
      assert.deepEqual(errors, []);
    } catch (error) {
      throw Error([error, ...errors, (await page.locator("body").innerText()).slice(0,1600)].join("\n"));
    }
  } finally {
    await context.close();
  }
});
