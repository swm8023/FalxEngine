import assert from "node:assert/strict";
import test from "node:test";
import { bakedLightBounds } from "./bakedLightGuide.ts";

test("a compact baked light occluder uses the same defaults as the runtime", () => {
  assert.deepEqual(bakedLightBounds({}), {
    outer: { min: [-1, -1, -1], max: [1, 1, 1] },
    core: { min: [-.9, -.9, -.9], max: [.9, .9, .9] },
  });
  const box = bakedLightBounds({ half_extents: [2, 3, 4], feather_min: [0, 1, 2] });
  assert.deepEqual(box.core, { min: [-2, -2, -2], max: [1.9, 2.9, 3.9] });
});

test("inward distances are independent on all six local faces", () => {
  const box = bakedLightBounds({
    half_extents: [2, .5, 1], feather_min: [.25, 0, .75], feather_max: [.5, .125, 0],
  });
  assert.deepEqual(box.outer, { min: [-2, -.5, -1], max: [2, .5, 1] });
  assert.deepEqual(box.core, { min: [-1.75, -.5, -.25], max: [1.5, .375, 1] });
});

test("hard edges and touching or overlapping feathers keep only the outer wireframe", () => {
  for (const fields of [
    { feather_min: [0, 0, 0], feather_max: [0, 0, 0] },
    { feather_min: [0, .75, 0], feather_max: [.5, 1.25, 0] },
    { feather_min: [0, 0, 2.1] },
    { half_extents: [.45, 1, 1], feather_min: [.3, 0, 0], feather_max: [.6, 0, 0] },
  ]) {
    assert.equal(bakedLightBounds(fields).core, null);
  }
});

test("malformed occluder dimensions do not create misleading guides", () => {
  for (const fields of [
    { half_extents: [1, 0, 1] }, { half_extents: [1, 2] }, { feather_min: [-1, 0, 0] },
    { feather_max: [0, Infinity, 0] }, { feather_max: [0, 0, "1"] },
  ]) {
    assert.equal(bakedLightBounds(fields), null);
  }
});
