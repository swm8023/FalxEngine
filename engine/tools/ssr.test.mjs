import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { compileFunction, createContext } from "node:vm";

// Run the production WESL arithmetic on the CPU. Up to the final min(x, y),
// the two UV lanes are independent and vec2<f32> constructors are splats.
// Supply the two ray endpoints on either side of the depth refinement loop.
function loadConfidence() {
  const source = readFileSync(new URL("../assets/shaders/system/post_ssr.wesl", import.meta.url), "utf8");
  const start = source.indexOf("fn screen_reflection(");
  assert.ok(start >= 0, "post_ssr.wesl must define screen_reflection");
  const fn = source.slice(start, source.indexOf("\n}", start));
  function section(from, to) {
    const first = fn.indexOf(from);
    const last = fn.indexOf(to, first + from.length);
    assert.ok(first >= 0 && last > first, "Missing SSR section at " + from);
    return fn.slice(first, last);
  }

  // Choose the first coarse sample as a depth hit and retain its bounds
  // check. For an invalid lane, returning zero also rejects the final UV.
  // All non-edge confidence factors are one for this valid smooth surface.
  const body = `
    "use strict";
    const {min, max, abs} = Math;
    const any = x => x, splat = x => x;
    const saturate = x => Math.max(0, min(1, x));
    const mix = (a, b, t) => a + (b - a) * t;
    function smoothstep(a, b, x) {
      const t = saturate((x - a) / (b - a));
      return t * t * (3 - 2 * t);
    }
    const miss = 0, fade = 1, low = 0, high = 1, reach = 5, roughness = 0.1, bias = 0.002;
    const end_t = end ?? reach;
    function axis(i) {
      const dimensions = size[i], mv = {xy: hit[i] - history[i]};
      const c0 = {w: 1}, near = .01, uv0 = endpoint[i], found = true;
      ${section("if (c0.w", "let first =")}
      let uv = uv0;
      ${section("if (!found)", "for (")}
      uv = hit[i];
      ${section("let old_uv", "if (mv.w")}
      return edge;
    }
    const edge = {x: axis(0), y: axis(1)}, mv = {w: valid, z: projectedDepth ?? 1};
    ${section("if (mv.w", "let previous")}
    const previous = {a: historyDepth ?? 1};
    ${section("let error =", "let confidence")}
    ${section("let confidence", "let radius")}
    return confidence;
  `;
  return compileFunction(body.replaceAll("vec2<f32>", "splat"), [
    "hit", "history", "endpoint", "size", "valid", "end", "projectedDepth", "historyDepth",
  ], {
    parsingContext: createContext({}, { codeGeneration: { strings: false, wasm: false } }),
  });
}

const run = loadConfidence();
const band = 0.048;
const sizes = [[320, 180], [1280, 720], [1920, 1080], [3840, 2160], [541, 1081]];
const borders = [u => [u, .5], u => [1 - u, .5], v => [.5, v], v => [.5, 1 - v]];

function close(value, expected) {
  assert.ok(Math.abs(value - expected) < 1e-6, value + " should be " + expected);
}

test("SSR keeps the full interior and the original stationary edge ramp on all four borders", () => {
  for (const size of sizes) {
    for (const uv of borders) {
      for (const t of [0, .001, .25, .5, .75, .999, 1]) {
        const hit = uv(t * band);
        close(run(hit, hit, uv(.00001), size, 1), t * t * (3 - 2 * t));
      }
      for (const d of [band, band + .00001, .1, .4]) {
        close(run(uv(d), uv(.5), uv(.00001), size, 1), 1);
      }
      close(run(uv(.5), uv(.5), uv(.5), size, 0), 0);
    }
  }
});

test("SSR requires both current and reprojected coverage, including opposite corners", () => {
  const size = [1920, 1080];
  for (const uv of borders) {
    for (const d of [-.02, 0, .00001, band / 4, band / 2, band]) {
      const t = Math.max(0, d / band);
      const expected = t * t * (3 - 2 * t);
      close(run(uv(d), uv(.2), uv(.3), size, 1), expected);
      close(run(uv(.2), uv(d), uv(.00001), size, 1), expected);
    }
  }
  // X moves outward while Y moves inward. The Y endpoint must not
  // borrow X velocity or hide the smaller historical Y margin.
  close(run([.03, .96], [.1, .988], [.04, .9999], size, 1), .15625);
  close(run([.988, .03], [.1, .976], [.97, .0001], size, 1), .15625);
  close(run([.98, .02], [.02, .98], [.9999, .0001], size, 1),
    run([.98, .02], [.98, .02], [.98, .02], size, 1));
});

test("SSR rejects invalid clip depth and fades mismatched history in view space", () => {
  const at = (z, old) => run([.45, .6], [.57, .32], [.4, .5], [541, 1081], 1, 5, z, old);
  for (const z of [.125, 1, 35]) {
    close(at(z, z), 1);
    for (const sign of [-1, 1]) {
      close(at(z, z * (1 + sign * .008)), 1);
      close(at(z, z * (1 + sign * .029)), .5);
      close(at(z, z * (1 + sign * .051)), 0);
    }
  }
  close(at(0, 0), 0);
  close(at(-1, -1), 0);
});

