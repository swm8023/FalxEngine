import { test } from "node:test";
import assert from "node:assert/strict";
import { WorldHierarchy, focusPose } from "./worldHierarchy.ts";

const row = (entity, path, parent = null) => ({ entity, path, parent, name: entity, order: 0 });
const page = (world, sequence, rows, snapshot = false, removed = [], version = "a", instance = world) =>
  ({ cursor: { world, instance, version, sequence }, rows, snapshot, removed });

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
