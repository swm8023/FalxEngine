import { test } from "node:test";
import assert from "node:assert/strict";
import { WorldHierarchy, focusPose } from "./worldHierarchy.ts";
import { MapClient, requestMap } from "./mapClient.ts";

test("Map reads, Cook and saves bypass cache, and writes never auto-replay", async t => {
  const signal = new AbortController().signal;
  const calls = [];
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(options.cache, "no-store");
    assert.equal(options.credentials, "same-origin");
    calls.push(options.method);
    return options.method === "PUT" ? new Response("lost", {status:503}) : new Response("ok");
  });
  for (const method of ["GET","POST"]) {
    const output = await requestMap({method,path:"/api/project/map",body:{}},signal,assert.fail);
    assert.equal(new TextDecoder().decode(output),"ok");
  }
  await assert.rejects(requestMap({method:"PUT",path:"/api/project/map",body:{}},signal,assert.fail),/503/);
  assert.deepEqual(calls,["GET","POST","PUT"]);
});

test("single Cell opens a Map, saves sparse edits and requests a Play cook", async t => {
  const calls = [];
  const queue = [];
  let input, output, ready = false, dirty = false, play = false, revision = "a";
  const engine = {
    attached:true, assetStream:{sync(){}}, decoder:new TextDecoder(),
    input(data) { input = typeof data === "string" ? JSON.parse(data) : data; },
    output() { return new TextEncoder().encode(JSON.stringify(output)); },
    call(name) {
      if (name === "editor_map_open") {
        assert.equal(input.editor_startup_scene,"scene");
        queue.push({ticket:1,method:"POST",path:"/api/project/map",body:{purpose:"edit"}});
      } else if (name === "editor_map_reply") {
        ready = true;
        play = input[0] === 2;
      } else if (name === "editor_play_stop") play=false;
      else if (name === "editor_map_command") {
        switch (input.op) {
          case "status":
            if (!ready) throw Error("no Map session");
            output = {dirty,revision,map:"scene",play}; break;
          case "next": output = queue.shift() ?? null; break;
          case "rebase": revision=input.revision; break;
          case "save": output = {ticket:11,method:"PUT",path:"/api/project/map",body:{revision}}; break;
          case "saved": revision=input.reply.revision; dirty=false; output={}; break;
          default: assert.fail(input.op);
        }
      } else assert.equal(name,"editor_pending_scene_deps");
    },
  };
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(url,"/api/project/map");
    const body = JSON.parse(options.body);
    calls.push(body.purpose ?? options.method);
    if (options.method === "PUT") {
      assert.equal(body.revision, "b");
      return Response.json({revision:"c"});
    }
    return new Response(new Uint8Array([body.purpose === "play" ? 2 : 1]));
  });
  const maps = new MapClient(engine,{project_id:"p",revision,editor_startup_scene:"scene"},assert.fail);
  t.after(() => maps.dispose());
  await maps.open();
  dirty = true;
  await assert.rejects(maps.open("next", false), /先保存/);
  maps.rebase("b");
  await maps.save();
  assert.equal(maps.status().revision,"c");
  queue.push({ticket:2,method:"POST",path:"/api/project/map",body:{purpose:"play"}});
  await maps.startPlay(new AbortController().signal);
  assert.equal(maps.status().play,true);
  maps.stopPlay();
  assert.deepEqual(calls,["edit","PUT","play"]);
});

test("selected component projection ignores the nested instance and stale source order", () => {
  const maps = new MapClient({}, {entry_scene:"main"},assert.fail);
  const h = maps.tree;
  h.subscribe(1);
  const item = {...row("live",[3]), name:"changed", order:30, source_parent:null};
  h.apply(page(1,1,[item,{...row("sibling",[8]),order:10},row("nested",[3,5])],true));
  h.index("a",[{id:3,order:1,name:"old",parent:8}]);
  h.select("3");
  const components = {"falx.mesh_renderer":{mesh:"model",material_overrides:[]}};
  const current = {row:item,components,transform:{translation:[0,0,0],rotation:[0,0,0],scale:[1,1,1]}};
  maps.selected = current;
  assert.equal(maps.selectedEntity.mesh_renderer.mesh, "model");
  assert.equal(maps.selectedEntity.name, "changed");
  assert.deepEqual(h.window(0,2).map(r=>r.node.key),["8","3"]);
  h.select("3/5");
  assert.equal(maps.selectedEntity,undefined);
  maps.selected = {...current,row:row("nested",[3,5])};
  assert.equal(maps.selectedEntity,undefined);
});

test("collapse, search and reparent update the visible window", () => {
  const h = new WorldHierarchy();
  h.subscribe(4);
  h.apply(page(4,1,[row("a",[1]),row("b",[2],"a"),row("c",[3],"b"),row("d",[4])],true));
  assert.equal(h.window(2,1)[0].depth,2);
  h.toggle("1");
  assert.equal(h.count(),2);
  assert.equal(h.window(0,1,"c")[0].node.key,"3");
  h.apply(page(4,2,[row("b",[2],"d")]));
  assert.equal(h.count(),4);
  assert.deepEqual(h.window(1,3).map(r=>r.node.key),["4","2","3"]);
});

