import assert from "node:assert/strict";
import test from "node:test";
import { markPhase, sceneReadiness, useStreamProgressStore as store } from "./streamProgressStore.ts";

test("startup phases overlap, retain timings, and reset on reconnect", () => {
  markPhase("engine", "active", "WebGPU");
  markPhase("project", "active");
  markPhase("project", "done");
  markPhase("scene", "active");
  const { phases } = store.getState();
  assert.equal(phases.engine.detail, "WebGPU");
  assert.ok(phases.project.elapsed >= 0);
  assert.equal(phases.scene.elapsed, undefined);
  store.getState().reset();
  assert.deepEqual(store.getState().phases, {});
});

test("a first frame and ready assets cannot mask pending shaders or fallback", () => {
  const ready = { operation_ready: 3, operation_total: 3 };
  assert.equal(sceneReadiness(ready, false, null), "等待首帧");
  assert.equal(sceneReadiness(ready, true, { failed: false }), "等待 Shader");
  assert.equal(sceneReadiness(ready, true, { failed: true }), "沿用当前 Shader");
  assert.equal(sceneReadiness({ ...ready, operation_ready: 2 }, true, null), "准备中");
  assert.equal(sceneReadiness(ready, true, null), "当前操作就绪");
});
