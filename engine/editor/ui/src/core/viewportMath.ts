import type { PoseEdit } from "./viewportTools";
export type Vec = [number, number, number];
export type Basis = [Vec, Vec, Vec];
export const axes: Basis = [
  [1, 0, 0],
  [0, 1, 0],
  [0, 0, 1],
];
export const plus = (a: Vec, b: Vec, k = 1): Vec => [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k];
export const mul = (a: Vec, k: number): Vec => [a[0] * k, a[1] * k, a[2] * k];
export const dot = (a: Vec, b: Vec) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
export const cross = (a: Vec, b: Vec): Vec => [
  a[1] * b[2] - a[2] * b[1],
  a[2] * b[0] - a[0] * b[2],
  a[0] * b[1] - a[1] * b[0],
];
export const unit = (a: Vec) => mul(a, 1 / (Math.hypot(...a) || 1));
export const tuple = (v: ArrayLike<number>, start: number): Vec => [v[start], v[start + 1], v[start + 2]];
export const apply = (basis: Basis, v: Vec) => plus(plus(mul(basis[0], v[0]), basis[1], v[1]), basis[2], v[2]);
export const basisOf = (m: Float32Array): Basis => [tuple(m, 16), tuple(m, 20), tuple(m, 24)];
export const worldPoint = (m: Float32Array, p: Vec) => plus(tuple(m, 28), apply(basisOf(m), p));
export function inverse([x, y, z]: Basis, p: Vec): Vec {
  const det = dot(x, cross(y, z));
  if (Math.abs(det) < 1e-12) throw new Error("父级缩放为零，无法计算局部坐标");
  return mul([dot(p, cross(y, z)), dot(p, cross(z, x)), dot(p, cross(x, y))], 1 / det);
}

// Column vectors, Rz * Ry * Rx, as in scene Transform.
export function rotation([x, y, z]: Vec): Basis {
  const a = Math.cos(x),
    b = Math.sin(x),
    c = Math.cos(y),
    d = Math.sin(y),
    e = Math.cos(z),
    f = Math.sin(z);
  return [
    [e * c, f * c, -d],
    [e * d * b - f * a, f * d * b + e * a, c * b],
    [e * d * a + f * b, f * d * a - e * b, c * a],
  ];
}
function angles([x, y, z]: Basis): Vec {
  const c = Math.hypot(x[0], x[1]);
  return [
    c > 1e-6 ? Math.atan2(y[2], z[2]) : Math.atan2(-z[1], y[1]),
    Math.atan2(-x[2], c),
    c > 1e-6 ? Math.atan2(x[1], x[0]) : 0,
  ];
}
export function parentBasis(world: Basis, e: PoseEdit): Basis {
  const r = rotation(e.rotation);
  return axes.map((v) => apply(world, r.map((a, i) => dot(a, v) / (e.scale[i] || 1)) as Vec)) as Basis;
}
export function rotated(e: PoseEdit, parent: Basis, axis: Vec, angle: number): Vec {
  const n = unit(inverse(parent, axis));
  const c = Math.cos(angle),
    s = Math.sin(angle);
  return angles(
    rotation(e.rotation).map((v) => plus(plus(mul(v, c), cross(n, v), s), n, dot(n, v) * (1 - c))) as Basis
  );
}
export function preservePivot(start: PoseEdit, edit: PoseEdit, localCenter: Vec): Vec {
  const offset = (p: PoseEdit) => apply(rotation(p.rotation), p.scale.map((s, i) => s * localCenter[i]) as Vec);
  return plus(plus(start.position, offset(start)), offset(edit), -1);
}

export type Point = [number, number];
export class Screen {
  readonly right: Vec;
  readonly up: Vec;
  readonly forward: Vec;
  readonly vp: Float32Array;
  readonly width: number;
  readonly height: number;
  constructor(vp: Float32Array, width: number, height: number) {
    this.vp = vp;
    this.width = width;
    this.height = height;
    this.right = unit([vp[0], vp[4], vp[8]]);
    this.up = unit([vp[1], vp[5], vp[9]]);
    this.forward = cross(this.up, this.right);
  }
  private row(i: number, p: Vec) {
    const m = this.vp;
    return m[i] * p[0] + m[i + 4] * p[1] + m[i + 8] * p[2] + m[i + 12];
  }
  pixel(p: Vec) {
    return (2 * Math.abs(this.row(3, p))) / (this.height * Math.hypot(this.vp[1], this.vp[5], this.vp[9]));
  }
  project(p: Vec): Point | null {
    const w = this.row(3, p),
      z = this.row(2, p);
    if (w < 1e-6 || z < -1e-5 || z > w + 1e-5) return null;
    return [(1 + this.row(0, p) / w) * this.width * 0.5, (1 - this.row(1, p) / w) * this.height * 0.5];
  }
  // Clip grid and wireframe segments at the viewport depth planes before division.
  segment(a: Vec, b: Vec): [Point, Point] | null {
    const za = this.row(2, a),
      zb = this.row(2, b);
    let lo = 0,
      hi = 1;
    for (const [p, q] of [
      [za, zb],
      [this.row(3, a) - za, this.row(3, b) - zb],
    ]) {
      if (p < 0 && q < 0) return null;
      if (p < 0) lo = Math.max(lo, p / (p - q));
      if (q < 0) hi = Math.min(hi, p / (p - q));
    }
    const delta = plus(b, a, -1);
    const x = this.project(lo ? plus(a, delta, lo) : a),
      y = this.project(hi < 1 ? plus(a, delta, hi) : b);
    return x && y ? [x, y] : null;
  }
}
