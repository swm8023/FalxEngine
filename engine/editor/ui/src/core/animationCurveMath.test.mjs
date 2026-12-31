import assert from "node:assert/strict";
import test from "node:test";
import {
  bakeCurveToLinearKeys,
  evalEditableCurve,
  linearKeysToEditable,
  snapToGrid,
  triangulateBlend2D,
} from "./animationCurveMath.ts";

function triArea2(a, b, c) {
  return (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
}

function inStrictCircumcircle(a, b, c, p) {
  const adx = a.x - p.x;
  const ady = a.y - p.y;
  const bdx = b.x - p.x;
  const bdy = b.y - p.y;
  const cdx = c.x - p.x;
  const cdy = c.y - p.y;
  const det =
    (adx * adx + ady * ady) * (bdx * cdy - bdy * cdx) -
    (bdx * bdx + bdy * bdy) * (adx * cdy - ady * cdx) +
    (cdx * cdx + cdy * cdy) * (adx * bdy - ady * bdx);
  return det > 1e-9;
}

function evalLinearPairs(pairs, t) {
  if (!pairs.length) return 0;
  if (t <= pairs[0][0]) return pairs[0][1];
  if (t >= pairs[pairs.length - 1][0]) return pairs[pairs.length - 1][1];
  for (let i = 0; i < pairs.length - 1; i++) {
    const a = pairs[i];
    const b = pairs[i + 1];
    if (t >= a[0] && t <= b[0]) {
      const dt = b[0] - a[0];
      if (dt <= 0) return a[1];
      return a[1] + ((t - a[0]) / dt) * (b[1] - a[1]);
    }
  }
  return pairs[pairs.length - 1][1];
}

test("triangulateBlend2D handles <3 points, duplicates, and collinear sets", () => {
  assert.deepEqual(triangulateBlend2D([]), []);
  assert.deepEqual(triangulateBlend2D([{ x: 0, y: 0, clip: "idle" }]), []);
  assert.deepEqual(
    triangulateBlend2D([
      { x: 0, y: 0, clip: "idle" },
      { x: 1, y: 0, clip: "walk" },
    ]),
    []
  );
  // Horizontal collinear
  assert.deepEqual(
    triangulateBlend2D([
      { x: -1, y: 0, clip: "a" },
      { x: 0, y: 0, clip: "b" },
      { x: 2, y: 0, clip: "c" },
    ]),
    []
  );
  // Diagonal collinear
  assert.deepEqual(
    triangulateBlend2D([
      { x: 0, y: 0, clip: "a" },
      { x: 1.5, y: 3, clip: "b" },
      { x: 3, y: 6, clip: "c" },
      { x: -2, y: -4, clip: "d" },
    ]),
    []
  );
  // Duplicate points leaving only 2 unique locations
  assert.deepEqual(
    triangulateBlend2D([
      { x: 0, y: 0, clip: "a" },
      { x: 0, y: 0, clip: "b" },
      { x: 1, y: 1, clip: "c" },
    ]),
    []
  );
});

test("triangulateBlend2D produces 2 valid non-overlapping CCW triangles for a square", () => {
  const samples = [
    { x: 0, y: 0, clip: "bl" },
    { x: 1, y: 0, clip: "br" },
    { x: 1, y: 1, clip: "tr" },
    { x: 0, y: 1, clip: "tl" },
  ];
  const tris = triangulateBlend2D(samples);
  assert.equal(tris.length, 2);

  let totalArea = 0;
  for (const [a, b, c] of tris) {
    assert.equal(new Set([a, b, c]).size, 3);
    const area2 = triArea2(samples[a], samples[b], samples[c]);
    assert.ok(area2 > 0, `Triangle [${a},${b},${c}] must be CCW with positive area`);
    totalArea += area2 * 0.5;
    for (let i = 0; i < samples.length; i++) {
      if (i === a || i === b || i === c) continue;
      assert.equal(
        inStrictCircumcircle(samples[a], samples[b], samples[c], samples[i]),
        false,
        "Delaunay empty-circumcircle property violated"
      );
    }
  }
  assert.ok(Math.abs(totalArea - 1.0) < 1e-9, `Expected area 1.0, got ${totalArea}`);
});

test("triangulateBlend2D produces 4 valid Delaunay triangles for a 5-point diamond", () => {
  const samples = [
    { x: 0, y: 0, clip: "idle" },
    { x: 1, y: 0, clip: "right" },
    { x: 0, y: 1, clip: "forward" },
    { x: -1, y: 0, clip: "left" },
    { x: 0, y: -1, clip: "back" },
  ];
  const tris = triangulateBlend2D(samples);
  assert.equal(tris.length, 4);

  let totalArea = 0;
  for (const [a, b, c] of tris) {
    assert.ok([a, b, c].includes(0), "Center point (index 0) should belong to all 4 diamond triangles");
    const area2 = triArea2(samples[a], samples[b], samples[c]);
    assert.ok(area2 > 0, "Each triangle must have positive CCW area");
    totalArea += area2 * 0.5;
    for (let i = 0; i < samples.length; i++) {
      if (i === a || i === b || i === c) continue;
      assert.equal(
        inStrictCircumcircle(samples[a], samples[b], samples[c], samples[i]),
        false,
        "Diamond triangulation violated Delaunay condition"
      );
    }
  }
  assert.ok(Math.abs(totalArea - 2.0) < 1e-9, `Expected diamond area 2.0, got ${totalArea}`);
});

test("triangulateBlend2D handles 3x3 regular grid with collinear hull edges", () => {
  const samples = [];
  for (let y = -1; y <= 1; y++) {
    for (let x = -1; x <= 1; x++) {
      samples.push({ x, y, clip: `c_${x}_${y}` });
    }
  }
  const tris = triangulateBlend2D(samples);
  assert.equal(tris.length, 8);
  const totalArea = tris.reduce(
    (sum, [a, b, c]) => sum + triArea2(samples[a], samples[b], samples[c]) * 0.5,
    0
  );
  assert.ok(Math.abs(totalArea - 4.0) < 1e-9, `Expected 3x3 grid area 4.0, got ${totalArea}`);
});

test("triangulateBlend2D handles cocircular hexagon and large-offset triangles", () => {
  const hex = Array.from({ length: 6 }, (_, i) => ({
    x: Math.cos((i * Math.PI) / 3),
    y: Math.sin((i * Math.PI) / 3),
    clip: `h${i}`,
  }));
  const hexTris = triangulateBlend2D(hex);
  assert.equal(hexTris.length, 4);
  const hexArea = hexTris.reduce(
    (sum, [a, b, c]) => sum + triArea2(hex[a], hex[b], hex[c]) * 0.5,
    0
  );
  const expectedHexArea = (3 * Math.sqrt(3)) / 2;
  assert.ok(Math.abs(hexArea - expectedHexArea) < 1e-9);

  // Offset coordinates preserving original indices
  const offset = [
    { x: 102, y: -50, clip: "b" },
    { x: 100, y: -50, clip: "a" },
    { x: 101, y: -48, clip: "c" },
  ];
  const offsetTris = triangulateBlend2D(offset);
  assert.equal(offsetTris.length, 1);
  assert.equal(new Set(offsetTris[0]).size, 3);
  assert.ok(triArea2(offset[offsetTris[0][0]], offset[offsetTris[0][1]], offset[offsetTris[0][2]]) > 0);
});

test("evalEditableCurve accurately evaluates Linear, Step, Bezier, and clamps endpoints", () => {
  assert.equal(evalEditableCurve([], 0.5), 0);
  assert.equal(evalEditableCurve([{ time: 0.2, value: 3.5 }], 0.9), 3.5);

  // Linear + clamping
  const linear = [
    { time: 0.5, value: 2, interp: "linear" },
    { time: 1.5, value: 6, interp: "linear" },
  ];
  assert.equal(evalEditableCurve(linear, 0.0), 2);
  assert.equal(evalEditableCurve(linear, 2.0), 6);
  assert.ok(Math.abs(evalEditableCurve(linear, 1.0) - 4) < 1e-9);
  assert.ok(Math.abs(evalEditableCurve(linear, 0.75) - 3) < 1e-9);

  // Step
  const stepCurve = [
    { time: 0, value: 0.2, interp: "step" },
    { time: 1, value: 0.9, interp: "step" },
    { time: 2, value: 0.4, interp: "step" },
  ];
  assert.equal(evalEditableCurve(stepCurve, 0), 0.2);
  assert.equal(evalEditableCurve(stepCurve, 0.999), 0.2);
  assert.equal(evalEditableCurve(stepCurve, 1.0), 0.9);
  assert.equal(evalEditableCurve(stepCurve, 1.5), 0.9);
  assert.equal(evalEditableCurve(stepCurve, 2.0), 0.4);

  // Bezier with default smoothstep S-curve tangents
  const smoothBezier = [
    { time: 0, value: 0, interp: "bezier" },
    { time: 1, value: 1, interp: "bezier" },
  ];
  assert.equal(evalEditableCurve(smoothBezier, 0), 0);
  assert.equal(evalEditableCurve(smoothBezier, 1), 1);
  assert.ok(Math.abs(evalEditableCurve(smoothBezier, 0.5) - 0.5) < 1e-7);
  // At t=0.25, smoothstep = 3*(0.25^2) - 2*(0.25^3) = 0.15625
  assert.ok(Math.abs(evalEditableCurve(smoothBezier, 0.25) - 0.15625) < 1e-6);

  // Bezier with explicit asymmetric handles & overshoot
  const overshoot = [
    { time: 0, value: 0, outTangent: [0.25, 1.5], interp: "bezier" },
    { time: 1, value: 1, inTangent: [-0.25, 0.5], interp: "bezier" },
  ];
  const midVal = evalEditableCurve(overshoot, 0.5);
  assert.ok(midVal > 1.0, `Expected overshoot > 1.0 at t=0.5, got ${midVal}`);
});

test("bakeCurveToLinearKeys & linearKeysToEditable round-trip linear, step, and bezier curves accurately", () => {
  // Lossless linear round-trip
  const origLinear = [
    [0, 0],
    [0.35, 0.75],
    [0.8, 0.2],
    [1.2, 1.0],
  ];
  const roundTripped = bakeCurveToLinearKeys(linearKeysToEditable(origLinear));
  assert.deepEqual(roundTripped, origLinear);

  // Step baking matches step evaluation away from the sharp edge
  const stepKeys = [
    { time: 0, value: 0, interp: "step" },
    { time: 1, value: 1, interp: "step" },
    { time: 2, value: -0.5, interp: "step" },
  ];
  const bakedStep = bakeCurveToLinearKeys(stepKeys);
  assert.ok(bakedStep.length >= 5, "Step baking should insert corner points");
  for (let i = 1; i < bakedStep.length; i++) {
    assert.ok(bakedStep[i][0] > bakedStep[i - 1][0], "Baked step timestamps must be strictly increasing");
  }
  assert.ok(Math.abs(evalLinearPairs(bakedStep, 0.5) - 0) < 1e-6);
  assert.ok(Math.abs(evalLinearPairs(bakedStep, 0.99) - 0) < 1e-6);
  assert.ok(Math.abs(evalLinearPairs(bakedStep, 1.0) - 1) < 1e-6);
  assert.ok(Math.abs(evalLinearPairs(bakedStep, 1.99) - 1) < 1e-6);
  assert.ok(Math.abs(evalLinearPairs(bakedStep, 2.0) - -0.5) < 1e-6);

  // Bezier baking stays tight to analytic evaluation
  const bezierKeys = [
    { time: 0, value: 0, outTangent: [0.3, 1.2], interp: "bezier" },
    { time: 1, value: 0.4, inTangent: [-0.25, -0.6], outTangent: [0.35, 0.8], interp: "bezier" },
    { time: 2, value: 1.0, inTangent: [-0.3, 0], interp: "linear" },
  ];
  const bakedBezier = bakeCurveToLinearKeys(bezierKeys, 16);
  assert.deepEqual(bakedBezier[0], [0, 0]);
  assert.deepEqual(bakedBezier[bakedBezier.length - 1], [2, 1.0]);
  for (let i = 1; i < bakedBezier.length; i++) {
    assert.ok(bakedBezier[i][0] > bakedBezier[i - 1][0], "Baked Bezier timestamps must be strictly increasing");
  }
  let maxErr = 0;
  for (let s = 0; s <= 200; s++) {
    const t = (s / 200) * 2;
    const expected = evalEditableCurve(bezierKeys, t);
    const actual = evalLinearPairs(bakedBezier, t);
    maxErr = Math.max(maxErr, Math.abs(expected - actual));
  }
  assert.ok(maxErr < 0.005, `Baked Bezier max error ${maxErr} exceeded 0.005`);
});

test("snapToGrid snaps cleanly without floating-point artifacts", () => {
  assert.equal(snapToGrid(0.34, 0.1), 0.3);
  assert.equal(snapToGrid(0.36, 0.1), 0.4);
  assert.equal(snapToGrid(0.37, 0.25), 0.25);
  assert.equal(snapToGrid(0.38, 0.25), 0.5);
  assert.equal(snapToGrid(-0.26, 0.5), -0.5);
  assert.equal(snapToGrid(-0.02, 0.1), 0);
  assert.equal(Object.is(snapToGrid(-0.02, 0.1), -0), false);
  assert.equal(snapToGrid(1.2345, 0), 1.2345);
  assert.equal(snapToGrid(1.2345, -0.5), 1.2345);
});
