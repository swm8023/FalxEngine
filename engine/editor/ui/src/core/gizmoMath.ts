/**
 * Pure 3D viewport Gizmo & animation overlay math utilities.
 * Zero DOM/React imports so Node unit tests can import this module directly.
 *
 * Conventions matching FalxEngine (`engine/runtime/foundation/math.rs` & `glam`):
 * - Right-handed, Y-up world coordinates
 * - Column-major 4x4 matrices (`glam::Mat4::to_cols_array()`)
 * - DirectX-style clip depth [0, w] (NDC z in [0, 1])
 * - Quaternions stored as [x, y, z, w]
 * - Euler angles in degrees following `EulerRot::XYZEx` (extrinsic XYZ = Rz * Ry * Rx)
 */

export type Vec3 = [number, number, number];
export type Quat = [number, number, number, number];
export type Mat4 = number[];
export type GizmoAxis = "x" | "y" | "z";
export type GizmoMode = "translate" | "rotate";

const DEG2RAD = Math.PI / 180;
const RAD2DEG = 180 / Math.PI;
const EPS = 1e-6;

function dot3(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function normalizeQuat(q: Quat): Quat {
  const len = Math.hypot(q[0], q[1], q[2], q[3]);
  if (!Number.isFinite(len) || len < 1e-12) {
    return [0, 0, 0, 1];
  }
  const inv = 1 / len;
  return [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv];
}

function cleanZero(n: number): number {
  return Math.abs(n) < 1e-12 ? 0 : n;
}

/**
 * Projects a world-space point into normalized [0..1] screen UV coordinates
 * (u = 0 left -> 1 right, v = 0 top -> 1 bottom).
 * Returns `null` when the point is behind the camera plane (clip w <= 1e-5).
 */
export function projectWorldToScreen(viewProj: Mat4, p: Vec3): [number, number] | null {
  if (viewProj.length < 16) return null;
  const x = p[0];
  const y = p[1];
  const z = p[2];
  const cx = viewProj[0] * x + viewProj[4] * y + viewProj[8] * z + viewProj[12];
  const cy = viewProj[1] * x + viewProj[5] * y + viewProj[9] * z + viewProj[13];
  const cz = viewProj[2] * x + viewProj[6] * y + viewProj[10] * z + viewProj[14];
  const cw = viewProj[3] * x + viewProj[7] * y + viewProj[11] * z + viewProj[15];
  if (
    !Number.isFinite(cx) ||
    !Number.isFinite(cy) ||
    !Number.isFinite(cz) ||
    !Number.isFinite(cw) ||
    cw <= 1e-5
  ) {
    return null;
  }
  const invW = 1 / cw;
  return [0.5 + cx * invW * 0.5, 0.5 - cy * invW * 0.5];
}

function unprojectNdc(invViewProj: Mat4, nx: number, ny: number, nz: number): Vec3 | null {
  const x = invViewProj[0] * nx + invViewProj[4] * ny + invViewProj[8] * nz + invViewProj[12];
  const y = invViewProj[1] * nx + invViewProj[5] * ny + invViewProj[9] * nz + invViewProj[13];
  const z = invViewProj[2] * nx + invViewProj[6] * ny + invViewProj[10] * nz + invViewProj[14];
  const w = invViewProj[3] * nx + invViewProj[7] * ny + invViewProj[11] * nz + invViewProj[15];
  if (!Number.isFinite(w) || Math.abs(w) < 1e-7) return null;
  const invW = 1 / w;
  const out: Vec3 = [x * invW, y * invW, z * invW];
  return Number.isFinite(out[0]) && Number.isFinite(out[1]) && Number.isFinite(out[2]) ? out : null;
}

/**
 * Unprojects normalized [0..1] screen UV coordinates into a world-space ray
 * starting on the near plane (NDC z = 0) and pointing into the scene.
 */
export function screenToWorldRay(
  invViewProj: Mat4,
  u: number,
  v: number
): { origin: Vec3; dir: Vec3 } | null {
  if (invViewProj.length < 16 || !Number.isFinite(u) || !Number.isFinite(v)) {
    return null;
  }
  const nx = u * 2 - 1;
  const ny = 1 - v * 2;
  const origin = unprojectNdc(invViewProj, nx, ny, 0);
  if (!origin) return null;
  const farPt =
    unprojectNdc(invViewProj, nx, ny, 0.9) ??
    unprojectNdc(invViewProj, nx, ny, 0.5) ??
    unprojectNdc(invViewProj, nx, ny, 1);
  if (!farPt) return null;
  const dx = farPt[0] - origin[0];
  const dy = farPt[1] - origin[1];
  const dz = farPt[2] - origin[2];
  const len = Math.hypot(dx, dy, dz);
  if (!Number.isFinite(len) || len < 1e-9) return null;
  return { origin, dir: [dx / len, dy / len, dz / len] };
}

/**
 * Computes parameter `t` on the line `axisOrigin + t * axisDir` that is closest
 * to the line `rayOrigin + s * rayDir`.
 * Returns `null` when the lines are degenerate or nearly parallel.
 */
export function rayAxisClosestT(
  rayOrigin: Vec3,
  rayDir: Vec3,
  axisOrigin: Vec3,
  axisDir: Vec3
): number | null {
  const aa = dot3(axisDir, axisDir);
  const rr = dot3(rayDir, rayDir);
  if (!Number.isFinite(aa) || !Number.isFinite(rr) || aa < 1e-12 || rr < 1e-12) {
    return null;
  }
  const ar = dot3(axisDir, rayDir);
  const denom = aa * rr - ar * ar;
  if (!Number.isFinite(denom) || denom <= 1e-6 * aa * rr) {
    return null;
  }
  const w0: Vec3 = [
    axisOrigin[0] - rayOrigin[0],
    axisOrigin[1] - rayOrigin[1],
    axisOrigin[2] - rayOrigin[2],
  ];
  const aw = dot3(axisDir, w0);
  const rw = dot3(rayDir, w0);
  const t = (ar * rw - rr * aw) / denom;
  return Number.isFinite(t) ? t : null;
}

/**
 * Intersects a ray (`t >= 0`) with a plane defined by `planeOrigin` and `planeNormal`.
 * Returns `null` when the ray is parallel to the plane or points away from it.
 */
export function rayPlaneIntersect(
  rayOrigin: Vec3,
  rayDir: Vec3,
  planeOrigin: Vec3,
  planeNormal: Vec3
): Vec3 | null {
  const denom = dot3(rayDir, planeNormal);
  if (!Number.isFinite(denom) || Math.abs(denom) < EPS) {
    return null;
  }
  const diff: Vec3 = [
    planeOrigin[0] - rayOrigin[0],
    planeOrigin[1] - rayOrigin[1],
    planeOrigin[2] - rayOrigin[2],
  ];
  const t = dot3(diff, planeNormal) / denom;
  if (!Number.isFinite(t) || t < -EPS) {
    return null;
  }
  return [
    rayOrigin[0] + rayDir[0] * t,
    rayOrigin[1] + rayDir[1] * t,
    rayOrigin[2] + rayDir[2] * t,
  ];
}

/**
 * Converts extrinsic XYZ Euler angles in degrees (`EulerRot::XYZEx`, i.e. Rz * Ry * Rx)
 * into a normalized unit quaternion `[x, y, z, w]`.
 */
export function eulerDegToQuat(deg: Vec3): Quat {
  const hx = deg[0] * DEG2RAD * 0.5;
  const hy = deg[1] * DEG2RAD * 0.5;
  const hz = deg[2] * DEG2RAD * 0.5;
  const sx = Math.sin(hx);
  const cx = Math.cos(hx);
  const sy = Math.sin(hy);
  const cy = Math.cos(hy);
  const sz = Math.sin(hz);
  const cz = Math.cos(hz);
  return normalizeQuat([
    cy * cz * sx - sy * sz * cx,
    cy * sz * sx + sy * cz * cx,
    cy * sz * cx - sy * cz * sx,
    cy * cz * cx + sy * sz * sx,
  ]);
}

/**
 * Converts a quaternion `[x, y, z, w]` into extrinsic XYZ Euler angles in degrees
 * matching `glam::Mat3::to_euler(EulerRot::XYZEx)`.
 */
export function quatToEulerDeg(q: Quat): Vec3 {
  const [x, y, z, w] = normalizeQuat(q);
  const m00 = 1 - 2 * (y * y + z * z);
  const m10 = 2 * (x * y + z * w);
  const m20 = 2 * (x * z - y * w);
  const m01 = 2 * (x * y - z * w);
  const m11 = 1 - 2 * (x * x + z * z);
  const m21 = 2 * (y * z + x * w);
  const m22 = 1 - 2 * (x * x + y * y);

  const cy = Math.hypot(m22, m21);
  let rx: number;
  let ry: number;
  let rz: number;
  if (cy > EPS) {
    rx = Math.atan2(m21, m22);
    ry = Math.atan2(-m20, cy);
    rz = Math.atan2(m10, m00);
  } else {
    rx = 0;
    ry = Math.atan2(-m20, cy);
    rz = Math.atan2(-m01, m11);
  }
  return [cleanZero(rx * RAD2DEG), cleanZero(ry * RAD2DEG), cleanZero(rz * RAD2DEG)];
}

/**
 * Multiplies two quaternions (`a * b`) and returns a normalized unit quaternion.
 */
export function quatMul(a: Quat, b: Quat): Quat {
  const [ax, ay, az, aw] = a;
  const [bx, by, bz, bw] = b;
  return normalizeQuat([
    aw * bx + ax * bw + ay * bz - az * by,
    aw * by - ax * bz + ay * bw + az * bx,
    aw * bz + ax * by - ay * bx + az * bw,
    aw * bw - ax * bx - ay * by - az * bz,
  ]);
}

/**
 * Creates a unit quaternion representing a right-handed rotation of `rad` radians
 * around `axis`.
 */
export function quatFromAxisAngle(axis: Vec3, rad: number): Quat {
  const len = Math.hypot(axis[0], axis[1], axis[2]);
  if (!Number.isFinite(len) || len < 1e-12 || !Number.isFinite(rad)) {
    return [0, 0, 0, 1];
  }
  const half = rad * 0.5;
  const s = Math.sin(half) / len;
  const c = Math.cos(half);
  return normalizeQuat([axis[0] * s, axis[1] * s, axis[2] * s, c]);
}

/**
 * Rotates a 3D vector by quaternion `q`.
 */
export function rotateVecByQuat(q: Quat, v: Vec3): Vec3 {
  const [qx, qy, qz, qw] = normalizeQuat(q);
  const [vx, vy, vz] = v;
  const tx = 2 * (qy * vz - qz * vy);
  const ty = 2 * (qz * vx - qx * vz);
  const tz = 2 * (qx * vy - qy * vx);
  return [
    vx + qw * tx + (qy * tz - qz * ty),
    vy + qw * ty + (qz * tx - qx * tz),
    vz + qw * tz + (qx * ty - qy * tx),
  ];
}

/**
 * Maps a [0..1] bone mask weight to an authoritative Falx Design System CSS token.
 */
export function maskWeightColorToken(weight: number): string {
  if (!Number.isFinite(weight) || weight <= 0.01) return "var(--text-muted)";
  if (weight < 0.35) return "var(--info)";
  if (weight < 0.7) return "var(--warn)";
  return "var(--danger)";
}

/**
 * Computes world-space Gizmo radius/length proportional to distance from `cameraEye`
 * so the Gizmo maintains a consistent screen-space footprint across zoom levels.
 */
export function computeGizmoScale(cameraEye: Vec3, origin: Vec3, factor = 0.16): number {
  const dist = Math.hypot(
    origin[0] - cameraEye[0],
    origin[1] - cameraEye[1],
    origin[2] - cameraEye[2]
  );
  if (!Number.isFinite(dist) || !Number.isFinite(factor)) return 0.25;
  return Math.max(0.05, dist * Math.max(0.01, factor));
}
