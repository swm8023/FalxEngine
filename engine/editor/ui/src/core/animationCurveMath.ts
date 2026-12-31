export type BlendSample2D = { x: number; y: number; clip: string };

export type CurveInterpolation = "linear" | "step" | "bezier";

export type EditableCurveKey = {
  time: number;
  value: number;
  inTangent?: [number, number];
  outTangent?: [number, number];
  interp?: CurveInterpolation;
};

type Vec2 = { x: number; y: number };

function orient2d(a: Vec2, b: Vec2, c: Vec2): number {
  return (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
}

/**
 * Returns true if point `p` lies strictly inside the circumcircle of CCW triangle `(a, b, c)`.
 */
function inCircumcircleCCW(a: Vec2, b: Vec2, c: Vec2, p: Vec2): boolean {
  const adx = a.x - p.x;
  const ady = a.y - p.y;
  const bdx = b.x - p.x;
  const bdy = b.y - p.y;
  const cdx = c.x - p.x;
  const cdy = c.y - p.y;
  const alift = adx * adx + ady * ady;
  const blift = bdx * bdx + bdy * bdy;
  const clift = cdx * cdx + cdy * cdy;
  const det =
    alift * (bdx * cdy - bdy * cdx) -
    blift * (adx * cdy - ady * cdx) +
    clift * (adx * bdy - ady * bdx);
  return det > 1e-12;
}

/**
 * Bowyer-Watson 2D Delaunay triangulation returning CCW index triples into `samples`.
 * Returns `[]` for fewer than 3 distinct finite non-collinear points.
 */
export function triangulateBlend2D(samples: BlendSample2D[]): [number, number, number][] {
  if (!Array.isArray(samples) || samples.length < 3) return [];

  const valid: { orig: number; x: number; y: number }[] = [];
  for (let i = 0; i < samples.length; i++) {
    const s = samples[i];
    if (s && Number.isFinite(s.x) && Number.isFinite(s.y)) {
      valid.push({ orig: i, x: s.x, y: s.y });
    }
  }
  if (valid.length < 3) return [];

  // Lexicographic sort guarantees deterministic deduplication and clean Bowyer-Watson insertion.
  valid.sort((a, b) => (a.x - b.x) || (a.y - b.y) || (a.orig - b.orig));

  const uniquePts: { orig: number; x: number; y: number }[] = [valid[0]];
  for (let i = 1; i < valid.length; i++) {
    const prev = uniquePts[uniquePts.length - 1];
    const curr = valid[i];
    if (Math.abs(curr.x - prev.x) > 1e-12 || Math.abs(curr.y - prev.y) > 1e-12) {
      uniquePts.push(curr);
    }
  }
  if (uniquePts.length < 3) return [];

  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (const p of uniquePts) {
    if (p.x < minX) minX = p.x;
    if (p.x > maxX) maxX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.y > maxY) maxY = p.y;
  }
  const spanX = maxX - minX;
  const spanY = maxY - minY;
  const scale = Math.max(spanX, spanY);
  if (!(scale > 1e-12)) return [];

  // Normalize to [-1, 1] for uniform numerical precision in circumcircle predicates.
  const midX = (minX + maxX) * 0.5;
  const midY = (minY + maxY) * 0.5;
  const invHalf = 2 / scale;
  const pts: Vec2[] = uniquePts.map((p) => ({
    x: (p.x - midX) * invHalf,
    y: (p.y - midY) * invHalf,
  }));

  // Collinearity check against lexicographic extremes.
  const first = pts[0];
  const last = pts[pts.length - 1];
  const baseLen = Math.hypot(last.x - first.x, last.y - first.y);
  let maxOrient = 0;
  for (let i = 1; i < pts.length - 1; i++) {
    const area2 = Math.abs(orient2d(first, last, pts[i]));
    if (area2 > maxOrient) maxOrient = area2;
  }
  if (maxOrient <= 1e-9 * Math.max(1, baseLen)) return [];

  const n = pts.length;
  // Super-triangle vertices strictly containing [-1, 1]^2 (CCW order).
  const s0 = n;
  const s1 = n + 1;
  const s2 = n + 2;
  pts.push({ x: -2000, y: -200 }, { x: 2000, y: -200 }, { x: 0, y: 2000 });

  type Tri = [number, number, number];
  let triangles: Tri[] = [[s0, s1, s2]];

  for (let pIdx = 0; pIdx < n; pIdx++) {
    const p = pts[pIdx];
    const bad: Tri[] = [];
    const good: Tri[] = [];

    for (let t = 0; t < triangles.length; t++) {
      const tri = triangles[t];
      if (inCircumcircleCCW(pts[tri[0]], pts[tri[1]], pts[tri[2]], p)) {
        bad.push(tri);
      } else {
        good.push(tri);
      }
    }

    // Collect directed boundary edges that appear once across all bad triangles.
    const edgeCounts = new Map<string, { a: number; b: number; count: number }>();
    const addEdge = (a: number, b: number) => {
      const key = a < b ? `${a}:${b}` : `${b}:${a}`;
      const existing = edgeCounts.get(key);
      if (existing) {
        existing.count += 1;
      } else {
        edgeCounts.set(key, { a, b, count: 1 });
      }
    };

    for (let t = 0; t < bad.length; t++) {
      const [a, b, c] = bad[t];
      addEdge(a, b);
      addEdge(b, c);
      addEdge(c, a);
    }

    for (const edge of edgeCounts.values()) {
      if (edge.count !== 1) continue;
      const o = orient2d(pts[edge.a], pts[edge.b], p);
      if (o > 1e-13) {
        good.push([edge.a, edge.b, pIdx]);
      } else if (o < -1e-13) {
        good.push([edge.b, edge.a, pIdx]);
      }
    }

    triangles = good;
  }

  const result: [number, number, number][] = [];
  for (let t = 0; t < triangles.length; t++) {
    const [a, b, c] = triangles[t];
    if (a >= n || b >= n || c >= n) continue;
    const area2 = orient2d(pts[a], pts[b], pts[c]);
    if (Math.abs(area2) <= 1e-10) continue;
    if (area2 > 0) {
      result.push([uniquePts[a].orig, uniquePts[b].orig, uniquePts[c].orig]);
    } else {
      result.push([uniquePts[a].orig, uniquePts[c].orig, uniquePts[b].orig]);
    }
  }
  return result;
}

