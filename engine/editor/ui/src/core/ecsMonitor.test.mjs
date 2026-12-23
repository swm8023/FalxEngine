import test from "node:test";
import assert from "node:assert/strict";
import { stageTotal, storageStats, timingStats } from "./ecsMonitor.ts";

test("table capacities and inline sizes count only dense columns once", () => {
  const stats = storageStats({
    components: [
      { id: 1, name: "Position", bytes: 12, sparse: false },
      { id: 3, name: "Extra", bytes: 8, sparse: true },
    ],
    tables: [
      { id: 0, entities: 0, capacity: 4 },
      { id: 1, entities: 5, capacity: 8 },
    ],
    archetypes: [
      { id: 0, entities: 0, table: 0, components: [] },
      { id: 1, entities: 3, table: 1, components: [1, 3] },
      { id: 2, entities: 2, table: 1, components: [1] },
    ],
  });
  assert.equal(stats.capacity, 12);
  assert.deepEqual(stats.tables.map(t => t.free), [4, 3]);
  assert.deepEqual(stats.tables[1].archetypes, [1, 2]);
  assert.equal(stats.tables[1].rowBytes, 12);
  assert.deepEqual(stats.components.map(c => c.entities), [5, 3]);
});

test("timing statistics keep schedule order and distinguish missing, skipped and zero", () => {
  const frames = Array.from({ length: 21 }, (_, i) => ({
    id: i, stages: [5, 30, 2], systems: [i === 20 ? null : i, null, 0],
  }));
  const rows = timingStats({
    stages: ["animation", "Schedule::run", "transform"],
    systems: ["move", "skipped", "move", "unmeasured"],
    frames,
  }, 20);
  assert.equal(stageTotal(frames[19]), 37);
  assert.deepEqual(rows.map(r => r.order), ["1", "2", "2.1", "2.2", "2.3", "2.4", "3"]);
  assert.equal(rows[2].runs, 20);
  assert.equal(rows[2].current, null);
  assert.equal(rows[2].mean, 9.5);
  assert.equal(rows[2].p95, 18);
  assert.equal(rows[2].peak, 19);
  assert.equal(rows[2].peakIndex, 19);
  assert.equal(rows[3].mean, undefined);
  assert.equal(rows[3].peakIndex, -1);
  assert.equal(rows[4].mean, 0);
  assert.equal(rows[4].runs, 21);
  assert.equal(rows[5].current, undefined);
});
