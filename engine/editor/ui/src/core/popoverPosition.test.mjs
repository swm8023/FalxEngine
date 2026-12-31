import assert from "node:assert/strict";
import test from "node:test";
import { computePopoverPosition } from "./popoverPosition.ts";

test("computePopoverPosition flips vertically when bottom overflows and clamps horizontally", () => {
  const pos = computePopoverPosition({
    anchorRect: { left: 950, top: 650, right: 1000, bottom: 674, width: 50, height: 24 },
    popWidth: 240,
    popHeight: 180,
    viewportWidth: 1024,
    viewportHeight: 700,
    placement: "bottom-start",
    offset: 4,
    margin: 6,
  });

  // Flips above anchor (650 - 180 - 4 = 466)
  assert.equal(pos.top, 466);
  // Clamps horizontally inside right edge (1024 - 240 - 6 = 778)
  assert.equal(pos.left, 778);
});

test("computePopoverPosition supports right-edge context menu point clamping and matchAnchorWidth", () => {
  const ctx = computePopoverPosition({
    anchorRect: { left: 1200, top: 750, right: 1200, bottom: 750, width: 0, height: 0 },
    popWidth: 260,
    popHeight: 220,
    viewportWidth: 1280,
    viewportHeight: 800,
    placement: "bottom-start",
    offset: 0,
    margin: 6,
  });
  assert.equal(ctx.left, 1280 - 260 - 6);
  assert.equal(ctx.top, 750 - 220);

  const selectPos = computePopoverPosition({
    anchorRect: { left: 40, top: 100, right: 260, bottom: 124, width: 220, height: 24 },
    popWidth: 140,
    popHeight: 120,
    viewportWidth: 1280,
    viewportHeight: 800,
    placement: "bottom-start",
    offset: 4,
    margin: 6,
    matchAnchorWidth: true,
  });
  assert.equal(selectPos.left, 40);
  assert.equal(selectPos.top, 128);
  assert.equal(selectPos.minWidth, 220);
});