/**
 * Snaps `value` to the nearest multiple of `step`, removing floating-point dust.
 * Returns `value` unchanged when `step <= 0` or non-finite.
 */
export function snapToGrid(value: number, step: number): number {
  if (!Number.isFinite(value)) return 0;
  if (!Number.isFinite(step) || step <= 0) return Object.is(value, -0) ? 0 : value;
  const snapped = Math.round(value / step) * step;
  const decimals = Math.max(0, Math.min(8, Math.ceil(-Math.log10(step)) + 2));
  const cleaned = Number(snapped.toFixed(decimals));
  return Object.is(cleaned, -0) ? 0 : cleaned;
}

function clampVal(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}

function cubicBezier1D(p0: number, p1: number, p2: number, p3: number, u: number): number {
  const m = 1 - u;
  return (
    m * m * m * p0 +
    3 * m * m * u * p1 +
    3 * m * u * u * p2 +
    u * u * u * p3
  );
}

function cubicBezierDeriv1D(p0: number, p1: number, p2: number, p3: number, u: number): number {
  const m = 1 - u;
  return (
    3 * m * m * (p1 - p0) +
    6 * m * u * (p2 - p1) +
    3 * u * u * (p3 - p2)
  );
}

export type BezierSegmentControls = {
  t0: number;
  v0: number;
  t1c: number;
  v1c: number;
  t2c: number;
  v2c: number;
  t1: number;
  v1: number;
};

/**
 * Resolves clamped monotonic cubic Bezier control points for segment `[k0, k1]`.
 */
export function resolveBezierSegment(k0: EditableCurveKey, k1: EditableCurveKey): BezierSegmentControls {
  const segDt = Math.max(0, k1.time - k0.time);
  const outDx = k0.outTangent && Number.isFinite(k0.outTangent[0])
    ? clampVal(k0.outTangent[0], 0, segDt)
    : segDt / 3;
  const outDy = k0.outTangent && Number.isFinite(k0.outTangent[1]) ? k0.outTangent[1] : 0;
  const inDx = k1.inTangent && Number.isFinite(k1.inTangent[0])
    ? clampVal(k1.inTangent[0], -segDt, 0)
    : -segDt / 3;
  const inDy = k1.inTangent && Number.isFinite(k1.inTangent[1]) ? k1.inTangent[1] : 0;
  return {
    t0: k0.time,
    v0: k0.value,
    t1c: clampVal(k0.time + outDx, k0.time, k1.time),
    v1c: k0.value + outDy,
    t2c: clampVal(k1.time + inDx, k0.time, k1.time),
    v2c: k1.value + inDy,
    t1: k1.time,
    v1: k1.value,
  };
}