test("SSR clipped endpoints leave the refined ramp intact and blend into normal strides", () => {
  for (const uv of borders) {
    const at = remaining => run(uv(.024), uv(.1), uv(.0001), [1920, 1080], 1, 1 + remaining);
    close(at(0), .5);
    close(at(1), at(2));
    let last = at(0);
    for (let i = 1; i <= 128; ++i) {
      const next = at(i / 128);
      assert.ok(next <= last && last - next < .005);
      last = next;
    }
    assert.ok(last > 0 && last < .5);
  }
});

test("SSR coarse-hit correction follows outward motion in pixels on the moving axis only", () => {
  for (const size of sizes) {
    for (const [i, uv] of borders.entries()) {
      const hit = band / 2;
      const extent = i < 2 ? size[0] : size[1];
      const at = pixels => run(uv(hit), uv(hit + pixels / extent), uv(.001), size, 1);
      for (const pixels of [0, .25, .999, 1]) close(at(pixels), .5);
      assert.ok(.5 > at(1.5) && at(1.5) > at(2) && at(2) > 0);
      close(at(2), at(4));
      close(at(1.000001), at(1));
      close(at(1.999999), at(2));
      close(run(uv(hit), uv(.1), uv(.04), size, 1), .5);
      close(run(uv(.1), uv(hit), uv(.001), size, 1), .5);
    }
  }
});

test("SSR redistributes a fast exit only as motion overtakes the coarse-to-refined gap", () => {
  const gap = band / 8;
  const size = [1920, 1080];
  for (const uv of borders) {
    // The two weights coincide at the band centre. Sample both sides,
    // keeping even the slowest motion here above the two-pixel threshold.
    for (const t of [.25, .75]) {
      const hit = band * t;
      const at = distance => run(uv(hit), uv(hit + distance), uv(hit - gap), size, 1);
      const slow = at(gap), partial = at(1.5 * gap), fast = at(2 * gap);
      close(at(.5 * gap), slow);
      close(at(4 * gap), fast);
      if (t < .5) assert.ok(slow < partial && partial < fast);
      else assert.ok(slow > partial && partial > fast);

      // At either quarter point the normalized ramp slope is 3/4.
      // A fully swept segment therefore uses 3/4 of the midpoint offset.
      const margin = uv(hit - .75 * gap / 2);
      close(fast, run(margin, margin, margin, size, 1));
    }
  }
});

test("SSR stays continuous across pixel and projected-gap motion thresholds", () => {
  const gap = band / 8;
  const step = 1 / 64; // pixels
  for (const size of sizes) {
    for (const [i, uv] of borders.entries()) {
      const pixel = 1 / (i < 2 ? size[0] : size[1]);
      for (const hit of [band / 4, 3 * band / 4]) {
        const at = px => run(uv(hit), uv(hit + px * pixel), uv(hit - gap), size, 1);
        // Per pixel the outward gate can move the margin by at most one
        // gap and the sweep by one pixel. The ramp slope peaks at 1.5/band.
        const limit = step * (gap + pixel) * 1.5 / band;
        for (const px of [1, 2, gap / pixel, 2 * gap / pixel]) {
          for (const offset of [-step, step]) {
            assert.ok(Math.abs(at(px + offset) - at(px)) <= limit,
              "discontinuity at " + px + " px for " + size);
          }
        }
      }
    }
  }
});

test("SSR resolves subpixel coverage on entry and exit at the last visible pixel", () => {
  for (const size of sizes) {
    for (const [i, uv] of borders.entries()) {
      const pixel = 1 / (i < 2 ? size[0] : size[1]);
      let last = 0;
      for (const fraction of [-.25, 0, 1 / 64, .25, .5, .75, 1]) {
        const rim = uv(fraction * pixel);
        const inside = uv((fraction + 3) * pixel);
        const entering = run(inside, rim, uv(.5 * pixel), size, 1);
        const leaving = run(rim, inside, uv(.5 * fraction * pixel), size, 1);
        const t = Math.max(0, fraction * pixel / band);
        close(entering, t * t * (3 - 2 * t));
        assert.ok(leaving <= entering + 1e-9);
        if (fraction > 0) assert.ok(leaving > last && entering > 0);
        else assert.equal(leaving, 0);
        last = leaving;
      }
    }
  }
});

test("SSR confidence increases continuously from the rim to full interior coverage", () => {
  for (const uv of borders) {
    let last = 0;
    for (let step = 0; step <= 256; ++step) {
      const d = band * step / 256;
      const hit = uv(d);
      const weight = run(hit, uv(.20), uv(.25 * d), [1600, 900], 1);
      assert.ok(weight >= last && weight - last < .012, "jump at border distance " + d);
      assert.ok(weight <= run(hit, hit, hit, [1600, 900], 1) + 1e-6);
      last = weight;
    }
    close(last, 1);
  }
});

test("SSR softens the last visible coarse step without moving the pop to the preceding frame", () => {
  for (const uv of borders) {
    // A half-band step per frame with a coarse ray overshoot of 0.2 bands.
    // The final coarse endpoint is outside, so tracing returns a miss.
    const weights = [1.6, 1.1, .6, .1].map(t =>
      run(uv(t * band), uv((t + .5) * band), uv((t - .2) * band), [1280, 720], 1));
    close(weights[3], 0);
    close(weights[0], 1);
    close(weights[1], 1);
    for (let i = 1; i < weights.length; ++i) {
      const drop = weights[i - 1] - weights[i];
      assert.ok(drop >= 0 && drop < .6, "confidence sequence " + weights);
    }
  }
});