const row = (entity, path, parent = null) => ({ entity, path, parent, name: entity, order: 0 });
const page = (world, sequence, rows, snapshot = false, removed = [], version = "a", instance = world) =>
  ({ cursor: { world, instance, version, sequence }, rows, snapshot, removed });

test("Play sibling ranks survive reorder, reparent and old owner removal", () => {
  const h = new WorldHierarchy();
  h.subscribe(4);
  const a = row("a", [9], "p");
  const b = row("b", [2], "p");
  const keys = () => h.window(0, 10).map(r => r.node.key);
  h.apply(page(4, 1, [row("p", [1]), row("q", [7]), {...b, order:1}, a], true));
  assert.deepEqual(keys(), ["1", "9", "2", "7"]);
  h.apply(page(4, 2, [{...a, order:1}, b]));
  assert.deepEqual(keys(), ["1", "2", "9", "7"]);
  h.apply(page(4, 3, [{...a, parent:"q"}], false, ["p", "b"]));
  assert.deepEqual(keys(), ["7", "9"]);
  assert.equal(h.get("9").parent, "7");
});

test("paused Play, dynamic parents, repeated placements, gaps and late worlds", () => {
  const h = new WorldHierarchy();
  h.subscribe(4);
  const first = row("100000000000000001", [5, 2]);
  const second = row("100000000000000002", [7, 2]);
  h.apply(page(4, 1, [first, second], true));
  assert.equal(h.size, 2);
  h.apply(page(4, 2, [row("dynamic", null, first.entity)]));
  h.apply(page(4, 3, [{...row("dynamic", null, second.entity), name:"renamed"}]));
  assert.equal(h.get("@dynamic").parent, "7/2");
  assert.equal(h.get("@dynamic").name, "renamed");
  h.apply(page(4, 4, [], false, ["dynamic"]));
  assert.equal(h.size, 2);
  h.apply(page(4, 6, []));
  assert.equal(h.cursor, null);
  h.apply(page(4, 7, [second], true));
  assert.equal(h.size, 1);
  h.apply(page(4, 8, [], false, [], "b"));
  assert.equal(h.cursor, null);
  h.apply(page(4, 1, [first], true, [], "b", 8));
  h.apply(page(4, 9, [second], true));
  assert.equal(h.cursor.instance, 8);
  h.subscribe(1);
  h.apply(page(4, 10, [second], true));
  assert.equal(h.size, 0);
  h.unsubscribe();
  h.apply(page(1, 1, [second], true));
  assert.equal(h.size, 0);
});

test("cold selection survives remount and stop, focus uses the index only", () => {
  const h = new WorldHierarchy();
  h.subscribe(1);
  h.apply(page(1, 1, [], true));
  h.index("a", [{id:12, name:"CentralTower_Detail", parent:null, order:0, bounds:[[40,0,20],[60,30,40]], cell:"far"}]);
  h.select("12");
  assert.equal(h.selected.live, undefined);
  assert.deepEqual(focusPose(h.selected.bounds,[0,0,1],[0,0,0]).target,[50,15,30]);
  h.apply(page(1, 2, [row("resident",[12])]));
  assert.equal(h.selected.live.entity, "resident");
  h.apply(page(1, 3, [], false, ["resident"]));
  assert.equal(h.selected.live, undefined);
  h.subscribe(4);
  h.apply(page(4, 1, [row("player", null)], true));
  h.select("@player");
  h.subscribe(1);
  h.apply(page(1, 4, [row("returned",[12])], true));
  assert.equal(h.selected.live.entity, "returned");
});

test("deletion hides the cold index row until undo restores it", () => {
  const h = new WorldHierarchy();
  h.subscribe(1);
  h.apply(page(1,1,[row("live",[9])],true));
  h.apply({...page(1,2,[],false,["live"]),deleted:[9]});
  h.index("a",[{id:9,parent:null,name:"cold",order:2}]);
  assert.equal(h.get("9"),undefined);
  h.apply(page(1,3,[row("restored",[9])]));
  assert.equal(h.get("9").name,"restored");
  h.apply(page(1,4,[],false,["restored"]));
  assert.equal(h.get("9").name,"cold");
});

test("100k rows, one rename, bounded visible slice", () => {
  const h = new WorldHierarchy();
  h.subscribe(4);
  const initial = page(4, 1, Array.from({length:100000},(_,i)=>({...row(String(i),[i+1]),order:i})), true);
  const delta = page(4, 2, [{...initial.rows[90000],name:"renamed"}]);
  const t = performance.now();
  h.apply(initial);
  const a = performance.now();
  h.apply(delta);
  const b = performance.now();
  assert.equal(h.window(90000,32)[0].node.name,"renamed");
  assert.equal(h.window(90000,32).length,32);
  console.log({ snapshotBytes: JSON.stringify(initial).length, deltaBytes: JSON.stringify(delta).length, snapshotMs:a-t, deltaMs:b-a });
});