/**
 * Solves `t(u) = targetT` on `[0, 1]` for monotonic cubic Bezier `t0 <= t1c, t2c <= t1`.
 */
function solveBezierUForTime(ctrl: BezierSegmentControls, targetT: number): number {
  const { t0, t1c, t2c, t1 } = ctrl;
  if (targetT <= t0) return 0;
  if (targetT >= t1) return 1;
  const span = t1 - t0;
  if (!(span > 0)) return 0;

  let lo = 0;
  let hi = 1;
  let u = (targetT - t0) / span;
  const tol = 1e-9 * Math.max(1, span);

  for (let iter = 0; iter < 24; iter++) {
    const f = cubicBezier1D(t0, t1c, t2c, t1, u) - targetT;
    if (Math.abs(f) <= tol) return u;
    if (f < 0) lo = u;
    else hi = u;

    const df = cubicBezierDeriv1D(t0, t1c, t2c, t1, u);
    const next = df > 1e-12 ? u - f / df : 0.5 * (lo + hi);
    u = next > lo && next < hi ? next : 0.5 * (lo + hi);
  }
  return 0.5 * (lo + hi);
}

function sortEditableKeys(keys: EditableCurveKey[]): EditableCurveKey[] {
  if (keys.length <= 1) return keys.slice();
  let sorted = true;
  for (let i = 1; i < keys.length; i++) {
    if (keys[i].time < keys[i - 1].time) {
      sorted = false;
      break;
    }
  }
  if (sorted) return keys;
  return keys
    .map((k, idx) => ({ k, idx }))
    .sort((a, b) => (a.k.time - b.k.time) || (a.idx - b.idx))
    .map((item) => item.k);
}

/**
 * Evaluates an editable curve (supporting `linear`, `step`, and `bezier` segments)
 * at time `t`, clamping cleanly at curve endpoints.
 */
export function evalEditableCurve(keys: EditableCurveKey[], t: number): number {
  if (!Array.isArray(keys) || keys.length === 0 || !Number.isFinite(t)) return 0;
  const sorted = sortEditableKeys(keys);
  if (sorted.length === 1 || t <= sorted[0].time) return sorted[0].value;
  const last = sorted[sorted.length - 1];
  if (t >= last.time) return last.value;

  // Binary search for largest index i with sorted[i].time <= t.
  let lo = 0;
  let hi = sorted.length - 1;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >> 1;
    if (sorted[mid].time <= t) lo = mid;
    else hi = mid;
  }

  const k0 = sorted[lo];
  const k1 = sorted[hi];
  if (t >= k1.time) return k1.value;
  const dt = k1.time - k0.time;
  if (!(dt > 0)) return k0.value;

  const interp: CurveInterpolation = k0.interp ?? "linear";
  if (interp === "step") {
    return k0.value;
  }
  if (interp === "bezier") {
    const ctrl = resolveBezierSegment(k0, k1);
    const u = solveBezierUForTime(ctrl, t);
    return cubicBezier1D(ctrl.v0, ctrl.v1c, ctrl.v2c, ctrl.v1, u);
  }
  const u = (t - k0.time) / dt;
  return k0.value + u * (k1.value - k0.value);
}

function sampleBezierAdaptive(
  ctrl: BezierSegmentControls,
  stepsPerSegment: number,
  valueScale: number
): [number, number][] {
  const steps = Math.max(2, Math.min(128, Math.round(stepsPerSegment)));
  const tol = 5e-4 * Math.max(1, valueScale);
  const out: [number, number][] = [];

  const evalPt = (u: number): [number, number] => [
    cubicBezier1D(ctrl.t0, ctrl.t1c, ctrl.t2c, ctrl.t1, u),
    cubicBezier1D(ctrl.v0, ctrl.v1c, ctrl.v2c, ctrl.v1, u),
  ];

  const refine = (
    ua: number,
    pa: [number, number],
    ub: number,
    pb: [number, number],
    depth: number
  ) => {
    const um = 0.5 * (ua + ub);
    const pm = evalPt(um);
    const dt = pb[0] - pa[0];
    const interpV =
      dt > 1e-9 ? pa[1] + ((pm[0] - pa[0]) / dt) * (pb[1] - pa[1]) : 0.5 * (pa[1] + pb[1]);
    if (depth < 3 && Math.abs(pm[1] - interpV) > tol) {
      refine(ua, pa, um, pm, depth + 1);
      refine(um, pm, ub, pb, depth + 1);
    } else {
      out.push(pb);
    }
  };

  let prevU = 0;
  let prevP: [number, number] = [ctrl.t0, ctrl.v0];
  out.push(prevP);
  for (let i = 1; i <= steps; i++) {
    const u = i === steps ? 1 : i / steps;
    const pt: [number, number] = i === steps ? [ctrl.t1, ctrl.v1] : evalPt(u);
    refine(prevU, prevP, u, pt, 0);
    prevU = u;
    prevP = pt;
  }

  // Light collinear pruning so flat Bezier segments stay compact while curved sections stay dense.
  const pruneTol = 1e-5 * Math.max(1, valueScale);
  if (out.length <= 2) return out;
  const keep = new Uint8Array(out.length);
  keep[0] = 1;
  keep[out.length - 1] = 1;

  const simplify = (start: number, end: number) => {
    if (end <= start + 1) return;
    const a = out[start];
    const b = out[end];
    const dt = b[0] - a[0];
    let bestIdx = -1;
    let bestErr = 0;
    for (let i = start + 1; i < end; i++) {
      const p = out[i];
      const expected = dt > 1e-12 ? a[1] + ((p[0] - a[0]) / dt) * (b[1] - a[1]) : a[1];
      const err = Math.abs(p[1] - expected);
      if (err > bestErr) {
        bestErr = err;
        bestIdx = i;
      }
    }
    if (bestIdx >= 0 && bestErr > pruneTol) {
      keep[bestIdx] = 1;
      simplify(start, bestIdx);
      simplify(bestIdx, end);
    }
  };
  simplify(0, out.length - 1);

  const pruned: [number, number][] = [];
  for (let i = 0; i < out.length; i++) {
    if (keep[i]) pruned.push(out[i]);
  }
  return pruned;
}

/**
 * Converts editable Bezier/Step/Linear keys into runtime piecewise-linear `Curve.keys` pairs.
 * - Linear segments emit exact endpoints only (lossless round-trip with `linearKeysToEditable`).
 * - Step segments insert a tight corner just before the transition timestamp.
 * - Bezier segments emit dense adaptive samples matching `evalEditableCurve`.
 */
export function bakeCurveToLinearKeys(
  keys: EditableCurveKey[],
  stepsPerSegment = 16
): [number, number][] {
  if (!Array.isArray(keys) || keys.length === 0) return [];
  const sorted = sortEditableKeys(keys);
  if (sorted.length === 1) {
    return [[sorted[0].time, sorted[0].value]];
  }

  let minV = Infinity;
  let maxV = -Infinity;
  for (const k of sorted) {
    if (k.value < minV) minV = k.value;
    if (k.value > maxV) maxV = k.value;
  }
  const valueScale = Math.max(1, maxV - minV);

  const out: [number, number][] = [[sorted[0].time, sorted[0].value]];

  for (let i = 0; i < sorted.length - 1; i++) {
    const k0 = sorted[i];
    const k1 = sorted[i + 1];
    const dt = k1.time - k0.time;
    const interp: CurveInterpolation = k0.interp ?? "linear";

    if (!(dt > 0)) {
      const prev = out[out.length - 1];
      if (prev[0] !== k1.time || prev[1] !== k1.value) {
        out.push([k1.time, k1.value]);
      }
      continue;
    }

    if (interp === "linear") {
      out.push([k1.time, k1.value]);
    } else if (interp === "step") {
      if (Math.abs(k1.value - k0.value) > 1e-7) {
        const eps = Math.min(1e-4, dt * 1e-2);
        const cornerT = k1.time - eps;
        if (cornerT > k0.time && cornerT < k1.time) {
          out.push([cornerT, k0.value]);
        }
      }
      out.push([k1.time, k1.value]);
    } else {
      const ctrl = resolveBezierSegment(k0, k1);
      const sampled = sampleBezierAdaptive(ctrl, stepsPerSegment, valueScale);
      for (let j = 1; j < sampled.length - 1; j++) {
        const pt = sampled[j];
        const prev = out[out.length - 1];
        if (pt[0] > prev[0] + 1e-6 && pt[0] < k1.time - 1e-6) {
          out.push(pt);
        }
      }
      out.push([k1.time, k1.value]);
    }
  }

  return out;
}

/**
 * Converts runtime `Curve.keys` (`[time, value][]`) into editable linear keys for lossless round-trip.
 */
export function linearKeysToEditable(pairs: [number, number][]): EditableCurveKey[] {
  if (!Array.isArray(pairs)) return [];
  return pairs
    .filter((p) => Array.isArray(p) && p.length >= 2 && Number.isFinite(p[0]) && Number.isFinite(p[1]))
    .map(([time, value]) => ({
      time,
      value,
      interp: "linear" as CurveInterpolation,
    }));
}
